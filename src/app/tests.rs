#![forbid(unsafe_code)]

mod add_project;
mod alerts;
mod automations;
mod changes;
mod committing;
mod controls;
mod conversation;
mod customize;
mod drafts_kept;
mod guards;
mod harness;
mod integrity;
mod item_details;
mod master_home;
mod master_thread;
mod memory;
mod multi_environment;
mod navigation;
mod other_servers;
mod overlays;
mod panel_access;
mod parity;
mod polish;
mod pr_and_menus;
mod pr_follow;
mod provider_status;
mod pull_requests;
mod reach;
mod recaps;
mod reviewing;
mod shortcuts;
mod stopping;
mod browser;
mod terminals;
mod themes;
mod thread_sync;
mod tier2_sync;
mod tier3_sync;
mod unsaved_work;
mod wave3;
mod workspace;

use super::events::coalesce_client_events;
use super::quit_hold::QuitStep;
use super::*;
use harness::{
    assistant_msg, click_rect, connected_state, key_ev, mount, mount_sized, rect_of, scene,
    settle_frames, shows_text, test_lineage, test_pr, test_pr_detail, test_pr_link, test_thread,
    user_msg, visible_texts, write,
};
use crate::client::ClientEvent;
use crate::protocol::{
    ChatAttachmentSummary, ProjectEntry, PullRequestActivity, PullRequestDetail, PullRequestDiffResult,
    now_iso8601_utc,
};
use crate::storage::SavedEnvironment;
use crate::ui::view;
use rune::{Env, Key, KeyEvent, Runtime};
use uuid::Uuid;

#[test]
fn switches_threads_and_submits_prompt_headlessly() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(AppState::new_with_fixtures(), view, (1320.0, 820.0), env);
    rt.frame(0.0);

    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));

    let (x, y) = rt
        .find("thread/thr-ws-backpressure")
        .expect("second thread row should be mounted");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-ws-backpressure")
    );

    // A decision requires opening the full request first.
    assert!(rt.find("approve/req-42").is_none());
    rt.click("review-request/req-42");
    harness::settle(&mut rt);
    assert!(rt.find("review-command").is_some());
    let (ax, ay) = rt
        .find("approve/req-42")
        .expect("approval button should be mounted on waiting thread");
    rt.pointer_down(ax, ay);
    rt.pointer_up(ax, ay);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .active_thread()
            .unwrap()
            .pending_runtime_request
            .is_none()
    );

    let initial_len = rt.state.active_timeline().len();
    rt.update(|s, _| {
        s.composer = TextEdit::new("Check ack window sizing");
    });
    rt.frame(1.0 / 60.0);

    let (sx, sy) = rt
        .find("composer-send")
        .expect("composer send button should be mounted");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.active_timeline().len(), initial_len + 2);
    assert!(rt.state.composer.text.is_empty());
}

#[test]
fn switches_workspace_tabs_and_terminal_drawer() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(AppState::new_with_fixtures(), view, (1320.0, 820.0), env);
    rt.frame(0.0);

    // Open Electron tabbed Right Panel -> launch Diff, then add Files as a peer tab.
    rt.click("inspector-toggle");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.is_right_panel_open());
    assert!(rt.find("rp-empty-launcher").is_some());

    rt.click("rp-launch-diff");
    rt.frame(2.0 / 60.0);
    assert!(rt.find("diff-workspace").is_some());
    assert!(rt.find("rp-tab/diff").is_some());

    rt.click("rp-add-toggle");
    rt.frame(3.0 / 60.0);
    assert!(rt.popup_menu().is_some());
    rt.resolve_popup(Some("files")).unwrap();
    rt.frame(4.0 / 60.0);
    assert!(rt.find("files-workspace").is_some());
    assert!(rt.find("rp-tab/files").is_some());

    rt.click("terminal-toggle");
    rt.frame(5.0 / 60.0);
    assert!(rt.state.terminal_open);

    // Left rail shortcuts follow top-to-bottom rail order: ⌘1 Chat, ⌘2 PRs, ⌘3 Automations, ⌘4 Usage.
    rt.on_key = Some(handle_key);
    rt.key(key_ev(Key::Command('2'), true, false, false));
    rt.frame(6.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    rt.key(key_ev(Key::Command('3'), true, false, false));
    rt.frame(7.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Automations);
    rt.key(key_ev(Key::Command('4'), true, false, false));
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    rt.key(key_ev(Key::Command('1'), true, false, false));
    rt.frame(9.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
}

#[test]
fn opens_modals_and_launches_new_thread() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(AppState::new_with_fixtures(), view, (1320.0, 820.0), env);
    rt.frame(0.0);

    let before = rt.state.threads.len();
    let (nx, ny) = rt.find("new-thread-btn").expect("new thread button should exist");
    rt.pointer_down(nx, ny);
    rt.pointer_up(nx, ny);
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.threads.len(), before + 1);
    assert!(rt.state.is_active_thread_draft_hero());
    assert!(rt.find("new-thread-hero").is_some());
    assert!(rt.find("draft-hero-project-trigger").is_some());
    assert!(rt.find("draft-hero-no-project-btn").is_some());
    assert!(rt.find("draft-hero-worktree-toggle").is_some());
    assert!(rt.find("draft-hero-runtime-toggle").is_some());
    assert!(
        rt.find("thread-workspace-card-popover").is_none(),
        "floating details card stays hidden on the centered new-thread hero canvas"
    );
    assert_eq!(
        rt.state.active_thread().map(|t| t.title.as_str()),
        Some("New thread")
    );
    let first_draft = rt.state.selected_thread.clone().expect("first draft");
    assert!(
        !rt.state
            .partition_lab_threads()
            .active
            .iter()
            .any(|t| t.id == first_draft),
        "empty prompt-less draft should stay out of the sidebar"
    );

    // Command palette modal flow (`ActiveModal::NewThread`) still works as well.
    rt.update(|s, _| s.open_modal(ActiveModal::NewThread));
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.active_modal, ActiveModal::NewThread);
    assert!(rt.find("new-thread-search-input").is_some());
    assert!(rt.find("new-thread-no-project").is_some());
    rt.click("new-thread-proj-0");
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    let second_draft = rt.state.selected_thread.clone().expect("second draft");
    assert_ne!(second_draft, first_draft);
    // Navigating away from the first untouched empty draft discards it cleanly.
    assert_eq!(rt.state.threads.len(), before + 1);
    assert!(rt.state.thread_by_id(&first_draft).is_none());
    assert!(
        !rt.state
            .partition_lab_threads()
            .active
            .iter()
            .any(|t| t.id == second_draft),
        "second empty draft should stay out of the sidebar too"
    );
}

#[test]
fn filters_threads_from_search_and_filter_tabs() {
    let mut state = AppState::new_with_fixtures();
    state.search = TextEdit::new("backpressure");
    let t3_threads = state.filtered_threads_for_project("proj-t3code");
    assert_eq!(t3_threads.len(), 1);
    assert_eq!(t3_threads[0].id, "thr-ws-backpressure");

    state.search = TextEdit::new("");
    state.thread_filter = ThreadFilter::Settled;
    let settled = state.filtered_threads_for_project("proj-t3code");
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].id, "thr-diff-virtualization");
}

#[test]
fn switches_new_hub_tabs_prs_automations_and_usage() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(AppState::new_with_fixtures(), view, (1360.0, 860.0), env);
    rt.frame(0.0);

    for (key, expected) in [
        ("rail-prs", WorkspaceTab::PullRequests),
        ("rail-automations", WorkspaceTab::Automations),
        ("rail-usage", WorkspaceTab::Usage),
    ] {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} should exist"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.active_tab, expected);
    }
}

#[test]
fn submits_secret_request_and_wipes_plaintext_from_memory() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut state = AppState::new_with_fixtures();
    state.select_thread("thr-ws-backpressure".to_owned());
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    rt.update(|s, _| {
        s.secret_inputs
            .insert("w-secret".to_owned(), TextEdit::new("sk-live-very-secret"));
    });
    rt.frame(1.0 / 60.0);

    let (x, y) = rt
        .find("secret-save/w-secret")
        .expect("secret save button should exist on waiting thread");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);

    assert!(
        !rt.state.secret_inputs.contains_key("w-secret"),
        "submitted secret value must be wiped from in-memory TextEdit map immediately"
    );
    let resolved = rt.state.active_timeline().iter().any(|item| {
        matches!(
            item,
            TimelineItem::SecretRequest(req)
                if req.id == "w-secret" && req.status == "saved"
        )
    });
    assert!(resolved, "secret request item should transition to saved");
}

#[test]
fn edits_and_saves_file_in_files_view() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Files);
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    let (ex, ey) = rt.find("file-edit").expect("Edit button should exist");
    rt.pointer_down(ex, ey);
    rt.pointer_up(ex, ey);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.file_editing);

    rt.update(|s, _| {
        s.file_editor.text.push_str("\n// verified by test\n");
    });
    rt.frame(1.0 / 60.0);

    let (sx, sy) = rt.find("file-save").expect("Save button should exist");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);

    assert!(!rt.state.file_editing);
    assert!(
        rt.state
            .selected_file_contents
            .contains("// verified by test")
    );
}

#[test]
fn enforces_read_only_session_scopes_in_ui() {
    let mut state = AppState::new(false);
    state.connection = ConnectionState::Connected {
        base_url: "https://host.ts.net".to_owned(),
        ws_live: true,
    };
    state.auth_session = crate::protocol::AuthSessionState {
        authenticated: true,
        session_id: Some("sess-ro".to_owned()),
        session_method: Some("guest-link".to_owned()),
        scopes: Some(vec!["orchestration:read".to_owned()]),
        permissions: Some(vec!["orchestration:read".to_owned()]),
        expires_at: None,
        unknown: false,
    };
    assert!(state.can("orchestration:read"));
    assert!(!state.can("orchestration:operate"));
    assert!(!state.can("terminal:operate"));
    assert!(!state.can("access:write"));

    // Explicit empty permissions array must grant nothing (mirrors auth.ts).
    let empty_perms = crate::protocol::AuthSessionState {
        authenticated: true,
        session_id: None,
        session_method: None,
        scopes: Some(vec!["orchestration:operate".to_owned()]),
        permissions: Some(Vec::new()),
        expires_at: None,
        unknown: false,
    };
    assert!(!empty_perms.grants_scope("orchestration:operate"));

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);
    assert!(
        rt.find("new-thread-btn").is_none(),
        "read-only session must hide New thread quick action"
    );
}

#[test]
fn parses_pasted_pairing_url_and_rebinds_discovered_local_server() {
    let mut state = AppState::new(false);
    state.server_url = TextEdit::new("https://studio.t3.codes/pair#token=PAIR-777");
    state.connect_to_server();
    assert_eq!(state.server_url.text, "https://studio.t3.codes");
    assert_eq!(state.credential.text, "PAIR-777");
    assert_eq!(state.auth_mode, AuthMode::PairingCode);

    // Local discovery should rebind a matching HTTP-paired saved environment to its live port,
    // while refusing to downgrade an HTTPS-paired token to plain HTTP.
    let mut rebind = AppState::new(false);
    rebind.suppress_auto_connect = false;
    rebind.persisted.auto_connect_on_startup = true;
    rebind.persisted.saved_environments = vec![SavedEnvironment {
        id: "env-local-1".to_owned(),
        label: "My Mac".to_owned(),
        base_url: "http://127.0.0.1:3773".to_owned(),
        bearer_token: "tok-local".to_owned(),
        managed_local: false,
        paired_over_https: false,
    }];
    rebind.apply_event(ClientEvent::LocalServersDiscovered(vec![
        DiscoveredLocalServer {
            base_dir: std::path::PathBuf::from("/tmp/fake-t3"),
            origin: "http://127.0.0.1:49999".to_owned(),
            pid: 4242,
            environment_id: "env-local-1".to_owned(),
            label: "My Mac".to_owned(),
            server_version: Some("0.1.16".to_owned()),
        },
    ]));
    assert_eq!(rebind.server_url.text, "http://127.0.0.1:49999");
    assert_eq!(
        rebind.connection,
        ConnectionState::Connecting("http://127.0.0.1:49999".to_owned())
    );

    let mut https_only = AppState::new(false);
    https_only.suppress_auto_connect = false;
    https_only.persisted.auto_connect_on_startup = true;
    https_only.persisted.saved_environments = vec![SavedEnvironment {
        id: "env-https-1".to_owned(),
        label: "Connect Host".to_owned(),
        base_url: "https://host.t3.codes".to_owned(),
        bearer_token: "tok-https".to_owned(),
        managed_local: false,
        paired_over_https: true,
    }];
    https_only.apply_event(ClientEvent::LocalServersDiscovered(vec![
        DiscoveredLocalServer {
            base_dir: std::path::PathBuf::from("/tmp/fake-t3"),
            origin: "http://127.0.0.1:49999".to_owned(),
            pid: 4242,
            environment_id: "env-https-1".to_owned(),
            label: "Connect Host".to_owned(),
            server_version: Some("0.1.16".to_owned()),
        },
    ]));
    assert_eq!(
        https_only.connection,
        ConnectionState::Disconnected,
        "HTTPS-paired token must never auto-downgrade onto discovered plain HTTP loopback"
    );
}

#[test]
fn starts_cleanly_disconnected_with_zero_fake_data() {
    let state = AppState::new(false);
    assert_eq!(state.connection, ConnectionState::Disconnected);
    assert!(state.projects.is_empty());
    assert!(state.threads.is_empty());
    assert!(state.providers.is_empty());
    assert_eq!(state.environment.label, "Not connected");
}

#[test]
fn renders_orphan_threads_and_hides_subagents_in_sidebar() {
    let mut state = AppState::new(false);
    state.threads = vec![
        ThreadShell {
            updated_at: "2026-12-18T04:00:00Z".to_owned(),
            ..test_thread("thr-orphan", "proj-missing", "Orphan thread still visible")
        },
        ThreadShell {
            lineage: Some(Box::new(test_lineage("thr-orphan", "subagent"))),
            updated_at: "2026-12-18T05:00:00Z".to_owned(),
            ..test_thread("thread:subagent:1", "proj-missing", "Hidden subagent")
        },
    ]
    .into();

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    assert!(
        rt.find("thread/thr-orphan").is_some(),
        "orphan threads with missing projects must still render in sidebar"
    );
    assert!(
        rt.find("thread/thread:subagent:1").is_none(),
        "subagent threads must remain hidden from top-level sidebar list"
    );
}

#[test]
fn lab_sidebar_scopes_projects_groups_threads_and_toggles_shelves() {
    let mut state = AppState::new_with_fixtures();
    // Put two active threads into a shared ThreadGroup to exercise group folding.
    let grp = crate::protocol::ThreadGroup {
        id: "grp-quotes".to_owned(),
        name: "Quote Engine Upgrade".to_owned(),
    };
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp.clone())),
        updated_at: "2026-12-18T02:20:00Z".to_owned(),
        ..test_thread("thr-grp-1", "proj-t3code", "Optimize route quote cache")
    });
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp)),
        updated_at: "2026-12-18T02:15:00Z".to_owned(),
        ..test_thread("thr-grp-2", "proj-t3code", "Bench quote latency p99")
    });

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    assert!(!rt.state.boring_sidebar_enabled, "Lab Sidebar should be the default");
    assert!(rt.find("group/active:grp-quotes").is_some(), "shared thread group header should render");
    assert!(rt.find("thread/thr-grp-1").is_some(), "group member should render when expanded");
    assert!(rt.find("shelf-settled").is_some(), "Settled shelf should appear at bottom");
    assert!(rt.find("thread/thr-diff-virtualization").is_none(), "Settled shelf starts collapsed");

    // Expand Settled shelf
    rt.click("shelf-settled");
    assert!(rt.state.settled_shelf_open);
    assert!(rt.find("thread/thr-diff-virtualization").is_some());

    // Open native Project Scope menu and filter to proj-connect
    rt.click("project-scope-trigger");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.project_scope_menu_open);
    assert!(rt.popup_menu().is_some());
    rt.resolve_popup(Some("project:proj-connect")).unwrap();
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.scoped_project_id.as_deref(), Some("proj-connect"));
    assert!(rt.find("thread/thr-relay-reconnect").is_some());
    assert!(rt.find("thread/thr-ws-backpressure").is_none());

    // Clear scope back to All projects
    rt.click("clear-project-scope");
    assert!(rt.state.scoped_project_id.is_none());
    assert!(rt.find("thread/thr-ws-backpressure").is_some());
}

#[test]
fn folds_completed_work_group_and_previews_latest_two_live_steps() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        t.status = "running".to_owned();
    }
    state.selected_thread = Some(tid.clone());
    state.timelines.insert(
        tid,
        vec![
            user_msg("u1", "Fix the sidebar"),
            TimelineItem::Reasoning {
                id: "r1".to_owned(),
                text: "Inspecting sidebar state".to_owned(),
                streaming: false,
                started_at: Some("2026-12-18T15:00:01Z".to_owned()),
                updated_at: Some("2026-12-18T15:00:10Z".to_owned()),
            },
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "c1".to_owned(),
                title: None,
                command: "git grep sidebar".to_owned(),
                description: None,
                running: false,
                output_from: None,
                exit_code: Some(0),
                output: Some("ok".to_owned()),
                started_at: Some("2026-12-18T15:00:10Z".to_owned()),
                updated_at: Some("2026-12-18T15:00:15Z".to_owned()),
            })),
            TimelineItem::TodoList {
                id: "todo-1".to_owned(),
                explanation: None,
                steps: vec![
                    crate::protocol::TodoStep {
                        step: "Parse todo_list steps".to_owned(),
                        status: "completed".to_owned(),
                    },
                    crate::protocol::TodoStep {
                        step: "Build optimized release binary".to_owned(),
                        status: "running".to_owned(),
                    },
                ],
                started_at: Some("2026-12-18T15:00:15Z".to_owned()),
                updated_at: Some("2026-12-18T15:00:15Z".to_owned()),
            },
            assistant_msg("a1", "Done with phase 1."),
            // Live active turn items: completed tool summary + running tool at the bottom
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "live-c0".to_owned(),
                title: Some("Running cargo check".to_owned()),
                command: "cargo check".to_owned(),
                description: None,
                running: false,
                output_from: None,
                exit_code: Some(0),
                output: None,
                started_at: Some("2026-12-18T15:01:00Z".to_owned()),
                updated_at: Some("2026-12-18T15:01:05Z".to_owned()),
            })),
            TimelineItem::ToolCall {
                id: "live-read-1".to_owned(),
                kind: crate::protocol::ToolActivityKind::Read,
                title: "Read nightly-dark.png".to_owned(),
                detail: Some("nightly-dark.png".to_owned()),
                viewed_image_path: Some("/tmp/nightly-dark.png".to_owned()),
                running: false,
                started_at: Some("2026-12-18T15:01:05Z".to_owned()),
                updated_at: Some("2026-12-18T15:01:06Z".to_owned()),
            },
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "live-cargo".to_owned(),
                title: Some("Running cargo".to_owned()),
                command: "cargo build --release".to_owned(),
                description: None,
                running: true,
                output_from: None,
                exit_code: None,
                output: None,
                started_at: Some("2026-12-18T15:01:12Z".to_owned()),
                updated_at: None,
            })),
        ],
    );

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    // Single Nightly `Working for ...` header wraps the active turn
    assert!(rt.find("working-turn-header").is_some());

    // Completed tool groups are collapsed into Nightly summary lines
    assert!(rt.find("work-group/wg-r1").is_some());
    assert!(rt.find("item/r1").is_none());
    assert!(rt.find("item/c1").is_none());
    assert!(rt.find("work-group/wg-live-c0").is_some());
    assert!(rt.find("item/live-c0").is_none());

    // Live running command renders at the bottom
    assert!(rt.find("live/live-cargo").is_some());

    // Todo list renders collapsed inline (`Tasks 1/2 · Build optimized release binary`) and expands on click
    assert!(rt.find("todo-toggle/todo-1").is_some());
    assert!(rt.find("step-0").is_none());
    rt.click("todo-toggle/todo-1");
    assert!(rt.find("step-0").is_some());
    assert!(rt.find("step-1").is_some());

    // Expanding a grouped tool summary reveals its individual steps
    rt.click("work-group/wg-r1");
    assert!(rt.find("item/r1").is_some());
    assert!(rt.find("item/c1").is_some());
}

#[test]
fn code_block_actions_toggle_wrap_run_in_terminal_and_copy() {
    let mut state = AppState::new_with_fixtures();
    state.thread_workspace_card_open = false;
    let tid = "thr-ws-backpressure".to_owned();
    state.selected_thread = Some(tid.clone());
    state.timelines.insert(
        tid,
        vec![
            user_msg("u1", "Show build command and snippet"),
            assistant_msg("a1", concat!(
                    "Run this:\n\n",
                    "```bash\n",
                    "echo hello-rune\n",
                    "```\n\n",
                    "```rust\n",
                    "fn main() {}\n",
                    "```\n"
                )),
        ],
    );

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    // Shell block has Wrap, Run in terminal, and Copy; Rust block has Wrap and Copy only.
    assert!(rt.find("cb-wrap/a1:f0").is_some());
    assert!(rt.find("cb-run/a1:f0").is_some());
    assert!(rt.find("cb-copy/a1:f0").is_some());
    assert!(rt.find("cb-wrap/a1:f1").is_some());
    assert!(rt.find("cb-run/a1:f1").is_none());
    assert!(rt.find("cb-copy/a1:f1").is_some());

    // Default wrapped = true; clicking toggles to false
    assert!(rt.state.is_code_block_wrapped("a1:f0"));
    rt.click("cb-wrap/a1:f0");
    assert!(!rt.state.is_code_block_wrapped("a1:f0"));

    // Clicking Copy marks block as copied
    rt.click("cb-copy/a1:f0");
    assert_eq!(rt.state.copied_code_block.as_deref(), Some("a1:f0"));

    // Clicking Run in terminal opens terminal drawer and echoes command
    assert!(!rt.state.terminal_open);
    rt.click("cb-run/a1:f0");
    assert!(rt.state.terminal_open);
}

#[test]
fn composer_attachments_attach_paste_remove_and_send() {
    let mut state = AppState::new_with_fixtures();
    // Minimal valid 1x1 PNG header bytes
    let png_bytes = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
        0x00, 0x90, 0x77, 0x53, 0xDE,
    ];
    let tmp_path = std::env::temp_dir().join(format!("t3-rune-shot-{}.png", Uuid::new_v4()));
    std::fs::write(&tmp_path, &png_bytes).expect("write temp png");

    state.attach_files_from_paths(std::slice::from_ref(&tmp_path));
    state.attach_pasted_png(&png_bytes);
    let _ = std::fs::remove_file(&tmp_path);

    assert_eq!(state.composer_attachments.len(), 2);
    assert!(state.can_send_composer());
    let first_id = state.composer_attachments[0].local_id.clone();

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    assert!(rt.find("composer-attach").is_some());
    assert!(rt.find(&format!("att-chip/{first_id}")).is_some());
    assert!(
        rt.find(&format!("att-thumb/{first_id}")).is_some(),
        "attached image must render a real GPU thumbnail preview tile"
    );

    // Remove the first attachment chip
    rt.click(&format!("att-remove/{first_id}"));
    assert_eq!(rt.state.composer_attachments.len(), 1);

    // Send attachment-only message (empty composer text!)
    rt.click("composer-send");
    assert!(rt.state.composer_attachments.is_empty());
    let timeline = rt.state.active_timeline();
    let has_att_msg = timeline.iter().any(|it| {
        matches!(
            it,
            TimelineItem::UserMessage { attachments, .. } if attachments.len() == 1 && attachments[0].name == "screenshot-1.png"
        )
    });
    assert!(has_att_msg, "sent user message should carry attached screenshot");
}

#[test]
fn timeline_minimap_renders_ticks_and_jumps_between_turns() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.selected_thread = Some(tid.clone());
    let mut items = Vec::new();
    for i in 0..4 {
        items.push(user_msg(&format!("turn-u-{i}"), &format!("Prompt turn #{i} asking to verify scrolling")));
        items.push(assistant_msg(&format!("turn-a-{i}"), &format!("Assistant response for turn #{i}.")));
    }
    state.timelines.insert(tid, items);

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    assert!(rt.find("timeline-minimap").is_some());
    for i in 0..4 {
        assert!(rt.find(&format!("minimap-tick/{i}")).is_some());
    }
    assert!(rt.find("minimap-prev").is_some());
    assert!(rt.find("minimap-next").is_some());

    rt.click("minimap-tick/0");
    assert_eq!(rt.state.minimap_active_turn_id.as_deref(), Some("turn-u-0"));
}

#[test]
fn working_shelf_separates_running_threads_to_bottom_and_keeps_done_at_top() {
    let mut state = AppState::new_with_fixtures();
    // Add an unpinned running thread (should land in bottom Working shelf) and a done thread.
    state.threads.push(ThreadShell {
        status: "running".to_owned(),
        updated_at: "2026-12-18T16:50:00Z".to_owned(),
        ..test_thread("thr-running-bg", "proj-t3code", "Background benchmark run")
    });
    state.threads.push(ThreadShell {
        updated_at: "2026-12-18T16:40:00Z".to_owned(),
        ..test_thread("thr-done-top", "proj-t3code", "Completed PR review")
    });

    assert!(state.working_shelf_enabled, "Nightly Working shelf must be enabled by default");
    assert!(
        state.lab_active_threads().iter().any(|t| t.id == "thr-done-top"),
        "done threads stay in top inbox"
    );
    assert!(
        state.lab_active_threads().iter().any(|t| t.id == "thr-ws-backpressure"),
        "approval-needed threads stay in top inbox"
    );
    assert!(
        state.lab_working_threads().iter().any(|t| t.id == "thr-running-bg"),
        "running threads move into bottom Working shelf"
    );
    assert!(
        !state.lab_active_threads().iter().any(|t| t.id == "thr-running-bg"),
        "running threads do not duplicate in top inbox when Working shelf is enabled"
    );

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    assert!(rt.find("thread/thr-done-top").is_some());
    assert!(rt.find("shelf-working").is_some());
    assert!(
        rt.find("thread/thr-running-bg").is_none(),
        "Working shelf starts collapsed unless selected"
    );

    rt.click("shelf-working");
    assert!(rt.state.working_shelf_open);
    assert!(rt.find("thread/thr-running-bg").is_some());
}

#[test]
fn html_artifact_mounts_native_view_and_model_picker_switches_providers_favorites_and_options() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-rune-port".to_owned();
    state.selected_thread = Some(tid.clone());
    if let Some(items) = state.timelines.get_mut(&tid) {
        items.push(TimelineItem::HtmlArtifact {
            id: "item-html-1".to_owned(),
            attachment_id: "att-chart-1".to_owned(),
            title: "Latency Breakdown".to_owned(),
            height: 360.0,
        });
    }
    state.prefetch_thread_media(&tid);
    state.apply_event(ClientEvent::AssetHtmlLoaded {
        attachment_id: "att-chart-1".to_owned(),
        html: "<html><body><h1>Chart</h1></body></html>".to_owned(),
    });

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    // Inline HTML artifact mounts a Rune NativeView slot in the timeline
    assert!(rt.find("html-webview/att-chart-1").is_some());
    assert!(rt.find("html-open/att-chart-1").is_some());

    // Open the two-pane Model Picker, switch to Codex, star GPT-5.4, and select it from Favorites
    rt.click("composer-model-picker");
    assert!(rt.find("model-picker-drawer").is_some());
    assert!(rt.find("model-picker-rail").is_some());
    assert!(rt.find("model-picker-legacy-toggle").is_some());

    rt.click("model-prov/codex");
    rt.click("fav-model/codex/gpt-5.4");
    assert!(rt.state.is_model_favorite("codex", "gpt-5.4"));

    rt.click("model-prov/favorites");
    rt.click("pick-model-0");
    assert_eq!(
        rt.state.active_thread().unwrap().model_selection.model,
        "gpt-5.4"
    );

    // Plan and the current permissions stay visible in the composer, including at their defaults.
    assert!(rt.find("opt-btn/reasoningEffort").is_none());
    assert!(rt.find("composer-runtime-mode").is_some());
    assert!(rt.find("composer-plan-toggle").is_some());

    // Picking a model leaves the 3-pane picker open so Reasoning Effort, Fast, Mode, and Permissions can be set in one flow.
    assert!(rt.find("model-picker-effort-column").is_some());
    assert!(rt.find("model-picker-footer").is_some());
    rt.click("opt-choice/reasoningEffort/xhigh");
    rt.click("picker-speed-fast");
    rt.click("picker-mode-plan");
    rt.click("picker-permissions-toggle");
    rt.click("perm-approval-required");

    let thr = rt.state.active_thread().unwrap();
    assert_eq!(thr.model_selection.option_str("reasoningEffort"), Some("xhigh"));
    assert_eq!(thr.model_selection.option_bool("fastMode"), Some(true));
    assert_eq!(thr.interaction_mode, "plan");
    assert_eq!(thr.runtime_mode, "approval-required");

    // Non-default Permissions (Supervised) and Plan mode surface subtle chips on the compact composer bar.
    rt.click("model-picker-close");
    assert!(rt.find("model-picker-drawer").is_none());
    assert!(rt.find("composer-runtime-mode").is_some());
    assert!(rt.find("composer-plan-toggle").is_some());
}

#[test]
fn deleted_cancelled_and_rolled_back_messages_disappear_immediately() {
    let proj: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "thread": { "id": "thr-del", "title": "Deletion sync" },
        "runs": [
            { "id": "run-ok", "status": "completed", "startedAt": "2026-12-18T10:00:00Z", "userMessageId": "m1" },
            { "id": "run-rb", "status": "rolled_back", "startedAt": "2026-12-18T10:01:00Z", "userMessageId": "m2" },
            { "id": "run-q", "status": "cancelled", "startedAt": null, "userMessageId": "m3" }
        ],
        "visibleTurnItems": [
            { "item": { "id": "it-1", "runId": "run-ok", "type": "user_message", "messageId": "m1", "text": "Keep me", "status": "completed" } },
            { "item": { "id": "it-2", "runId": "run-rb", "type": "user_message", "messageId": "m2", "text": "Rolled back", "status": "completed" } },
            { "item": { "id": "it-3", "runId": "run-q", "type": "user_message", "messageId": "m3", "text": "Deleted queued", "inputIntent": "queued_turn", "status": "completed" } },
            { "item": { "id": "it-4", "runId": "run-ok", "type": "user_message", "messageId": "m4", "text": "Cancelled msg", "status": "cancelled" } }
        ]
    }))
    .expect("decode deletion projection");
    let (items, run_ids) = crate::protocol::extract_timeline_with_runs(&proj);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id(), "it-1");
    assert_eq!(run_ids.get("it-1").map(String::as_str), Some("run-ok"));

    let mut state = AppState::new(false);
    state.selected_thread = Some("thr-del".to_owned());
    state.apply_event(ClientEvent::ThreadTimelineLoaded {
        thread_id: "thr-del".to_owned(),
        items,
        run_ids,
        history_cursor: None,
        has_more_history: false,
    });
    // Add an optimistic local message and a committed second run, then delete/rollback both.
    state.timelines.entry("thr-del".to_owned()).or_default().push(
        TimelineItem::UserMessage {
            id: "local-m-queued".to_owned(),
            message_id: "m-queued".to_owned(),
            text: "Optimistic queued".to_owned(),
            attachments: Vec::new(),
            timestamp: "now".to_owned(),
            automation: None,
        },
    );
    state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: "thr-del".to_owned(),
        item: Box::new(TimelineItem::AssistantMessage {
            id: "it-a2".to_owned(),
            message_id: "a2".to_owned(),
            text: "Reply to roll back".to_owned(),
            streaming: false,
            timestamp: "now".to_owned(),
            meta: None,
        }),
        run_id: Some("run-2".to_owned()),
    });
    assert_eq!(state.active_timeline().len(), 3);

    // Cancelling the queued run removes the optimistic local message by user_message_id.
    state.apply_event(ClientEvent::ThreadRunRemoved {
        thread_id: "thr-del".to_owned(),
        run_id: "run-q2".to_owned(),
        user_message_id: Some("m-queued".to_owned()),
    });
    // Rolling back run-2 removes it-a2 by run_id.
    state.apply_event(ClientEvent::ThreadRunRemoved {
        thread_id: "thr-del".to_owned(),
        run_id: "run-2".to_owned(),
        user_message_id: None,
    });
    // Editing m1 updates its text live.
    state.apply_event(ClientEvent::ThreadMessageTextUpdated {
        thread_id: "thr-del".to_owned(),
        message_id: "m1".to_owned(),
        text: "Keep me (edited)".to_owned(),
        scheduled_task_id: None,
    });

    let remaining = state.active_timeline();
    assert_eq!(remaining.len(), 1);
    assert!(matches!(
        &remaining[0],
        TimelineItem::UserMessage { text, .. } if text == "Keep me (edited)"
    ));
}

#[test]
fn scroll_to_bottom_pill_and_minimap_track_long_turns_deterministically() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let long_reply = (0..40)
        .map(|i| format!("Paragraph {i}: Detailed trace output validating full-turn intersection tracking across long assistant replies."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut items = Vec::new();
    for i in 0..6 {
        items.push(user_msg(&format!("long-u-{i}"), &format!("Prompt number {i}")));
        let reply = if i == 2 {
            long_reply.clone()
        } else {
            format!("Short reply {i}\n\nMore lines to give turn {i} realistic vertical height.")
        };
        items.push(assistant_msg(&format!("long-a-{i}"), &reply));
    }
    state
        .timelines
        .insert("thr-rune-client".to_owned(), items);
    state.selected_thread = Some("thr-rune-client".to_owned());

    let mut rt = Runtime::new(state, view, (1280.0, 720.0), Env::new(true, 1.0));
    for i in 0..4 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(
        !rt.state.timeline_away_from_bottom,
        "starts pinned at bottom"
    );
    assert!(rt.find("scroll-to-bottom-btn").is_none());

    // Scroll up into the middle of Turn 2 so its UserMessage is far above the viewport,
    // yet Turn 2's long AssistantMessage still fills the viewport.
    rt.update(|_, tx| tx.scroll_key_to("item/long-u-2", -350.0));
    for i in 4..10 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(
        rt.state.timeline_away_from_bottom,
        "scrolled well away from bottom should show floating Scroll to end button"
    );
    assert!(
        rt.find("scroll-to-bottom-btn").is_some(),
        "Scroll to end button should be mounted"
    );
    assert!(
        rt.state.minimap_visible_turns.contains("long-u-2"),
        "minimap must keep turn 2 lit while reading mid-way through its long reply; visible={:?}",
        rt.state.minimap_visible_turns
    );
    assert!(
        !rt.state.minimap_visible_turns.contains("long-u-5"),
        "minimap must not jump randomly to the bottom turn while scrolled at turn 2"
    );

    // Clicking floating Scroll to end with real pointer input resets the pill and returns to bottom
    // (using pointer_down/up directly because `rt.click` calls `settle_all`, which re-pins `stick_bottom`).
    let (bx, by) = rt
        .find("scroll-to-bottom-btn")
        .expect("scroll-to-bottom-btn drawn point");
    rt.pointer_move(bx, by);
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    for i in 10..20 {
        rt.frame(1.0 / 60.0);
        let _ = i;
    }
    assert!(!rt.state.timeline_away_from_bottom);
    assert!(rt.find("scroll-to-bottom-btn").is_none());
}

#[test]
fn sidebar_hover_settle_snooze_and_reverse_states() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let target_id = state
        .lab_active_threads()
        .into_iter()
        .find(|t| state.can_snooze_thread(t))
        .expect("has a thread to snooze")
        .id
        .clone();
    let waiting_id = "thr-ws-backpressure".to_owned();

    let mut rt = mount_sized(state, 1280.0, 800.0);

    // A thread waiting on an approval can be settled, but a snooze would wake at once.
    rt.update(|s, _| s.sidebar_hovered_thread = Some("thr-ws-backpressure".to_owned()));
    rt.frame(0.5 / 60.0);
    assert!(rt.find(&format!("row-snooze/{waiting_id}")).is_none());
    assert!(rt.find(&format!("row-settle/{waiting_id}")).is_some());

    // Hover the card to reveal Snooze + Settle action icons.
    let tid_hover = target_id.clone();
    rt.update(move |s, _| s.sidebar_hovered_thread = Some(tid_hover));
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&format!("row-snooze/{target_id}")).is_some());
    assert!(rt.find(&format!("row-settle/{target_id}")).is_some());

    // Snooze via native preset menu -> moves to Snoozed shelf -> wake restores it.
    rt.click(&format!("row-snooze/{target_id}"));
    rt.frame(2.0 / 60.0);
    let snooze_menu = rt.popup_menu().expect("native snooze popup menu");
    assert!(harness::popup_has_item(snooze_menu, "snooze:1h"));
    rt.resolve_popup(Some("snooze:1h")).unwrap();
    rt.frame(3.0 / 60.0);
    assert!(rt.state.partition_lab_threads().snoozed.iter().any(|t| t.id == target_id));
    assert!(!rt.state.lab_active_threads().iter().any(|t| t.id == target_id));

    rt.click("shelf-snoozed");
    let tid_hover2 = target_id.clone();
    rt.update(move |s, _| s.sidebar_hovered_thread = Some(tid_hover2));
    rt.frame(4.0 / 60.0);
    rt.click(&format!("row-unsnooze/{target_id}"));
    rt.frame(5.0 / 60.0);
    assert!(rt.state.lab_active_threads().iter().any(|t| t.id == target_id));

    // Settle via hover checkmark -> moves to Settled shelf -> unsettle restores it.
    rt.state.sidebar_hovered_thread = Some(target_id.clone());
    rt.frame(6.0 / 60.0);
    rt.click(&format!("row-settle/{target_id}"));
    rt.frame(7.0 / 60.0);
    assert!(rt.state.partition_lab_threads().settled.iter().any(|t| t.id == target_id));

    rt.click("shelf-settled");
    rt.state.sidebar_hovered_thread = Some(target_id.clone());
    rt.frame(8.0 / 60.0);
    rt.click(&format!("row-unsettle/{target_id}"));
    rt.frame(9.0 / 60.0);
    assert!(rt.state.lab_active_threads().iter().any(|t| t.id == target_id));
}

#[test]
fn floating_thread_workspace_card_actions_and_toggle() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let mut rt = mount_sized(state, 1440.0, 900.0);

    // Thread Details card starts open by default; clicking toolbar button toggles it closed/open.
    assert!(rt.state.thread_workspace_card_open);
    assert!(rt.find("thread-workspace-card").is_some());
    rt.click("thread-card-toggle");
    rt.frame(0.5 / 60.0);
    assert!(!rt.state.thread_workspace_card_open);
    assert!(rt.find("thread-workspace-card").is_none());
    rt.click("thread-card-toggle");
    rt.frame(1.0 / 60.0);

    assert!(rt.find("thread-workspace-card").is_some());
    assert!(rt.find("thread-workspace-card-popover").is_some());
    assert!(rt.find("card-open-editor").is_some());
    assert!(rt.find("card-actions-toggle").is_some());
    assert!(rt.find("card-branch-toggle").is_some());
    assert!(rt.find("card-git-toggle").is_some());
    assert!(rt.find("card-changes-btn").is_some());

    // Open Actions native menu -> verify settle & cascading snooze submenu exist.
    rt.click("card-actions-toggle");
    rt.frame(2.0 / 60.0);
    let actions_menu = rt.popup_menu().expect("card actions native popup");
    assert!(harness::popup_has_item(actions_menu, "settle"));
    let snooze_sub = harness::popup_submenu(actions_menu, "Snooze thread")
        .expect("Snooze thread submenu");
    assert!(harness::popup_has_item(snooze_sub, "snooze:1h"));
    rt.resolve_popup(None).unwrap();
    rt.frame(2.5 / 60.0);

    // Clicking Changes opens Diff directly inside the Right Panel beside Chat.
    rt.click("card-changes-btn");
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(rt.state.is_right_panel_open());
    assert!(rt.find("diff-workspace").is_some());
    // Opening right panel auto-tucks the card; clicking toolbar button pops it back open.
    assert!(!rt.state.thread_workspace_card_open);

    rt.click("thread-card-toggle");
    rt.frame(4.0 / 60.0);
    assert!(rt.state.thread_workspace_card_open);
    assert!(rt.find("thread-workspace-card-popover").is_some());

    // Beside the docked panel the card doesn't fit, so it is a popover that Esc dismisses.
    assert!(rt.find("thread-card-popover-backdrop").is_some());
    let mut tx = rune::Tx::default();
    assert!(handle_key(&mut rt.state, &KeyEvent::from(Key::Escape), &mut tx));
    assert!(!rt.state.thread_card_shown());
    rt.frame(4.5 / 60.0);
    rt.click("thread-card-toggle");
    rt.frame(4.8 / 60.0);
    assert!(rt.find("thread-workspace-card-popover").is_some());

    // Populate 8 linked PRs + 6 Side Chats and verify their section headers stay pinned
    // above their scroll viewports (never scrolling off/clipping) when wheel-scrolling!
    rt.update(|s, _| {
        let parent_tid = s.selected_thread.clone().expect("active thread");
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == parent_tid) {
            for n in 110..118u64 {
                thr.pull_requests.push(crate::protocol::ThreadPullRequestLink {
                    snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                        state: Some("open".to_owned()),
                        title: Some(format!("PR #{n} optimization")),
                        ..Default::default()
                    })),
                    ..test_pr_link("t3tools/t3code", n)
                });
            }
        }
        for i in 0..6 {
            s.threads.push(ThreadShell {
                lineage: Some(Box::new(test_lineage(&parent_tid, "side_chat"))),
                updated_at: format!("2026-12-18T03:1{i}:00Z"),
                ..test_thread(&format!("sc-card-{i}"), "proj-t3code", &format!("Side chat investigation #{i}"))
            });
        }
    });
    // Let the card finish growing.
    for _ in 0..20 {
        rt.frame(5.0 / 60.0);
    }
    let (_, pr_hdr_y_before) = rt.find("card-linked-prs-hdr").expect("PRs header");
    let (pr_list_x, pr_list_y) = rt.find("card-linked-prs").expect("PRs scroll list");
    let (_, sc_hdr_y_before) = rt.find("card-side-chats-hdr").expect("Side Chats header");
    let (sc_list_x, sc_list_y) = rt.find("card-side-chats").expect("Side Chats scroll list");
    // The capped PR list scrolls, and leaves no gap between its viewport and the header below.
    let (_, pr_top, _, pr_h) = rect_of(&rt, "card-linked-prs").expect("PRs scroll list");
    let (_, sc_top, _, _) = rect_of(&rt, "card-side-chats-hdr").expect("Side Chats header");
    assert!(pr_h < 10.0 * 29.0, "ten pull requests are capped (h={pr_h})");
    let gap = sc_top - (pr_top + pr_h);
    assert!((0.0..24.0).contains(&gap), "no space reserved for clipped rows (gap={gap})");

    rt.wheel(pr_list_x, pr_list_y, -180.0);
    rt.wheel(sc_list_x, sc_list_y, -180.0);
    rt.frame(6.0 / 60.0);
    let (_, pr_hdr_y_after) = rt.find("card-linked-prs-hdr").expect("PRs header after scroll");
    let (_, sc_hdr_y_after) = rt.find("card-side-chats-hdr").expect("Side Chats header after scroll");
    assert!(
        (pr_hdr_y_after - pr_hdr_y_before).abs() < 0.5,
        "Pull Requests title must stay stuck above scroll list ({pr_hdr_y_before} -> {pr_hdr_y_after})"
    );
    assert!(
        (sc_hdr_y_after - sc_hdr_y_before).abs() < 0.5,
        "Side Chats title must stay stuck above scroll list ({sc_hdr_y_before} -> {sc_hdr_y_after})"
    );

    rt.click("thread-card-toggle");
    rt.frame(7.0 / 60.0);
    assert!(!rt.state.thread_workspace_card_open);
    rt.click("rail-prs");
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    rt.click("rail-threads");
    rt.frame(9.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(rt.find("thread-workspace-card").is_none());
}

#[test]
fn usage_page_renders_gpu_chart_share_bars_toggles_and_limits() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.switch_tab(WorkspaceTab::Usage);

    let mut rt = mount_sized(state, 1440.0, 900.0);

    assert!(rt.find("usage-chart-canvas").is_some());
    assert!(rt.find("usage-totals").is_some());
    assert!(rt.find("usage-shares").is_some());
    assert!(rt.find("usage-breakdown-table").is_some());
    assert!(rt.find("usage-provider-filters").is_some());

    // Switch metric to Tokens and breakdown to Day.
    rt.click("usage-metric-tokens");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.usage_metric, UsageMetric::Tokens);

    rt.click("usage-bd-time");
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.usage_breakdown, UsageBreakdownMode::Time);
    assert!(rt.find("usage-time-row-0").is_some());

    // Filter out Codex provider.
    rt.click("usage-filter-codex");
    rt.frame(3.0 / 60.0);
    assert!(rt.state.usage_hidden_providers.contains("codex"));

    // Switch to Limits tab -> period selector hides and provider limit windows render.
    rt.click("usage-metric-limits");
    rt.frame(4.0 / 60.0);
    assert_eq!(rt.state.usage_metric, UsageMetric::Limits);
    assert!(rt.find("usage-window-toggle").is_none());
    assert!(rt.find("usage-limits-list").is_some());
}

#[test]
fn earlier_messages_pagination_prepends_deduped_items_and_anchors_scroll() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let tid = "thr-rune-port".to_owned();
    state.selected_thread = Some(tid.clone());
    state.apply_event(ClientEvent::ThreadTimelineLoaded {
        thread_id: tid.clone(),
        items: vec![user_msg("u-recent", "Latest turn")],
        run_ids: HashMap::new(),
        history_cursor: Some("cursor-page-1".to_owned()),
        has_more_history: true,
    });

    let mut rt = mount_sized(state, 1440.0, 900.0);
    assert!(rt.find("load-earlier-btn").is_some());

    rt.click("load-earlier-btn");
    assert!(rt.state.active_thread_history().unwrap().loading);

    // Prepend an earlier turn plus a duplicate of `u-recent`, and mark no further history.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: vec![
                user_msg("u-older", "Earlier turn"),
                user_msg("u-recent", "Latest turn"),
            ],
            run_ids: HashMap::new(),
            next_cursor: None,
            has_more_history: false,
        });
    });

    assert_eq!(
        rt.state.pending_keep_on_screen.as_deref(),
        Some("turn/u-recent")
    );
    assert!(
        rt.state.pending_instant_commit,
        "prepended earlier history must use instant commit so layout + keep_on_screen land atomically"
    );
    let ids: Vec<&str> = rt
        .state
        .active_timeline()
        .iter()
        .map(TimelineItem::id)
        .collect();
    assert_eq!(ids, vec!["u-older", "u-recent"]);

    rt.frame(1.0 / 60.0);
    assert!(rt.find("load-earlier-btn").is_none());

    // Regression: when existing items start with an orphaned AssistantMessage before a
    // UserMessage, prepending an earlier UserMessage must anchor on `turn/u-recent`
    // (never the reparented AssistantMessage).
    rt.update(|s, _| {
        s.timelines.insert(
            tid.clone(),
            vec![
                assistant_msg("a-orphan", "Orphaned reply"),
                user_msg("u-recent", "Latest turn"),
            ],
        );
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: vec![user_msg("u-owner", "Owner of orphan")],
            run_ids: HashMap::new(),
            next_cursor: None,
            has_more_history: false,
        });
    });
    assert_eq!(
        rt.state.pending_keep_on_screen.as_deref(),
        Some("turn/u-recent")
    );
}

#[test]
fn working_shelf_order_stays_stable_when_updated_at_streams() {
    let mut state = AppState::new(false);
    state.threads = vec![
        ThreadShell {
            status: "running".to_owned(),
            created_at: "2026-12-18T01:00:00Z".to_owned(),
            latest_user_authored_message_at: Some("2026-12-18T01:10:00Z".into()),
            updated_at: "2026-12-18T01:11:00Z".to_owned(),
            ..test_thread("w-1", "p1", "First started")
        },
        ThreadShell {
            status: "running".to_owned(),
            created_at: "2026-12-18T01:00:00Z".to_owned(),
            latest_user_authored_message_at: Some("2026-12-18T01:20:00Z".into()),
            updated_at: "2026-12-18T01:21:00Z".to_owned(),
            ..test_thread("w-2", "p1", "Second started")
        },
        ThreadShell {
            status: "running".to_owned(),
            created_at: "2026-12-18T01:00:00Z".to_owned(),
            latest_user_authored_message_at: Some("2026-12-18T01:30:00Z".into()),
            updated_at: "2026-12-18T01:31:00Z".to_owned(),
            ..test_thread("w-3", "p1", "Third started")
        },
    ]
    .into();

    let before: Vec<&str> = state
        .lab_working_threads()
        .into_iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(before, vec!["w-3", "w-2", "w-1"]);

    // Simulate streaming updates bumping `updated_at` on `w-1` past `w-3`.
    state.threads[0].updated_at = "2026-12-18T05:00:00Z".to_owned();
    let after: Vec<&str> = state
        .lab_working_threads()
        .into_iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(
        after,
        vec!["w-3", "w-2", "w-1"],
        "Working shelf must not jump around on streaming updated_at ticks"
    );
}

#[test]
fn sidebar_search_history_clock_and_context_search_snippets() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.remember_search_query("backpressure");
    state.remember_search_query("metal gpu");

    let mut rt = mount_sized(state, 1440.0, 900.0);

    // Clock button toggles Search History list (recent searches).
    rt.click("header-search-history-toggle");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("sidebar-search-history").is_some());
    assert!(rt.find("recent-search/0").is_some());

    // Clicking a recent search populates search & closes history.
    rt.click("recent-search/0");
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.search.text, "metal gpu");
    assert!(!rt.state.search_history_open);

    // Server context search returns an older settled thread + snippet.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "metal gpu".to_owned(),
            matches: vec![ThreadSearchMatch {
                thread_id: "thr-old-settled".to_owned(),
                project_id: "proj-t3code".to_owned(),
                source: "assistant".to_owned(),
                snippet: "Switched compositor to Metal GPU pipeline for 120Hz scrolling."
                    .to_owned(),
                ..Default::default()
            }],
            threads: vec![ThreadShell {
                settled_override: Some("settled".into()),
                updated_at: "2026-12-10T10:00:00Z".to_owned(),
                ..test_thread("thr-old-settled", "proj-t3code", "Historical shader pass")
            }],
        });
    });
    rt.frame(3.0 / 60.0);
    assert!(rt.find("search-result/thr-old-settled").is_some());

    // Clear search history via clock toggle + Clear button.
    rt.click("header-search-history-toggle");
    rt.frame(4.0 / 60.0);
    rt.click("clear-search-history");
    rt.frame(5.0 / 60.0);
    assert!(rt.state.persisted.recent_searches.is_empty());
}

#[test]
fn multi_pr_badge_and_github_pr_detail_drawer() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let tid = state.threads[0].id.clone();
    state.threads[0].pull_requests.push(crate::protocol::ThreadPullRequestLink {
        snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
            state: Some("open".to_owned()),
            title: Some("Multi-PR follow-up".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("t3tools/t3code", 3796)
    });

    let badge = state.threads[0].pr_badge().expect("multi-PR badge");
    assert_eq!(badge.text, "+2");
    assert_eq!(badge.total_count, 2);

    let mut rt = mount_sized(state, 1440.0, 900.0);

    // Clicking the PR badge opens the in-app GitHub PR drawer with multi-PR switcher.
    rt.click(&format!("pr-badge/{tid}"));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("pr-detail-drawer").is_some());
    assert!(rt.find("pr-view-switcher").is_some());
    assert!(rt.find("pr-switch/t3tools/t3code#3795").is_some());
    assert!(rt.find("pr-switch/t3tools/t3code#3796").is_some());

    // Populate GitHub detail, activity, and diff -> verify all 4 tabs render cleanly.
    rt.state.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: "t3tools/t3code#3795".to_owned(),
        detail: Box::new(PullRequestDetail {
            body: "Detailed PR body".to_owned(),
            head_branch: "feat/desktop-rune".to_owned(),
            base_branch: "main".to_owned(),
            checks: vec![crate::protocol::PullRequestCheck {
                name: "ci/tests".to_owned(),
                status: "success".to_owned(),
                description: None,
                url: None,
                required: Some(true),
            }],
            ..test_pr_detail("t3tools/t3code", 3795, "Native Rune desktop client")
        }),
    });
    rt.state.apply_event(ClientEvent::PullRequestDiffLoaded {
        key: "t3tools/t3code#3795".to_owned(),
        diff: PullRequestDiffResult {
            patch: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,2 @@\n fn a() {}\n+fn b() {}\n".to_owned(),
            truncated: false,
            ..Default::default()
        },
    });
    rt.frame(2.0 / 60.0);

    rt.click("pr-tab-checks");
    rt.frame(3.0 / 60.0);
    assert!(rt.find("pr-check/0").is_some());

    rt.click("pr-tab-files");
    rt.frame(4.0 / 60.0);
    assert!(rt.find("pr-file/0").is_some());

    // Switch to the second tracked PR on this thread (opens as a peer Right Panel tab).
    rt.click("pr-switch/t3tools/t3code#3796");
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.active_pr_view.as_ref().unwrap().number, 3796);
    assert!(rt.find("rp-tab/pr:t3tools/t3code#3795").is_some());
    assert!(rt.find("rp-tab/pr:t3tools/t3code#3796").is_some());

    // Closing #3796 activates peer tab #3795; closing the last tab (#3795) closes the right panel.
    rt.click("rp-tab-close/pr:t3tools/t3code#3796");
    rt.frame(6.0 / 60.0);
    assert_eq!(rt.state.active_pr_view.as_ref().unwrap().number, 3795);

    rt.click("rp-tab-close/pr:t3tools/t3code#3795");
    rt.frame(7.0 / 60.0);
    assert!(rt.find("pr-detail-drawer").is_none());
    assert!(!rt.state.is_right_panel_open());
    assert!(rt.find("rp-empty-launcher").is_none());
}

#[test]
fn pr_badge_hover_card_lists_all_linked_prs_and_opens_clicked_pr() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let tid = state.threads[0].id.clone();
    state.threads[0].worktree_path =
        Some("/Users/demo/.t3/worktrees/t3code/t3-00000001-0000000000000001".into());
    state.threads[0].pull_requests.push(crate::protocol::ThreadPullRequestLink {
        snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
            state: Some("merged".to_owned()),
            title: Some("Follow-up multi-PR popover".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("t3tools/t3code", 3796)
    });

    let mut rt = mount_sized(state, 1440.0, 900.0);

    // Hover over the `+2` PR badge -> floating Thread Hover Card shows metadata + every linked PR.
    let (bx, by) = rt.find(&format!("pr-badge/{tid}")).expect("PR badge rendered");
    rt.pointer_move(bx, by);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.pr_hover.active.as_deref(), Some(tid.as_str()));
    assert!(rt.find("thread-hover-meta").is_some());
    assert!(rt.find("pr-hover-list").is_some());
    assert!(rt.find("pr-hover-row/3795").is_some());
    assert!(rt.find("pr-hover-row/3796").is_some());

    // Clicking the second PR inside the hover card opens it directly in the Right Panel.
    rt.click("pr-hover-row/3796");
    rt.frame(2.0 / 60.0);
    assert!(rt.state.pr_hover.active.is_none());
    assert_eq!(rt.state.active_pr_view.as_ref().unwrap().number, 3796);
    assert!(rt.find("pr-detail-drawer").is_some());
}

#[test]
fn sidebar_scrolls_past_many_threads_to_bottom_shelves() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    for i in 0..30 {
        state.threads.push(ThreadShell {
            updated_at: format!("2026-12-18T01:{:02}:00Z", 59 - i),
            created_at: format!("2026-12-18T01:{:02}:00Z", 59 - i),
            ..test_thread(&format!("thr-scroll-{i:02}"), "proj-t3code", &format!("Scrollable thread #{i}"))
        });
    }
    let mut rt = mount_sized(state, 1320.0, 720.0);

    // Sticky shelves (Working & Settled) stay docked inside the 720px viewport BEFORE scrolling!
    let (_, settled_y_before) = rt
        .find("shelf-settled")
        .expect("settled shelf sticky in viewport");
    assert!(
        settled_y_before < 710.0,
        "sticky Settled shelf must be visible before scrolling (got y={settled_y_before})"
    );
    if let Some((_, working_y_before)) = rt.find("shelf-working") {
        assert!(
            working_y_before < settled_y_before,
            "Working shelf must stay docked above Settled"
        );
    }

    if let Some((_, before_y)) = rt.find("thread/thr-scroll-29") {
        assert!(
            before_y > 700.0,
            "last thread should start below the 720px viewport before scrolling (got y={before_y})"
        );
    }

    let (cx, cy) = rt.find("lab-sidebar-body").expect("sidebar scroll viewport");
    for step in 1..=20 {
        rt.wheel(cx, cy, -180.0);
        rt.frame(step as f64 / 60.0);
    }

    let (_, after_y) = rt
        .find("thread/thr-scroll-29")
        .expect("last thread mounted and visible after scroll");
    assert!(
        after_y < 700.0,
        "sidebar must scroll smoothly down to bring last thread into viewport (after_y={after_y})"
    );
}

#[test]
fn markdown_pr_link_expands_in_right_panel_and_panel_maximizes() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let mut rt = mount_sized(state, 1440.0, 900.0);

    assert!(!rt.state.is_right_panel_open());
    rt.update(|s, _| {
        s.handle_markdown_link("https://github.com/t3tools/t3code/pull/3795");
    });
    rt.frame(1.0 / 60.0);

    assert!(rt.state.is_right_panel_open());
    assert_eq!(rt.state.active_pr_view.as_ref().unwrap().number, 3795);
    assert!(rt.find("pr-detail-drawer").is_some());
    assert!(rt.find("rp-tab/pr:t3tools/t3code#3795").is_some());

    // Maximize right panel -> hides chat column; Restore -> returns side-by-side.
    rt.click("rp-maximize-toggle");
    rt.frame(2.0 / 60.0);
    assert!(rt.state.is_right_panel_maximized());
    assert!(rt.find("chat-workspace").is_none());
    assert!(rt.find("pr-detail-drawer").is_some());

    rt.click("rp-maximize-toggle");
    rt.frame(3.0 / 60.0);
    assert!(!rt.state.is_right_panel_maximized());
    assert!(rt.find("chat-workspace").is_some());
}

#[test]
fn composer_command_popup_filters_navigates_and_executes_commands() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let mut rt = mount(state);

    // Typing `/` opens the command popup with built-in commands, provider slash commands, and skills.
    rt.update(|s, _| {
        s.composer = TextEdit::new("/");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.composer.focused = true;
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-command-menu").is_some());
    assert!(rt.find("composer-cmd/builtin/plan").is_some());
    assert!(rt.find("composer-cmd/prov-cmd/compact").is_some());
    assert!(rt.find("composer-cmd/skill/test-t3-app").is_some());

    // Filtering `/pl` and accepting switches the active thread to Plan mode and clears composer.
    rt.update(|s, _| {
        s.composer = TextEdit::new("/pl");
        s.composer.anchor = 3;
        s.composer.focus = 3;
        s.composer_menu_accept(0);
    });
    rt.frame(2.0 / 60.0);
    assert_eq!(
        rt.state.active_thread().map(|t| t.interaction_mode.as_str()),
        Some("plan")
    );
    assert!(rt.state.composer.text.is_empty());

    // Filtering `/comp` and accepting inserts `/compact ` into composer.
    rt.update(|s, _| {
        s.composer = TextEdit::new("/comp");
        s.composer.anchor = 5;
        s.composer.focus = 5;
        s.composer_menu_accept(0);
    });
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.composer.text, "/compact ");
}

#[test]
fn search_clear_button_done_badge_and_palette_keyboard_navigation() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let mut rt = mount(state);

    // 1. Typing in sidebar search shows explicit working `×` clear button inside the box.
    rt.update(|s, _| {
        s.search = TextEdit::new("spike");
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("search-clear-btn").is_some());
    rt.click("search-clear-btn");
    rt.frame(2.0 / 60.0);
    assert!(rt.state.search.text.is_empty());

    // 2. Background thread finishing (`running` -> `idle`) shows green `(✓) Done` badge until visited.
    let other_id = "thr-ws-backpressure".to_owned();
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == other_id) {
            t.status = "running".to_owned();
            t.pending_runtime_request = None;
            t.last_error = None;
        }
        let mut finished = s
            .threads
            .iter()
            .find(|t| t.id == other_id)
            .unwrap()
            .clone();
        finished.status = "idle".to_owned();
        finished.latest_run_completed_at = Some(now_iso8601_utc().into());
        s.apply_event(ClientEvent::ThreadUpdated(Box::new(finished)));
    });
    rt.frame(3.0 / 60.0);
    assert!(rt.find("row-done/thr-ws-backpressure").is_some());

    // Visiting the thread clears the unseen `Done` badge.
    rt.click("thread/thr-ws-backpressure");
    rt.frame(4.0 / 60.0);
    assert!(rt.find("row-done/thr-ws-backpressure").is_none());

    // 3. Command Palette supports Up/Down keyboard navigation and runs the selected command.
    rt.update(|s, tx| {
        s.open_modal(ActiveModal::CommandPalette);
        assert_eq!(s.palette_selected_idx, 0);
        s.palette_move(1, tx);
        assert_eq!(s.palette_selected_idx, 1);
        s.palette_move(-1, tx);
        assert_eq!(s.palette_selected_idx, 0);
        // Index 0 is "New thread in…" -> opens New Thread project picker from palette.
        s.palette_accept_selected();
    });
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.active_modal, ActiveModal::NewThread);
    assert!(rt.state.new_thread_from_palette);
}

#[test]
fn clicking_thread_focuses_composer_and_slash_commands_support_side_btw_clear() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.composer.focused = false;
    let mut rt = mount(state);

    // Clicking a thread in the sidebar immediately focuses the chat composer input.
    rt.click("thread/thr-ws-backpressure");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-ws-backpressure")
    );
    assert!(
        rt.state.composer.focused,
        "clicking a sidebar thread must focus the composer input"
    );

    // Slash menu floats as an overlay without shifting the composer or timeline!
    let (_, composer_y_before) = rt.find("composer-card").expect("composer-card before slash");
    rt.update(|s, _| {
        s.composer = TextEdit::new("/");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.composer.focused = true;
    });
    rt.frame(2.0 / 60.0);
    assert!(rt.find("composer-popover-overlay").is_some());
    assert!(rt.find("composer-cmd/builtin/model").is_some());
    assert!(rt.find("composer-cmd/builtin/side").is_some());
    assert!(rt.find("composer-cmd/builtin/btw").is_some());
    assert!(rt.find("composer-cmd/builtin/clear").is_some());
    let (_, composer_y_after) = rt.find("composer-card").expect("composer-card with slash");
    assert!(
        (composer_y_after - composer_y_before).abs() < 1.0,
        "floating slash popover must not shift composer/timeline ({composer_y_before} -> {composer_y_after})"
    );

    // Accepting `/clear` arms fresh session and shows banner above composer.
    rt.click("composer-cmd/builtin/clear");
    rt.frame(3.0 / 60.0);
    assert!(rt.state.is_fresh_session_armed());
    assert!(rt.find("composer-fresh-session-banner").is_some());

    // Submitting `/side quick question` opens a Side Chat tab in the Right Panel while
    // keeping the parent thread active on the left!
    let parent_tid = rt.state.selected_thread.clone().unwrap();
    let prev_count = rt.state.threads.len();
    rt.update(|s, _| {
        s.composer = TextEdit::new("/side quick question");
        s.submit_composer();
    });
    rt.frame(4.0 / 60.0);
    assert_eq!(rt.state.threads.len(), prev_count + 1);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(parent_tid.as_str()),
        "/side must keep the parent thread selected in the main column"
    );
    assert!(rt.state.is_right_panel_open());
    let side_tid = match rt.state.active_right_panel_surface().map(|s| &s.kind) {
        Some(RightPanelSurfaceKind::SideChat { thread_id, title }) => {
            assert!(title.contains("quick question"));
            thread_id.clone()
        }
        other => panic!("expected SideChat right panel tab, got {other:?}"),
    };
    assert!(rt.find(&format!("rp-side-chat/{side_tid}")).is_some());
    assert!(rt.find(&format!("side-chat-input/{side_tid}")).is_some());

    // Sending a follow-up in the Side Chat tab updates only the side chat timeline.
    rt.update(|s, _| {
        *s.side_chat_composer_mut(&side_tid) = TextEdit::new("Follow-up in side tab");
        s.send_side_chat_message(&side_tid);
    });
    rt.frame(5.0 / 60.0);
    assert!(
        rt.state
            .timelines
            .get(&side_tid)
            .is_some_and(|items| items.iter().any(|it| matches!(it, TimelineItem::UserMessage { text, .. } if text == "Follow-up in side tab")))
    );
}

#[test]
fn usage_chart_renders_bars_by_default_without_area_toggle() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.switch_tab(WorkspaceTab::Usage);
    let rt = mount(state);

    assert!(rt.find("usage-chart-style-toggle").is_none());
    assert!(rt.find("usage-chart-canvas").is_some());
    assert!(rt.find("usage-x-first").is_some());
    assert!(rt.find("usage-x-last").is_some());
}

#[test]
fn ghostty_terminal_parses_vt_encodes_keys_resizes_and_renders() {
    let mut term = GhosttyTerminal::new(80, 24, true);
    let replies = term.feed(b"\x1b]2;zsh \xe2\x80\x94 t3code\x07\x1b[1;32mhello\x1b[0m world\x1b[6n");
    assert_eq!(term.snapshot().title, "zsh — t3code");
    assert!(
        !replies.is_empty(),
        "DSR cursor position query (CSI 6 n) must emit a PtyWrite reply"
    );
    let row0_text: String = term.snapshot().rows_data[0]
        .text_runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert!(row0_text.contains("hello") && row0_text.contains("world"));

    // Key encoding: Ctrl+C, ArrowUp, Enter, printable text, and Cmd passthrough.
    let ctrl_c = term.encode_key(&KeyEvent {
        key: Key::Text("c".to_owned()),
        mods: rune::Mods {
            ctrl: true,
            ..Default::default()
        },
    });
    assert_eq!(ctrl_c.as_deref(), Some(&[0x03][..]));
    let up = term.encode_key(&KeyEvent::from(Key::Up));
    assert_eq!(up.as_deref(), Some(&b"\x1b[A"[..]));
    let cmd_k = term.encode_key(&key_ev(Key::Command('k'), true, false, false));
    assert!(cmd_k.is_none(), "macOS Cmd shortcuts must pass through to host shell");

    // Bracketed paste mode wraps payload in CSI 200~ ... CSI 201~.
    let _ = term.feed(b"\x1b[?2004h");
    let pasted = term.encode_paste("echo hi\n");
    assert!(pasted.starts_with(b"\x1b[200~") && pasted.ends_with(b"\x1b[201~"));

    // Resize updates grid dimensions cleanly.
    assert!(term.resize(120, 36, 8, 18));
    assert_eq!((term.cols(), term.rows()), (120, 36));

    // Renders cleanly in both bottom drawer and right-panel Terminal tab.
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.open_right_panel_terminal();
    let rt = mount(state);
    assert!(rt.find("terminal-panel-surface").is_some());
    assert!(rt.find("ghostty-terminal-surface").is_some());
}

#[test]
fn vcs_branch_changes_and_subtle_notifications_decode_cleanly() {
    let raw_vcs = serde_json::json!({
        "isRepo": true,
        "refName": "feat/batch-query-index",
        "hasWorkingTreeChanges": false,
        "workingTree": { "files": [], "insertions": 0, "deletions": 0 },
        "branchChanges": {
            "baseRef": "origin/main",
            "insertions": 245,
            "deletions": 31
        }
    });
    let status: VcsStatus = serde_json::from_value(raw_vcs).expect("parse VcsStatus");
    let mut state = AppState::new(false);
    state.vcs_status = Some(status);
    assert_eq!(
        state.resolved_vcs_changes(),
        ("vs origin/main".to_owned(), 245, 31)
    );

    let notif = serde_json::json!({
        "id": "notif-1",
        "type": "notification",
        "source": { "kind": "monitor" },
        "outcome": "completed",
        "summary": "PR #119 CI checks passed",
        "detail": "All 6 checks succeeded"
    });
    match TimelineItem::from_turn_item_value(&notif, &[]) {
        Some(TimelineItem::Notice {
            title,
            body,
            is_error,
            is_subtle,
            source_kind,
            ..
        }) => {
            assert_eq!(title, "PR #119 CI checks passed");
            assert_eq!(body, "All 6 checks succeeded");
            assert!(!is_error);
            assert!(is_subtle);
            assert_eq!(source_kind.as_deref(), Some("monitor"));
        }
        other => panic!("expected subtle Notice for monitor notification, got {other:?}"),
    }

    let empty_notice = serde_json::json!({
        "id": "empty-notice",
        "type": "system_notice",
        "message": ""
    });
    assert!(
        TimelineItem::from_turn_item_value(&empty_notice, &[]).is_none(),
        "empty system_notice must not render an empty warning box"
    );
}

#[test]
fn toggling_right_panel_preserves_timeline_scroll_and_bounded_snapshot_preserves_history() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let tid = "thr-scroll-stable".to_owned();
    state.threads.insert(
        0,
        ThreadShell {
            updated_at: "2026-12-18T14:59:00Z".to_owned(),
            ..test_thread(&tid, "proj-t3code", "Scroll stability thread")
        },
    );
    state.selected_thread = Some(tid.clone());
    let long_para = (0..18)
        .map(|p| format!("Line {p}: Long wrapped paragraph content that reflows vertically whenever the chat column narrows on a right-panel split toggle."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut items = Vec::new();
    for i in 0..5 {
        items.push(user_msg(&format!("st-u-{i}"), &format!("Question {i}")));
        items.push(assistant_msg(&format!("st-a-{i}"), &long_para));
    }
    state.apply_event(ClientEvent::ThreadTimelineLoaded {
        thread_id: tid.clone(),
        items: items.clone(),
        run_ids: HashMap::new(),
        history_cursor: Some("cur-1".to_owned()),
        has_more_history: true,
    });
    // Prepend an earlier page, then receive a refreshed bounded snapshot — earlier item must survive!
    state.apply_event(ClientEvent::ThreadHistoryPageLoaded {
        thread_id: tid.clone(),
        items: vec![user_msg("st-u-earlier", "Older message")],
        run_ids: HashMap::new(),
        next_cursor: Some("cur-2".to_owned()),
        has_more_history: true,
    });
    state.apply_event(ClientEvent::ThreadTimelineLoaded {
        thread_id: tid.clone(),
        items,
        run_ids: HashMap::new(),
        history_cursor: Some("cur-1".to_owned()),
        has_more_history: true,
    });
    assert_eq!(
        state.active_timeline().first().map(TimelineItem::id),
        Some("st-u-earlier"),
        "bounded snapshot refresh must not wipe loaded earlier history"
    );
    assert_eq!(
        state.active_thread_history().and_then(|h| h.cursor.as_deref()),
        Some("cur-2"),
        "bounded snapshot refresh must preserve earlier history cursor"
    );

    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    for i in 0..4 {
        rt.frame(i as f64 / 60.0);
    }
    // Scroll up to Turn 2, record its screen Y, toggle right panel open and closed,
    // and verify Turn 2 stays anchored cleanly without jumping off screen.
    rt.update(|_, tx| tx.scroll_key_to("turn/st-u-2", 80.0));
    for i in 4..8 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(rt.state.timeline_away_from_bottom);
    let (_, y_before) = rt.find("item/st-u-2").expect("turn 2 visible before toggle");

    // Use real pointer events (avoiding `rt.click`'s artificial `settle_all` re-pin)
    // and verify Turn 2 stays rock-solid across multiple frames on BOTH open and close!
    let (tx_x, tx_y) = rt.find("inspector-toggle").expect("inspector-toggle button");
    rt.pointer_move(tx_x, tx_y);
    rt.pointer_down(tx_x, tx_y);
    rt.pointer_up(tx_x, tx_y);
    for f in 0..10 {
        rt.frame(1.0 / 60.0);
        assert!(rt.state.is_right_panel_open());
        let (_, y_open) = rt.find("item/st-u-2").expect("turn 2 stays visible after opening panel");
        assert!(
            (y_open - y_before).abs() < 20.0,
            "opening right panel frame {f} must keep visible turn locked (before={y_before}, open={y_open})"
        );
    }
    assert!(rt.find("rp-empty-launcher").is_some());

    let (tx_x2, tx_y2) = rt.find("inspector-toggle").expect("inspector-toggle button");
    rt.pointer_move(tx_x2, tx_y2);
    rt.pointer_down(tx_x2, tx_y2);
    rt.pointer_up(tx_x2, tx_y2);
    for f in 0..10 {
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.is_right_panel_open());
        let (_, y_closed) = rt.find("item/st-u-2").expect("turn 2 stays visible after closing panel");
        assert!(
            (y_closed - y_before).abs() < 20.0,
            "closing right panel frame {f} must keep visible turn locked (before={y_before}, closed={y_closed})"
        );
    }
}

#[test]
fn icon_hover_tooltips_show_action_and_shortcut_and_shift_cmd_b_toggles_details() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let mut rt = mount(state);

    assert!(rt.find("thread-card-toggle").is_some());
    assert!(rt.find("icon-tooltip-body").is_none());

    rt.update(|s, _| {
        s.show_tooltip(
            "thread-card-toggle",
            "Toggle thread details",
            Some("⇧⌘B"),
            rune_kit::Placement::Bottom,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("icon-tooltip-body").is_some(),
        "tooltip overlay must mount when an icon tooltip is active"
    );
    let tip = rt.state.active_tooltip.as_ref().expect("active tooltip");
    assert_eq!(tip.action, "Toggle thread details");
    assert_eq!(tip.shortcut, Some("⇧⌘B"));

    // Leaving clears tooltip
    rt.update(|s, _| {
        assert!(s.hide_tooltip("thread-card-toggle"));
    });
    rt.frame(2.0 / 60.0);
    assert!(rt.find("icon-tooltip-body").is_none());

    // ⇧⌘B toggles thread details card cleanly without toggling the sidebar
    let before_open = rt.state.thread_workspace_card_open;
    let before_sidebar = rt.state.is_thread_list_visible();
    let ev = key_ev(Key::Command('b'), true, true, false);
    let mut tx = rune::Tx::default();
    assert!(handle_key(&mut rt.state, &ev, &mut tx));
    assert_eq!(rt.state.thread_workspace_card_open, !before_open);
    assert_eq!(rt.state.is_thread_list_visible(), before_sidebar);
}

#[test]
fn per_thread_scroll_position_persists_across_repeated_switches_with_scroll_to_end_button() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();

    let make_long_timeline = |prefix: &str, turns: usize| -> Vec<TimelineItem> {
        let body = (0..14)
            .map(|i| format!("{prefix} paragraph line {i} with detailed profiling notes so this turn is tall."))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut items = Vec::new();
        for t in 0..turns {
            items.push(user_msg(&format!("{prefix}-u-{t}"), &format!("{prefix} turn {t}")));
            items.push(assistant_msg(&format!("{prefix}-a-{t}"), &body));
        }
        items
    };

    for id in ["thr-mem-a", "thr-mem-b", "thr-mem-c"] {
        state.threads.insert(
            0,
            ThreadShell {
                updated_at: "2026-12-18T14:59:00Z".to_owned(),
                ..test_thread(id, "proj-t3code", &format!("Memory {id}"))
            },
        );
    }
    state.timelines.insert("thr-mem-a".to_owned(), make_long_timeline("ma", 6));
    state.timelines.insert("thr-mem-b".to_owned(), make_long_timeline("mb", 6));
    // Thread C starts empty and loads asynchronously when first visited.
    state.selected_thread = Some("thr-mem-a".to_owned());

    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    for i in 0..4 {
        rt.frame(i as f64 / 60.0);
    }

    // Scroll Thread A up to Turn 1 so it is clearly away from bottom.
    rt.update(|_, tx| tx.scroll_key_to("turn/ma-u-1", 60.0));
    for i in 4..8 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(
        rt.state.timeline_away_from_bottom,
        "Thread A scrolled mid-thread must mark away_from_bottom"
    );
    assert!(
        rt.find("scroll-to-bottom-btn").is_some(),
        "Scroll to end button must appear when scrolled mid-thread"
    );
    let saved_a = rt
        .state
        .thread_scroll_positions
        .borrow()
        .get("thr-mem-a")
        .cloned()
        .expect("Thread A scroll position must be recorded");
    assert!(!saved_a.at_bottom && saved_a.offset_y > 100.0);

    // Bounce across A -> B -> C (async load) -> A -> B -> A multiple times.
    let mut t = 8.0 / 60.0;
    for round in 0..5 {
        // Switch to Thread B (should land at bottom, NEVER jump to top)
        rt.update(|s, tx| {
            s.select_thread("thr-mem-b".to_owned());
            s.apply_pending_layout_effects(tx);
        });
        for _ in 0..4 {
            rt.frame(t);
            t += 1.0 / 60.0;
        }
        assert!(
            !rt.state.timeline_away_from_bottom,
            "round {round}: Thread B at bottom must stay at bottom"
        );
        assert!(
            rt.find("item/mb-u-5").is_some(),
            "round {round}: Thread B bottom turn must remain visible"
        );

        // Switch to Thread C (async load on round 0)
        rt.update(|s, tx| {
            s.select_thread("thr-mem-c".to_owned());
            s.apply_pending_layout_effects(tx);
        });
        rt.frame(t);
        t += 1.0 / 60.0;
        if round == 0 {
            let items_c = make_long_timeline("mc", 6);
            rt.update(|s, tx| {
                s.apply_event(ClientEvent::ThreadTimelineLoaded {
                    thread_id: "thr-mem-c".to_owned(),
                    items: items_c.clone(),
                    run_ids: HashMap::new(),
                    history_cursor: None,
                    has_more_history: false,
                });
                s.apply_pending_layout_effects(tx);
            });
        }
        for _ in 0..4 {
            rt.frame(t);
            t += 1.0 / 60.0;
        }
        assert!(
            !rt.state.timeline_away_from_bottom,
            "round {round}: Thread C must land at bottom (not top) after load & switches"
        );

        // Switch back to Thread A -> must restore saved mid-thread offset & show Scroll-to-end!
        rt.update(|s, tx| {
            s.select_thread("thr-mem-a".to_owned());
            s.apply_pending_layout_effects(tx);
        });
        for _ in 0..5 {
            rt.frame(t);
            t += 1.0 / 60.0;
        }
        assert!(
            rt.state.timeline_away_from_bottom,
            "round {round}: returning to mid-scrolled Thread A must preserve away_from_bottom"
        );
        assert!(
            rt.find("scroll-to-bottom-btn").is_some(),
            "round {round}: Scroll to end button must remain visible after returning to Thread A"
        );
        let cur_a = rt
            .state
            .thread_scroll_positions
            .borrow()
            .get("thr-mem-a")
            .cloned()
            .expect("Thread A saved scroll");
        assert!(
            (cur_a.offset_y - saved_a.offset_y).abs() < 40.0,
            "round {round}: Thread A must stay at its saved scroll offset (saved={}, cur={})",
            saved_a.offset_y,
            cur_a.offset_y
        );
    }
}

#[test]
fn side_chat_electron_parity_dedups_user_message_adds_context_chip_and_reopens_from_details() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.composer = TextEdit::new("Keep this main draft intact");

    // Opening side chat via `+` must NOT wipe the main composer draft.
    state.start_side_chat(None);
    assert_eq!(state.composer.text, "Keep this main draft intact");
    assert!(state.is_right_panel_open());

    let side_tid = match state.active_right_panel_surface().map(|sf| &sf.kind) {
        Some(RightPanelSurfaceKind::SideChat { thread_id, .. }) => thread_id.clone(),
        other => panic!("expected SideChat surface, got {other:?}"),
    };

    // Send a message in side chat, then receive server's ThreadItemUpserted with the same message_id:
    // must NOT render a duplicate user message bubble!
    *state.side_chat_composer_mut(&side_tid) = TextEdit::new("what is the main thread about?");
    state.send_side_chat_message(&side_tid);
    let sent_mid = state
        .timelines
        .get(&side_tid)
        .and_then(|v| v.first())
        .and_then(|it| match it {
            TimelineItem::UserMessage { message_id, .. } => Some(message_id.clone()),
            _ => None,
        })
        .expect("optimistic side chat user message");

    state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: side_tid.clone(),
        item: Box::new(TimelineItem::UserMessage {
            id: "server-turn-item-1".to_owned(),
            message_id: sent_mid,
            text: "what is the main thread about?".to_owned(),
            attachments: Vec::new(),
            timestamp: "now".to_owned(),
            automation: None,
        }),
        run_id: None,
    });
    let user_msg_count = state
        .timelines
        .get(&side_tid)
        .map(|items| {
            items
                .iter()
                .filter(|it| matches!(it, TimelineItem::UserMessage { .. }))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        user_msg_count, 1,
        "server echo matching message_id must deduplicate optimistic side-chat message"
    );

    // `Add to chat` attaches the side chat as a context chip on the main composer.
    state.add_side_chat_to_main_composer(&side_tid);
    assert!(
        state
            .composer_context_threads
            .iter()
            .any(|c| c.1 == side_tid),
        "Add to chat must attach side chat reference to main composer context chips"
    );

    // Close the side chat tab; since it has messages it remains available in Thread Details -> Side chats.
    let sid = state
        .active_right_panel_surface()
        .expect("active surface")
        .id
        .clone();
    state.right_panel_close_surface(&sid);
    let parent_tid = state.selected_thread.clone().expect("parent thread");
    let side_list = state.thread_side_chats(&parent_tid);
    assert!(
        side_list.iter().any(|t| t.id == side_tid),
        "closed non-empty side chat must appear in Thread Details side chats list"
    );
    state.reopen_existing_side_chat(&side_tid);
    assert!(matches!(
        state.active_right_panel_surface().map(|sf| &sf.kind),
        Some(RightPanelSurfaceKind::SideChat { thread_id, .. }) if thread_id == &side_tid
    ));
}

#[test]
fn pull_requests_grouped_by_attention_ready_merged_closed_with_linked_threads_and_project_filter() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
    state.projects.push(ProjectShell {
        id: "proj-billing".to_owned(),
        title: "billing-api".to_owned(),
        workspace_root: "/Users/demo/dev/billing-api".to_owned(),
        ..ProjectShell::default()
    });
    state.threads.push(ThreadShell {
        branch: Some("feat/batch-query-index".into()),
        updated_at: "2026-12-18T15:00:00Z".to_owned(),
        pull_requests: vec![test_pr_link("acme/orders-core-rs", 104)],
        ..test_thread("thr-pr-104", "proj-t3code", "Batch query index thread")
    });
    state.threads.push(ThreadShell {
        branch: Some("feat/rebase-cache".into()),
        updated_at: "2026-12-18T15:01:00Z".to_owned(),
        pull_requests: vec![test_pr_link("acme/orders-core-rs", 105)],
        ..test_thread("thr-pr-105", "proj-t3code", "Rebase cache eviction PR")
    });
    state.pull_requests = vec![
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "octocat".to_owned(),
                name: None,
            })),
            head_branch: "feat/batch-query-index".to_owned(),
            base_branch: "main".to_owned(),
            checks_state: Some("passing".to_owned()),
            review_decision: Some("changes_requested".to_owned()),
            ..test_pr("proj-t3code", "acme/orders-core-rs", 104, "Batch query index")
        },
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "octocat".to_owned(),
                name: None,
            })),
            head_branch: "feat/rebase-cache".to_owned(),
            base_branch: "main".to_owned(),
            mergeability: "conflicting".to_owned(),
            rebase_required: Some(true),
            checks_state: Some("passing".to_owned()),
            ..test_pr("proj-t3code", "acme/orders-core-rs", 105, "Cache allocator pools")
        },
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "monalisa".to_owned(),
                name: None,
            })),
            head_branch: "feat/index-cache".to_owned(),
            base_branch: "main".to_owned(),
            mergeability: "conflicting".to_owned(),
            checks_state: Some("passing".to_owned()),
            review_decision: Some("review-required".to_owned()),
            viewer_review_requested: true,
            ..test_pr("proj-t3code", "acme/orders-core-rs", 118, "Expand index pool defaults")
        },
        PullRequestEntry {
            project_title: "billing-api".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "octocat".to_owned(),
                name: None,
            })),
            checks_state: Some("passing".to_owned()),
            review_decision: Some("approved".to_owned()),
            ..test_pr("proj-billing", "acme/billing-api", 204, "Share cached ledger cursor")
        },
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            state: "merged".to_owned(),
            ..test_pr("proj-t3code", "acme/orders-core-rs", 101, "Merged arena optimization")
        },
        PullRequestEntry {
            project_title: "billing-api".to_owned(),
            state: "closed".to_owned(),
            ..test_pr("proj-billing", "acme/billing-api", 201, "Closed experimental draft")
        },
    ]
    .into();
    state.switch_tab(WorkspaceTab::PullRequests);

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // The page opens on the first pull request that needs the viewer, grouped by what's next.
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("acme/orders-core-rs#104"));
    let y_of = |rt: &Runtime<AppState>, key: &str| rt.find(key).unwrap_or_else(|| panic!("{key}")).1;
    assert!(y_of(&rt, "pr-lane-hdr/fix-ship") < y_of(&rt, "pr-lane-hdr/review-queue"));
    assert!(y_of(&rt, "pr-lane-hdr/review-queue") < y_of(&rt, "pr-lane-hdr/ready"));
    assert!(rt.find("pr-row/acme/orders-core-rs-101").is_none(), "finished work starts folded");
    rt.click("pr-done-toggle");
    rt.frame(1.0 / 60.0);
    assert!(y_of(&rt, "pr-lane-hdr/ready") < y_of(&rt, "pr-row/acme/orders-core-rs-101"));
    assert!(rt.find("pr-row/acme/billing-api-201").is_some());

    rt.click("pr-proj-dropdown-btn");
    rt.frame(2.0 / 60.0);
    rt.click("pr-proj-filter/proj-billing");
    rt.frame(3.0 / 60.0);
    assert!(rt.find("pr-row/acme/billing-api-204").is_some());
    assert!(rt.find("pr-row/acme/orders-core-rs-104").is_none());
    rt.click("pr-proj-filter-all");
    rt.update(|s, _| s.pr_project_menu_open = false);
    rt.frame(4.0 / 60.0);

    rt.click("pr-page-open-thread/thr-pr-104");
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-pr-104"));
    assert!(rt.state.composer.focused);

    // Rule 1: PR #104 only has a general parent thread (`thr-pr-104`) and no dedicated
    // auto-suggest thread yet -> clicking `pr-page/agent` FORKS a new auto-suggest thread grouped
    // under `thr-pr-104` and persists it in `pr_thread_memory`.
    let thread_count_before_104 = rt.state.threads.len();
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(6.0 / 60.0);
    rt.click("pr-page/agent");
    rt.frame(7.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    let forked_104 = rt
        .state
        .selected_thread
        .clone()
        .expect("forked auto-suggest thread selected");
    assert_ne!(
        forked_104, "thr-pr-104",
        "first click on PR auto-suggest must fork a dedicated thread instead of polluting parent"
    );
    assert_eq!(rt.state.threads.len(), thread_count_before_104 + 1);
    let forked_shell = rt.state.thread_by_id(&forked_104).unwrap();
    assert_eq!(
        forked_shell
            .lineage
            .as_ref()
            .and_then(|l| l.relationship_to_parent.as_deref()),
        Some("fork")
    );
    let composer_lower = rt.state.composer.text.to_ascii_lowercase();
    assert!(
        composer_lower.contains("address all requested changes")
            && rt.state.composer.text.contains("PR #104"),
        "forked changes-requested PR thread must prefill review fixes, got: {}",
        rt.state.composer.text
    );
    assert!(rt.state.composer.focused);

    // Rule 2: Returning to PR #104 remembers `forked_104` and subsequent clicks REUSE it!
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(8.0 / 60.0);
    let pr_104 = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 104)
        .cloned()
        .unwrap();
    assert_eq!(
        rt.state.pr_action_thread_for_pr(&pr_104).map(|t| t.id.as_str()),
        Some(forked_104.as_str()),
        "PR #104 must remember its forked PR action thread for subsequent review rounds"
    );
    assert_eq!(
        rt.state
            .persisted
            .pr_thread_memory
            .get("acme/orders-core-rs#104")
            .map(String::as_str),
        Some(forked_104.as_str()),
        "PR auto-suggest thread memory must persist across restarts"
    );
    let count_before_reuse_104 = rt.state.threads.len();
    rt.click("pr-page/agent");
    rt.frame(8.2 / 60.0);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(forked_104.as_str()));
    assert_eq!(
        rt.state.threads.len(),
        count_before_reuse_104,
        "second click on PR auto-suggest must reuse the existing auto-suggest thread"
    );
    assert!(
        !rt.state.composer.text.to_ascii_lowercase().contains("check out branch"),
        "reusing existing auto-suggest thread must use concise follow-up prompt without checkout boilerplate"
    );
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(8.3 / 60.0);

    // Clicking `Resolve conflicts` on linked conflicting PR #105 forks a dedicated auto-suggest thread.
    rt.click("pr-row/acme/orders-core-rs-105");
    rt.frame(8.5 / 60.0);
    rt.click("pr-page/agent");
    rt.frame(9.0 / 60.0);
    let rebase_lower = rt.state.composer.text.to_ascii_lowercase();
    assert!(
        rebase_lower.contains("rebase")
            && rebase_lower.contains("merge conflicts")
            && rt.state.composer.text.contains("PR #105"),
        "conflicting PR must prefill conflict-resolution prompt, got: {}",
        rt.state.composer.text
    );
    assert!(rt.state.composer.focused);

    // Clicking an unlinked PR authored by another user (@monalisa, #118) launches a new
    // worktree thread with a prefilled PR REVIEW prompt (NOT rebase/fix even if conflicting)!
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(10.0 / 60.0);
    rt.click("pr-row/acme/orders-core-rs-118");
    rt.frame(10.5 / 60.0);
    assert!(rt.find("pr-page-approve").is_some());
    rt.click("pr-page/agent");
    rt.frame(11.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(
        rt.state.composer.text.starts_with("Review PR #118")
            && rt.state.composer.text.contains("@monalisa")
            && rt.state.composer.text.contains("post comments")
            && rt.state.composer.text.contains("submit your review on GitHub")
            && !rt.state.composer.text.contains("Do not post comments"),
        "unlinked PR by another author must prefill review prompt that posts comments and submits review, got: {}",
        rt.state.composer.text
    );
    assert!(rt.state.composer.focused);
}

#[test]
fn pull_request_page_answers_comments_on_the_code_and_moves_on_after_a_merge() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
    let pr = |number: u64, review: &str| PullRequestEntry {
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        checks_state: Some("passing".to_owned()),
        review_decision: Some(review.to_owned()),
        ..test_pr("proj-t3code", "acme/shop", number, &format!("Change {number}"))
    };
    state.pull_requests = vec![
        pr(1, "changes-requested"),
        pr(2, "approved"),
        pr(3, "approved"),
    ]
    .into();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = mount(state);

    let key = "acme/shop#1".to_owned();
    let thread = |id: &str, line: u32, is_outdated: bool| crate::protocol::PullRequestReviewThread {
        id: id.to_owned(),
        path: "src/cart.ts".to_owned(),
        line: Some(line),
        side: "right".to_owned(),
        is_outdated,
        comments: vec![crate::protocol::PullRequestComment {
            id: format!("comment-{id}"),
            body: "Can this be a constant?".to_owned(),
            ..Default::default()
        }],
        ..Default::default()
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PullRequestActivityLoaded {
            key: key.clone(),
            activity: PullRequestActivity {
                review_threads: vec![thread("on-line", 2, false), thread("stale", 1, true)],
                ..Default::default()
            },
        });
        s.apply_event(ClientEvent::PullRequestDiffLoaded {
            key: key.clone(),
            diff: PullRequestDiffResult {
                patch: "diff --git a/src/cart.ts b/src/cart.ts\n--- a/src/cart.ts\n+++ b/src/cart.ts\n@@ -1,1 +1,2 @@\n const a = 1;\n+const b = 2;\n".to_owned(),
                ..Default::default()
            },
        });
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.pr_page_tab,
        PrViewTab::Conversation,
        "Pull Requests page must default to the Conversation tab"
    );
    assert!(rt.find("pr-thread/on-line").is_some(), "Conversation tab shows active review threads");
    assert!(rt.find("pr-thread/stale").is_some(), "Conversation tab shows outdated review threads");

    rt.click("pr-page-tab/files");
    rt.frame(2.0 / 60.0);
    assert!(
        rt.state.active_pr_view.as_ref().unwrap().all_files_collapsed(),
        "PR files must start collapsed by default"
    );
    assert!(rt.find("pr-files-toolbar").is_some());
    assert!(rt.find("pr-thread/on-line").is_none(), "collapsed file hides diff lines until expanded");

    // Expanding the file reveals inline review comments under their diff lines.
    rt.click("pr-file-toggle/0");
    rt.frame(2.2 / 60.0);
    assert!(!rt.state.active_pr_view.as_ref().unwrap().diff_state.collapsed(0));
    assert!(rt.find("pr-thread/on-line").is_some(), "shown under its line in the diff");
    assert!(rt.find("pr-thread/stale").is_none(), "its line is gone from the diff");

    // Marking a file as Viewed checks it off and automatically collapses it; Expand all reopens it.
    rt.click("pr-file-viewed/0");
    rt.frame(2.4 / 60.0);
    assert!(rt.state.active_pr_view.as_ref().unwrap().is_file_viewed(0));
    assert!(rt.state.active_pr_view.as_ref().unwrap().diff_state.collapsed(0));
    rt.click("pr-files-toggle-all");
    rt.frame(2.6 / 60.0);
    assert!(!rt.state.active_pr_view.as_ref().unwrap().diff_state.collapsed(0));
    assert!(rt.find("pr-thread/on-line").is_some());

    rt.click("pr-thread-reply/on-line");
    rt.frame(3.0 / 60.0);
    rt.update(|s, _| s.pr_reply = TextEdit::new("Done"));
    rt.frame(4.0 / 60.0);
    rt.click("pr-reply-send");
    rt.frame(5.0 / 60.0);
    assert!(rt.find("pr-reply-input").is_none());
    let replies = |s: &AppState| {
        let view = s.active_pr_view.as_ref().expect("open pull request");
        view.activity.as_ref().expect("activity").review_threads[0].comments.len()
    };
    assert_eq!(replies(&rt.state), 2);

    rt.click("pr-thread-resolve/on-line");
    rt.frame(6.0 / 60.0);
    assert!(rt.find("pr-thread/on-line").is_none(), "resolved comments leave the diff");
    rt.click("pr-page-tab/conversation");
    rt.frame(7.0 / 60.0);
    assert!(rt.find("pr-thread/on-line").is_some());
    assert!(rt.find("pr-thread/stale").is_some());

    rt.on_key = Some(handle_key);
    rt.poll = Some(crate::poll);
    let threads = rt.state.threads.len();
    for frame in [7.2, 7.4] {
        rt.key(key_ev(Key::Enter, true, false, false));
        rt.frame(frame / 60.0);
    }
    assert_eq!(rt.state.threads.len(), threads + 1, "one agent, however often it's pressed");
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);

    rt.key(KeyEvent::from(Key::Text("j".into())));
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("acme/shop#2"));
    assert!(rt.wake_deadline().is_some(), "an idle app wakes itself to load it");
    rt.click("pr-page-merge");
    rt.frame(9.0 / 60.0);
    rt.click("pr-page-merge-cancel");
    rt.frame(10.0 / 60.0);
    rt.click("pr-page-merge");
    rt.frame(11.0 / 60.0);
    assert_eq!(rt.state.pull_requests[1].state, "open");
    rt.click("pr-page-merge");
    rt.frame(12.0 / 60.0);
    assert_eq!(rt.state.pull_requests[1].state, "merged");
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("acme/shop#3"));
}

#[test]
fn virtualized_minimap_tracks_exact_visible_range_scrubs_and_scroll_to_end_focuses_composer() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    let tid = state.selected_thread.clone().expect("active thread");

    // Build a 40-turn virtualized thread (`>= 8` turns -> uses `El::virtual_rows`) with
    // wildly varying heights (short turns and tall multi-paragraph turns).
    let mut items = Vec::with_capacity(80);
    for i in 0..40 {
        items.push(user_msg(&format!("v-u-{i}"), &format!("Virtual turn #{i} prompt")));
        let reply = if i % 3 == 0 {
            (0..22)
                .map(|ln| format!("Turn {i} detailed paragraph line {ln} explaining allocator & scroll anchoring."))
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            format!("Concise reply for virtual turn #{i}.")
        };
        items.push(assistant_msg(&format!("v-a-{i}"), &reply));
    }
    state.timelines.insert(tid.clone(), items);

    let mut rt = mount_sized(state, 1400.0, 860.0);
    rt.frame(0.02);

    // Initially at the bottom: turn 39 must be visible and turn 0 must NOT be visible.
    assert!(
        rt.state.minimap_visible_turns.contains("v-u-39"),
        "bottom turn 39 must be visible initially; got {:?}",
        rt.state.minimap_visible_turns
    );
    assert!(
        !rt.state.minimap_visible_turns.contains("v-u-0"),
        "top turn 0 must not be marked visible while at bottom; got {:?}",
        rt.state.minimap_visible_turns
    );

    // Click the very first minimap tick (turn 0, currently unmounted by virtual_rows!).
    rt.click("minimap-tick/0");
    rt.frame(0.04);
    rt.frame(0.06);
    assert_eq!(rt.state.minimap_active_turn_id.as_deref(), Some("v-u-0"));
    assert!(
        rt.state.minimap_visible_turns.contains("v-u-0"),
        "jumping to turn 0 must mount and report turn 0 visible; got {:?}",
        rt.state.minimap_visible_turns
    );
    assert!(
        !rt.state.minimap_visible_turns.contains("v-u-39"),
        "virtual_rows `on_visible_rows` must evict stale bottom turns after jumping to top; got {:?}",
        rt.state.minimap_visible_turns
    );
    assert!(
        rt.state.timeline_away_from_bottom,
        "Scroll to end pill must appear after jumping to top"
    );

    // Press-and-drag scrub down the continuous minimap rail to its midpoint!
    let (rx, ry_top) = rt.find("minimap-tick/0").expect("top tick");
    let (_, ry_mid) = rt.find("minimap-tick/20").expect("mid tick");
    rt.pointer_down(rx, ry_top);
    rt.frame(0.08);
    rt.pointer_move(rx, ry_mid);
    rt.frame(0.10);
    rt.frame(0.12);
    assert!(rt.state.minimap_scrubbing);
    assert!(
        rt.find("timeline-minimap-preview").is_some(),
        "scrubbing minimap must show live turn preview card"
    );
    let mid_hovered = rt.state.minimap_hovered_turn.expect("hovered turn during scrub");
    assert!(
        (18..=22).contains(&mid_hovered),
        "dragging to tick 20 must scrub near turn 20, got {mid_hovered}"
    );
    assert!(
        !rt.state.minimap_visible_turns.contains("v-u-0")
            && !rt.state.minimap_visible_turns.contains("v-u-39"),
        "mid-thread scrub must keep only mid-thread turns lit (no stale top/bottom ghosts); got {:?}",
        rt.state.minimap_visible_turns
    );
    rt.pointer_up(rx, ry_mid);
    rt.frame(0.14);
    assert!(!rt.state.minimap_scrubbing);

    // Clicking `Scroll to end` scrolls back to bottom AND focuses the chat composer input!
    rt.update(|s, _| s.composer.focused = false);
    rt.frame(0.16);
    assert!(rt.find("scroll-to-bottom-btn").is_some());
    rt.click("scroll-to-bottom-btn");
    rt.frame(0.18);
    assert!(
        rt.state.composer.focused,
        "clicking Scroll to end must focus the chat composer input box"
    );
    assert!(!rt.state.timeline_away_from_bottom);
}

#[test]
fn sidebar_surfaces_side_chats_nested_under_parent_and_in_working_and_side_chats_shelves() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    // Add 3 side chats across parent threads: 1 Working, 1 idle (read), and 1 unseen Done.
    state.threads.push(ThreadShell {
        lineage: Some(Box::new(test_lineage("thr-rune-port", "side_chat"))),
        status: "running".to_owned(),
        updated_at: "2026-12-18T04:01:00Z".to_owned(),
        ..test_thread("sc-run", "proj-t3code", "Running side investigation")
    });
    state.threads.push(ThreadShell {
        lineage: Some(Box::new(test_lineage("thr-ws-backpressure", "side_chat"))),
        updated_at: "2026-12-18T03:00:00Z".to_owned(),
        ..test_thread("sc-idle", "proj-t3code", "Idle side notes")
    });

    // Add a settled parent with an idle Side Chat to verify standalone Side Chat cards
    // render directly in the main threads feed (since there is no separate Side Chats shelf).
    state.threads.push(ThreadShell {
        settled_at: Some("2026-12-17T00:00:00Z".into()),
        updated_at: "2026-12-17T00:00:00Z".to_owned(),
        ..test_thread("thr-settled-sc-parent", "proj-t3code", "Old settled parent")
    });
    state.threads.push(ThreadShell {
        lineage: Some(Box::new(test_lineage("thr-settled-sc-parent", "side_chat"))),
        updated_at: "2026-12-18T03:30:00Z".to_owned(),
        ..test_thread("sc-standalone", "proj-t3code", "Standalone side chat from settled parent")
    });

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // Both running and recent idle Side Chats surface inline under their parent card by default.
    assert!(
        rt.find("sidebar-side-chat/sc-run").is_some(),
        "Working side chat must auto-render nested under its parent card"
    );
    assert!(
        rt.find("sidebar-side-chat/sc-idle").is_some(),
        "Recent idle side chat must surface inline under its parent card by default"
    );
    assert!(
        rt.find("sidebar-side-chat/sc-standalone").is_none(),
        "Settled parent's idle side chat must not clutter the active threads feed"
    );
    assert!(rt.find("thread-sc-toggle/thr-ws-backpressure").is_some());

    // Clicking parent card's Side Chat pill collapses the idle Side Chat (and expands it back).
    rt.click("thread-sc-toggle/thr-ws-backpressure");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("sidebar-side-chat/sc-idle").is_none());
    rt.click("thread-sc-toggle/thr-ws-backpressure");
    rt.frame(2.0 / 60.0);
    assert!(rt.find("sidebar-side-chat/sc-idle").is_some());

    // Side Chats must NOT appear under the sticky Working shelf (only main working threads do).
    assert!(
        rt.find("shelf-working").is_none(),
        "running side chat alone must not populate the Working shelf"
    );
    assert!(rt.find("shelf-side-chats").is_none());

    // Even when a main thread IS running in the Working shelf, its nested side chats stay
    // hidden inside Working so the shelf stays clean and compact!
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            t.pinned_at = None;
            t.status = "running".to_owned();
        }
        s.working_shelf_open = true;
    });
    rt.frame(3.0 / 60.0);
    assert!(rt.find("shelf-working").is_some());
    assert!(rt.find("working-side-chat/sc-run").is_none());
    assert!(
        rt.find("sidebar-side-chat/sc-run").is_none(),
        "cards inside Working shelf must not render nested side-chat sub-rows"
    );

    // Return `thr-rune-port` to idle and finish `sc-run` in the background (`running` -> `idle`):
    // it becomes unseen `Done` and stays surfaced under its active parent card until opened!
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            t.status = "idle".to_owned();
        }
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: "sc-run".to_owned(),
            patch: serde_json::json!({ "status": "idle" }),
        });
    });
    rt.frame(4.0 / 60.0);
    assert!(rt.state.thread_completed_unseen.contains("sc-run"));
    assert!(
        rt.find("sidebar-side-chat/sc-run").is_some(),
        "unseen Done side chat must stay visible under its parent card"
    );

    // Clicking a Side Chat from the sidebar switches to its parent thread, opens it in the
    // right panel, and clears its unseen Done indicator!
    rt.click("sidebar-side-chat/sc-run");
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));
    assert_eq!(rt.state.active_right_panel_side_chat_id(), Some("sc-run"));
    assert!(!rt.state.thread_completed_unseen.contains("sc-run"));
}

#[test]
fn coalesces_consecutive_streaming_text_deltas_without_merging_across_done_or_items() {
    let events = vec![
        ClientEvent::ThreadTextDelta {
            thread_id: "t1".to_owned(),
            target: "assistant".to_owned(),
            id: "m1".to_owned(),
            mirror_item_id: None,
            chunk: "Hello ".to_owned(),
            done: false,
        },
        ClientEvent::ThreadTextDelta {
            thread_id: "t1".to_owned(),
            target: "assistant".to_owned(),
            id: "m1".to_owned(),
            mirror_item_id: None,
            chunk: "world!".to_owned(),
            done: true,
        },
        ClientEvent::ThreadTextDelta {
            thread_id: "t1".to_owned(),
            target: "assistant".to_owned(),
            id: "m1".to_owned(),
            mirror_item_id: None,
            chunk: "after-done".to_owned(),
            done: false,
        },
        ClientEvent::ThreadTextDelta {
            thread_id: "t1".to_owned(),
            target: "assistant".to_owned(),
            id: "m2".to_owned(),
            mirror_item_id: None,
            chunk: "other-msg".to_owned(),
            done: false,
        },
    ];
    let merged = coalesce_client_events(events);
    assert_eq!(merged.len(), 3);
    match &merged[0] {
        ClientEvent::ThreadTextDelta { chunk, done, .. } => {
            assert_eq!(chunk, "Hello world!");
            assert!(*done);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn latest_ux_and_github_pr_batch_regressions() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();

    // Add an extra non-archived project with 0 PRs so we verify ALL projects appear in the PR filter bar.
    state.projects.push(crate::protocol::ProjectShell {
        id: "proj-zero-prs".to_owned(),
        title: "orders-sdk".to_owned(),
        workspace_root: "/tmp/orders-sdk".to_owned(),
        repository_identity: None,
        default_model_selection: None,
        pinned_at: None,
        archived_at: None,
        created_at: "2026-12-18T00:00:00Z".to_owned(),
        updated_at: "2026-12-18T00:00:00Z".to_owned(),
        scripts: Box::default(),
    });
    // Add 46 active threads + 1 deep settled thread so settled threads beyond rank 40 remain searchable in Cmd+K.
    for i in 0..46 {
        state.threads.push(ThreadShell {
            updated_at: format!("2026-12-18T12:{:02}:00Z", i % 60),
            ..test_thread(&format!("thr-bulk-{i:02}"), "proj-t3code", &format!("Active filler thread {i:02}"))
        });
    }
    state.threads.push(ThreadShell {
        settled_at: Some("2026-12-10T01:00:00Z".into()),
        updated_at: "2026-12-10T01:00:00Z".to_owned(),
        ..test_thread("thr-settled-deep", "proj-zero-prs", "Settled Andromeda Migration")
    });

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // 1. Cmd+K dismisses on ONE Escape even while the search input is focused with text.
    rt.update(|s, _| s.open_modal(ActiveModal::CommandPalette));
    rt.frame(1.0 / 60.0);
    rt.click("palette-search-input");
    rt.update(|s, _| {
        s.palette_query = TextEdit::new("andromeda");
        s.palette_query.focused = true;
    });
    rt.frame(2.0 / 60.0);
    // Settled thread past rank 40 is found immediately.
    let found_settled = rt
        .state
        .palette_items()
        .iter()
        .any(|it| it.title.contains("Settled Andromeda Migration"));
    assert!(found_settled, "Cmd+K must search settled threads regardless of rank");

    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.active_modal,
        ActiveModal::None,
        "Cmd+K must dismiss on a single Escape press"
    );

    // 2. Cmd+K indexes GitHub PRs and Issues and opens them cleanly.
    rt.update(|s, _| {
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_query = TextEdit::new("3795");
    });
    rt.frame(4.0 / 60.0);
    let pr_item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| matches!(it.action, PaletteAction::InspectPullRequest(_)));
    assert!(pr_item.is_some(), "Cmd+K must index GitHub PRs");
    rt.update(|s, _| s.run_palette_action(pr_item.unwrap().action));
    rt.frame(6.0 / 60.0);
    assert!(rt.state.is_right_panel_open());
    assert!(rt.find("pr-detail-drawer").is_some());
    assert!(rt.find("pr-view-approve").is_some());
    assert!(rt.find("pr-view-merge-method").is_some());
    assert!(rt.find("pr-view-merge").is_some());

    // Cycle merge method Squash -> Merge -> Rebase and invoke Approve in demo mode.
    assert_eq!(
        rt.state.active_pr_view.as_ref().map(|v| v.merge_method.as_str()),
        Some("squash")
    );
    rt.click("pr-view-merge-method");
    assert_eq!(
        rt.state.active_pr_view.as_ref().map(|v| v.merge_method.as_str()),
        Some("merge")
    );
    rt.click("pr-view-merge-method");
    assert_eq!(
        rt.state.active_pr_view.as_ref().map(|v| v.merge_method.as_str()),
        Some("rebase")
    );
    rt.click("pr-view-approve");
    assert!(
        rt.state
            .notice_banner
            .as_deref()
            .is_some_and(|m| m.contains("Approved"))
    );

    // Also verify Issues are indexed in Cmd+K.
    rt.update(|s, _| {
        s.issues.push(crate::protocol::IssueEntry {
            project_id: "proj-t3code".to_owned(),
            project_title: "t3code".to_owned(),
            tracker: "github".to_owned(),
            host: String::new(),
            scope: "t3tools/t3code".to_owned(),
            key: "9912".to_owned(),
            display_key: "#9912".to_owned(),
            title: "Investigate quantum router stall".to_owned(),
            url: "https://github.com/t3tools/t3code/issues/9912".to_owned(),
            author: None,
            state: crate::protocol::IssueState {
                category: "open".to_owned(),
                name: "open".to_owned(),
            },
            labels: Vec::new(),
            updated_at: "2026-12-18T01:00:00Z".to_owned(),
            comment_count: 2,
        });
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_query = TextEdit::new("quantum router");
    });
    let issue_item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| matches!(it.action, PaletteAction::OpenIssue(_)));
    assert!(issue_item.is_some(), "Cmd+K must index GitHub Issues");
    rt.update(|s, _| s.run_palette_action(issue_item.unwrap().action));
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert_eq!(rt.state.pr_issues_subtab, 1);

    // 3. All non-archived projects (including 0-PR `orders-sdk`) show in the PR project filter dropdown.
    rt.update(|s, _| s.pr_issues_subtab = 0);
    rt.frame(7.0 / 60.0);
    rt.click("pr-proj-dropdown-btn");
    rt.frame(7.5 / 60.0);
    assert!(
        rt.find("pr-proj-filter/proj-zero-prs").is_some(),
        "zero-PR workspace projects must appear in the PR project filter dropdown"
    );
    rt.update(|s, _| s.pr_project_menu_open = false);

    // 4. Sticky model options survive re-clicking the same model and persist to newly created threads.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        s.select_thread("thr-ws-backpressure".to_owned());
        s.set_active_model(ModelSelection::new("codex", "gpt-5.4"));
        s.set_active_model_option_str("reasoningEffort", "xhigh".to_owned());
        // Re-clicking the same model with options: None must NOT wipe `xhigh`.
        s.set_active_model(ModelSelection::new("codex", "gpt-5.4"));
    });
    assert_eq!(
        rt.state
            .active_thread()
            .unwrap()
            .model_selection
            .option_str("reasoningEffort"),
        Some("xhigh")
    );
    let proj = rt
        .state
        .projects
        .iter()
        .find(|p| p.id == "proj-t3code")
        .unwrap()
        .clone();
    let preferred = rt.state.preferred_new_thread_model(&proj);
    assert_eq!(preferred.model, "gpt-5.4");
    assert_eq!(preferred.option_str("reasoningEffort"), Some("xhigh"));

    // 5. Per-thread composer drafts don't leak across threads, PR review links target PR,
    //    and ghost inspector pane never renders when right panel is closed.
    let target_pr = crate::protocol::ResolvedThreadPr {
        project_id: "proj-t3code".to_owned(),
        host: Some("github.com".to_owned()),
        number: 118,
        title: Some("perf(cache): expand search pool".to_owned()),
        url: "https://github.com/acme/orders-core-rs/pull/118".to_owned(),
        repository: "acme/orders-core-rs".to_owned(),
        state: Some("open".to_owned()),
        is_draft: false,
        head_branch: Some("feat/search-cache-pool".to_owned()),
        base_branch: Some("main".to_owned()),
        checks_state: Some("passing".to_owned()),
        review_decision: Some("review_required".to_owned()),
        mergeability: None,
        rebase_required: None,
        additions: Some(120),
        deletions: Some(14),
    };
    rt.update(|s, tx| {
        s.start_thread_for_pr_with_prefill(
            "proj-t3code".to_owned(),
            "PR #118: perf(cache)".to_owned(),
            "Review PR #118: post comments for any actionable feedback and submit your review on GitHub."
                .to_owned(),
            Some(target_pr),
            tx,
        );
    });
    let pr_tid = rt.state.selected_thread.clone().unwrap();
    assert!(rt.state.composer.text.contains("Review PR #118"));
    assert!(
        rt.state
            .active_thread()
            .unwrap()
            .active_pull_requests()
            .iter()
            .any(|p| p.number == 118),
        "new PR thread must link to the target PR #118"
    );
    assert!(
        !rt.state.is_right_panel_open() && !rt.state.inspector.is_open(),
        "launching a new thread must keep inspector synced closed"
    );

    // Switching away clears the PR prefill; switching back restores it.
    rt.update(|s, _| s.select_thread("thr-ws-backpressure".to_owned()));
    assert!(
        !rt.state.composer.text.contains("Review PR #118"),
        "prefilled composer text must not leak to another thread"
    );
    rt.update(|s, _| s.select_thread(pr_tid.clone()));
    assert!(rt.state.composer.text.contains("Review PR #118"));

    // Even if `inspector` drifted open while right panel is closed, `view()` never mounts a blank inspector pane.
    rt.update(|s, _| s.inspector.set_open(true));
    rt.frame(8.0 / 60.0);
    assert!(
        rt.find("inspector-pane").is_none(),
        "closed right panel must never render a ghost blank inspector pane"
    );

    // 6. Error humanization, notice expiry, and compact shell normalization.
    let clean = rt.state.humanize_server_error(
        "Thread thread:project:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000002 has an active turn. Wait for it to finish, then retry the provider selection change.",
    );
    assert_eq!(
        clean,
        "Wait for the current turn to finish before switching providers."
    );
    let generic = rt.state.humanize_server_error(
        "Thread thread:project:00000000-0000-4000-8000-000000000001:00000000-0000-4000-8000-000000000002 could not be archived.",
    );
    assert_eq!(generic, "This thread could not be archived.");

    rt.update(|s, _| {
        s.set_error_banner("persistent error");
        s.set_notice_banner("transient notice");
        s.notice_banner_expires_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    });
    assert!(rt.state.poll_banners());
    assert!(rt.state.notice_banner.is_none());
    assert_eq!(rt.state.error_banner.as_deref(), Some("persistent error"));

    let mut compact_shell: crate::protocol::ShellSnapshot = serde_json::from_value(
        serde_json::json!({
            "snapshotSequence": 42,
            "threads": [{
                "id": "thr-c1",
                "projectId": "p1",
                "title": "Compact",
                "createdAt": "2026-12-18T00:00:00Z",
                "itemCount": 7,
                "lineage": { "parentThreadId": "thr-root", "sideChat": true }
            }]
        }),
    )
    .expect("decode compact shell");
    compact_shell.normalize_compact();
    assert_eq!(compact_shell.threads[0].updated_at, "2026-12-18T00:00:00Z");
    assert_eq!(compact_shell.threads[0].visible_item_count, Some(7));
    assert_eq!(
        compact_shell.threads[0]
            .lineage
            .as_ref()
            .and_then(|l| l.root_thread_id.as_deref()),
        Some("thr-c1")
    );
}

#[test]
fn batch_regressions_side_chat_layout_sticky_shelves_pr_stability_shortcuts_and_clipboard() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    // Default Thread Details ON.
    assert!(state.thread_workspace_card_open);

    // 1. Grouped PRs in Thread Details (Open expanded, Merged collapsed by default when > 6 total).
    let parent_tid = state.selected_thread.clone().expect("selected thread");
    if let Some(thr) = state.threads.iter_mut().find(|t| t.id == parent_tid) {
        thr.pull_requests.clear();
        for n in [120u64, 119] {
            thr.pull_requests.push(crate::protocol::ThreadPullRequestLink {
                snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                    state: Some("open".to_owned()),
                    title: Some(format!("Open PR #{n}")),
                    ..Default::default()
                })),
                ..test_pr_link("acme/orders-core-rs", n)
            });
        }
        for n in 101..107u64 {
            thr.pull_requests.push(crate::protocol::ThreadPullRequestLink {
                snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                    state: Some("merged".to_owned()),
                    title: Some(format!("Merged PR #{n}")),
                    ..Default::default()
                })),
                ..test_pr_link("acme/orders-core-rs", n)
            });
        }
    }

    // Add many Working + Settled threads to prove sticky shelf headers remain visible in viewport.
    for i in 0..8 {
        state.threads.push(ThreadShell {
            status: "running".to_owned(),
            updated_at: format!("2026-12-18T04:1{i}:00Z"),
            ..test_thread(&format!("thr-work-sticky-{i}"), "proj-t3code", &format!("Running job #{i}"))
        });
        state.threads.push(ThreadShell {
            settled_at: Some(format!("2026-12-17T04:1{i}:00Z").into()),
            updated_at: format!("2026-12-17T04:1{i}:00Z"),
            ..test_thread(&format!("thr-settled-sticky-{i}"), "proj-t3code", &format!("Settled job #{i}"))
        });
    }

    let mut rt = mount(state);

    // Open PRs visible immediately; Merged group collapsed until clicked.
    assert!(rt.find("card-pr/acme/orders-core-rs/120").is_some());
    assert!(rt.find("card-pr-group/merged").is_some());
    assert!(rt.find("card-pr/acme/orders-core-rs/106").is_none());
    rt.click("card-pr-group/merged");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("card-pr/acme/orders-core-rs/106").is_some());

    // 2. Sticky Working & Settled shelves remain visible within viewport when both are expanded.
    rt.click("shelf-working");
    rt.click("shelf-settled");
    rt.frame(2.0 / 60.0);
    let (_, work_y) = rt.find("shelf-working").expect("Working header visible");
    let (_, settled_y) = rt.find("shelf-settled").expect("Settled header visible");
    assert!(work_y < 820.0 && settled_y < 820.0 && settled_y > work_y);

    // 3. Side Chat user bubble has zero left clipping at narrow right panel + unified composer.
    rt.update(|s, tx| {
        let side_id = "sc-narrow-clip".to_owned();
        s.threads.push(ThreadShell {
            lineage: Some(Box::new(test_lineage(&parent_tid, "side_chat"))),
            model_selection: Box::new(ModelSelection::new("codex", "gpt-5.4")),
            updated_at: "2026-12-18T04:20:00Z".to_owned(),
            ..test_thread(&side_id, "proj-t3code", "Batch N-way routing")
        });
        s.timelines.insert(
            side_id.clone(),
            vec![user_msg("sc-u-long", "Address all requested changes on PR #104 (https://github.com/acme/orders-core-rs/pull/104), verify build and tests pass, and push updates.")],
        );
        s.open_right_panel_side_chat(&parent_tid, side_id, "Batch N-way routing".to_owned(), false);
        s.apply_pending_layout_effects(tx);
    });
    rt.frame(3.0 / 60.0);
    let (feed_x, _) = rt
        .find("rp-side-chat/sc-narrow-clip")
        .expect("side chat container");
    let (msg_x, _) = rt.find("item/sc-u-long").expect("side chat user message");
    assert!(
        msg_x >= feed_x - 20.0,
        "side chat user bubble must stay inside feed (feed_x={feed_x}, msg_x={msg_x})"
    );
    assert!(rt.find("side-chat-input/sc-narrow-clip").is_some());
    assert!(rt.find("side-chat-model-trigger/sc-narrow-clip").is_some());
    assert!(rt.find("side-chat-send/sc-narrow-clip").is_some());
    // Main & Side Chat composer cards share identical vertical alignment and height.
    let (_, main_comp_y) = rt.find("composer-card").expect("main composer card");
    let (_, side_comp_y) = rt
        .find("side-chat-composer-card/sc-narrow-clip")
        .expect("side chat composer card");
    assert!(
        (main_comp_y - side_comp_y).abs() <= 2.0,
        "main ({main_comp_y}) and side chat ({side_comp_y}) composer cards must align"
    );
    // Clicking the unified Side Chat model trigger opens the shared model picker popover.
    rt.click("side-chat-model-trigger/sc-narrow-clip");
    rt.frame(3.5 / 60.0);
    assert_eq!(
        rt.state.side_chat_model_picker_thread.as_deref(),
        Some("sc-narrow-clip")
    );
    rt.state.side_chat_model_picker_thread = None;

    // 4. Multi-select PR project filter + multi-batch PR stability & repo-qualified keys.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::PullRequests);
        s.pr_filter_state = "all".to_owned();
        s.projects.push(ProjectShell {
            id: "proj-extra-swap".to_owned(),
            title: "billing-api".to_owned(),
            workspace_root: "/tmp/billing-api".to_owned(),
            repository_identity: None,
            default_model_selection: None,
            pinned_at: None,
            archived_at: None,
            created_at: "2026-12-18T00:00:00Z".to_owned(),
            updated_at: "2026-12-18T00:00:00Z".to_owned(),
            scripts: Box::default(),
        });
        s.pr_refresh_epoch = 10;
        s.pr_refresh_expected_batches = 2;
        s.pr_refresh_received_batches = 0;
        s.pr_refresh_seen_keys.clear();
        let make_pr = |repo: &str, project_id: &str, num: u64, state_s: &str| {
            PullRequestEntry {
                state: state_s.to_owned(),
                updated_at: "2026-12-18T04:00:00Z".to_owned(),
                ..test_pr(project_id, repo, num, &format!("{repo} PR #{num}"))
            }
        };
        // Batch 1 lands with PR #19 in repo A; existing PRs must NOT vanish before batch 2!
        s.apply_event(ClientEvent::PullRequestsLoaded {
            result: crate::protocol::PullRequestListResult {
                entries: vec![make_pr("t3tools/t3code", "proj-t3code", 19, "open")],
                ..Default::default()
            },
            merge: false,
            refresh_epoch: 10,
            next_page: None,
        });
        assert!(
            s.pull_requests.len() > 1,
            "first batch of refresh epoch must not wipe existing PRs before final batch"
        );
        // Batch 2 lands with PR #19 in repo B and PR #42 in repo C -> prunes old entries deterministically.
        s.apply_event(ClientEvent::PullRequestsLoaded {
            result: crate::protocol::PullRequestListResult {
                entries: vec![
                    make_pr("t3tools/t3-connect", "proj-connect", 19, "open"),
                    make_pr("acme/billing-api", "proj-extra-swap", 42, "open"),
                ],
                ..Default::default()
            },
            merge: true,
            refresh_epoch: 10,
            next_page: None,
        });
        assert_eq!(s.pull_requests.len(), 3);
    });
    rt.frame(4.0 / 60.0);
    // Both #19 PRs across different repos render with unique repo-qualified keys!
    assert!(rt.find("pr-row/t3tools/t3code-19").is_some());
    assert!(rt.find("pr-row/t3tools/t3-connect-19").is_some());
    assert!(rt.find("pr-row/acme/billing-api-42").is_some());

    // Multi-select TWO projects via the compact Project dropdown: proj-t3code + proj-connect -> shows both #19s, hides billing-api #42!
    rt.click("pr-proj-dropdown-btn");
    rt.frame(4.5 / 60.0);
    rt.click("pr-proj-filter/proj-t3code");
    rt.click("pr-proj-filter/proj-connect");
    rt.frame(5.0 / 60.0);
    assert!(rt.find("pr-row/t3tools/t3code-19").is_some());
    assert!(rt.find("pr-row/t3tools/t3-connect-19").is_some());
    assert!(rt.find("pr-row/acme/billing-api-42").is_none());
    rt.click("pr-proj-filter-all");
    rt.frame(6.0 / 60.0);
    assert!(rt.find("pr-row/acme/billing-api-42").is_some());

    rt.update(|s, _| s.pr_search_query = TextEdit::new("billing-api"));
    rt.frame(6.2 / 60.0);
    assert!(rt.find("pr-row/acme/billing-api-42").is_some());
    assert!(rt.find("pr-row/t3tools/t3code-19").is_none());
    rt.update(|s, _| s.pr_search_query = TextEdit::new(""));
    rt.frame(6.4 / 60.0);
    rt.click("pr-row/acme/billing-api-42");
    rt.frame(6.6 / 60.0);
    rt.click("pr-page-merge");
    rt.frame(6.7 / 60.0);
    assert_eq!(
        rt.state.pr_confirm_merge.as_ref().map(|c| c.key.as_str()),
        Some("acme/billing-api#42")
    );
    rt.click("pr-page-merge");
    assert!(
        rt.state
            .pull_requests
            .iter()
            .find(|p| p.number == 42)
            .is_some_and(|p| p.state == "merged")
    );

    // 5. Clipboard attachment suggestion bar renders and dismisses cleanly.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
    });
    rt.frame(7.0 / 60.0);
    // 5. Focused composer handles Cmd+V image paste cleanly without needing an Enter/Tab banner.
    assert!(rt.find("composer-clipboard-hint").is_none());
    assert!(rt.find("tab-prs").is_none(), "redundant footer PR button must be removed");

    // 6. New Electron keyboard shortcuts (⌘[, ⌘], ⌘U, ⌘⇧A, ⌘⇧S, ⌘⇧P, ⌘⌥B).
    let mut tx = rune::Tx::default();
    rt.state.select_thread("thr-rune-port".to_owned());
    rt.state.select_thread("thr-ws-backpressure".to_owned());
    let cmd_key = |ch: char, shift: bool, alt: bool| key_ev(Key::Command(ch), true, shift, alt);
    assert!(handle_key(&mut rt.state, &cmd_key('[', false, false), &mut tx));
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));
    assert!(handle_key(&mut rt.state, &cmd_key(']', false, false), &mut tx));
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-ws-backpressure"));

    assert!(handle_key(&mut rt.state, &cmd_key('u', false, false), &mut tx));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    assert!(handle_key(&mut rt.state, &cmd_key('u', false, false), &mut tx));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);

    let before_mode = rt.state.active_thread().unwrap().interaction_mode.clone();
    assert!(handle_key(&mut rt.state, &cmd_key('a', true, false), &mut tx));
    assert_ne!(rt.state.active_thread().unwrap().interaction_mode, before_mode);

    let before_pinned = rt.state.active_thread().unwrap().is_pinned();
    assert!(handle_key(&mut rt.state, &cmd_key('p', true, false), &mut tx));
    assert_eq!(rt.state.active_thread().unwrap().is_pinned(), !before_pinned);

    let before_rp = rt.state.is_right_panel_open();
    assert!(handle_key(&mut rt.state, &cmd_key('b', false, true), &mut tx));
    assert_eq!(rt.state.is_right_panel_open(), !before_rp);

    // 7. Duplicate PR #3770 across two projects targeting the same repo produces ZERO duplicate
    // Command Palette sibling keys and deduplicates cleanly in the PR view.
    rt.update(|s, _| {
        for pid in ["proj-t3code", "proj-connect"] {
            s.pull_requests.push(PullRequestEntry {
                updated_at: "2026-12-19T05:00:00Z".to_owned(),
                ..test_pr(pid, "acme/orders-core-rs", 3770, "Deduplicated repo PR #3770")
            });
        }
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_query = TextEdit::new("3770");
    });
    let palette_ids: Vec<String> = rt
        .state
        .palette_items()
        .into_iter()
        .filter(|it| it.id == "jump-pr-acme/orders-core-rs-3770")
        .map(|it| it.id)
        .collect();
    assert_eq!(
        palette_ids.len(),
        1,
        "Command Palette must never emit duplicate PR keys across shared-repo projects"
    );
    rt.frame(9.0 / 60.0);
    rt.update(|s, _| s.active_modal = ActiveModal::None);

    // 8. Rich Markdown chat input box (bold, inline code, bullet list, code block) renders & submits clean GFM.
    rt.update(|s, _| {
        write(s, "## Check\n- Fix **bug** in `router.rs`");
        s.composer.focused = true;
    });
    assert_eq!(
        crate::composer_md::to_markdown(&rt.state.composer),
        "## Check\n- Fix **bug** in `router.rs`"
    );
    rt.frame(10.0 / 60.0);

    // 9. Active working turn renders compact activity block + trailing GPU-shimmering
    // thinking-live-row hint on the last line without any redundant static Thinking row.
    rt.update(|s, _| {
        s.select_thread("thr-rune-port".to_owned());
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            t.status = "running".to_owned();
        }
        s.timelines.insert(
            "thr-rune-port".to_owned(),
            vec![
                user_msg("u-think", "in T3, `/side` is sharing the same worktree?"),
                TimelineItem::Reasoning {
                    id: "r-think-early".to_owned(),
                    text: "Checking worktree setup".to_owned(),
                    streaming: false,
                    started_at: None,
                    updated_at: None,
                },
                TimelineItem::TodoList {
                    id: "todo-think".to_owned(),
                    explanation: Some("Check plan".to_owned()),
                    steps: vec![crate::protocol::TodoStep {
                        step: "Verify worktree isolation".to_owned(),
                        status: "in_progress".to_owned(),
                    }],
                    started_at: None,
                    updated_at: None,
                },
                TimelineItem::ToolCall {
                    id: "tc-think".to_owned(),
                    kind: crate::protocol::ToolActivityKind::Search,
                    title: "Searched 6 times".to_owned(),
                    detail: None,
                    viewed_image_path: None,
                    running: false,
                    started_at: None,
                    updated_at: None,
                },
            ],
        );
    });
    rt.frame(11.0 / 60.0);
    assert!(
        rt.find("thinking-live-row").is_some(),
        "active busy turn must render trailing GPU-shimmering Thinking hint row on the last line"
    );
    assert!(
        rt.find("work-group/wg-r-think-early").is_none(),
        "redundant static Thinking summary row must be collapsed while active thinking footer is shown"
    );
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            t.status = "idle".to_owned();
        }
    });
    rt.frame(12.0 / 60.0);
    assert!(
        rt.find("thinking-live-row").is_none(),
        "thinking-live-row (and its animated GPU shader) must unmount when idle for 0% idle GPU"
    );

    // 10. PR Detail Drawer shows linked Side Chat + linked Main Thread pills + Quick-Suggest
    // button that opens a PR-linked Side Chat prefilled with review fixes!
    rt.update(|s, _| {
        let pr_3813 = PullRequestEntry {
            review_decision: Some("changes-requested".to_owned()),
            head_branch: "feat/catalog-stream-discovery".to_owned(),
            base_branch: "main".to_owned(),
            ..test_pr("proj-t3code", "acme/orders-core-rs", 3813, "feat(catalog): stream-based discovery")
        };
        s.pull_requests.push(pr_3813.clone());
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            thr.pull_requests.push(test_pr_link("acme/orders-core-rs", 3813));
        }
        s.open_pull_request_entry(&pr_3813);
    });
    rt.frame(12.0 / 60.0);
    assert!(rt.find("pr-view-linked-bar").is_some());
    assert!(rt.find("pr-detail-thread/thr-rune-port").is_some());
    assert!(rt.find("pr-detail-quick-side-chat").is_some());

    // Rule 1: Clicking Quick-Suggest when PR #3813 only has a parent thread (`thr-rune-port`)
    // forks a dedicated auto-suggest thread grouped under `thr-rune-port`!
    let thread_count_before_3813 = rt.state.threads.len();
    rt.click("pr-detail-quick-side-chat");
    rt.frame(13.0 / 60.0);
    let forked_3813 = rt
        .state
        .selected_thread
        .clone()
        .expect("quick suggest forks dedicated auto-suggest thread");
    assert_ne!(forked_3813, "thr-rune-port");
    assert_eq!(rt.state.threads.len(), thread_count_before_3813 + 1);
    assert!(rt.state.composer.text.contains("PR #3813"));
    assert!(
        rt.state
            .thread_by_id(&forked_3813)
            .unwrap()
            .active_pull_requests()
            .iter()
            .any(|p| p.number == 3813),
        "Forked auto-suggest thread must remain linked to PR #3813"
    );

    // Rule 2: Re-opening PR #3813 remembers `forked_3813` and clicking auto-suggest again REUSES it!
    rt.update(|s, _| {
        let pr_3813 = s
            .pull_requests
            .iter()
            .find(|p| p.number == 3813)
            .cloned()
            .unwrap();
        s.open_pull_request_entry(&pr_3813);
    });
    rt.frame(14.0 / 60.0);
    let pr_3813_ref = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 3813)
        .cloned()
        .unwrap();
    assert_eq!(
        rt.state
            .pr_action_thread_for_pr(&pr_3813_ref)
            .map(|t| t.id.as_str()),
        Some(forked_3813.as_str()),
        "PR detail must remember its forked PR action thread for subsequent reviews"
    );
    let count_before_reuse_3813 = rt.state.threads.len();
    rt.click("pr-detail-quick-side-chat");
    rt.frame(14.5 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(forked_3813.as_str()),
        "second click must reuse the existing auto-suggest thread"
    );
    assert_eq!(rt.state.threads.len(), count_before_reuse_3813);

    // Rule 3: When nothing needs to be acted on (PR becomes approved/ready), the auto-suggest
    // button stays visible as a direct link back to `forked_3813` with an untouched composer!
    rt.update(|s, _| {
        s.select_thread("thr-rune-port".to_owned());
        s.composer_drafts.remove(&forked_3813);
        if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 3813) {
            p.review_decision = Some("approved".to_owned());
            p.mergeability = "mergeable".to_owned();
        }
        let pr_3813 = s
            .pull_requests
            .iter()
            .find(|p| p.number == 3813)
            .cloned()
            .unwrap();
        s.open_pull_request_entry(&pr_3813);
    });
    rt.frame(15.0 / 60.0);
    assert!(
        rt.find("pr-detail-quick-side-chat").is_some(),
        "Rule 3: auto-suggest button must still link to the PR auto-suggest thread when nothing needs action"
    );
    rt.click("pr-detail-quick-side-chat");
    rt.frame(15.5 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(forked_3813.as_str()),
        "clicking PR thread link when nothing needs action must open the auto-suggest thread"
    );
    assert!(
        rt.state.composer.text.is_empty(),
        "linking back to the auto-suggest thread when nothing needs action must leave composer untouched"
    );
}

#[test]
fn instant_draft_thread_pr_scroll_restore_composer_refocus_and_electron_settings() {
    let mut state = AppState::new_with_fixtures();
    // Simulate live connection without spawning a worker so we test the live codepaths cleanly.
    state.connection = ConnectionState::Connected {
        base_url: "https://relay.t3.codes".to_owned(),
        ws_live: true,
    };
    let mut rt = mount_sized(state, 1400.0, 900.0);

    // 1. Instant 0ms local draft thread on New Thread + optimistic `starting` (`Working` / `Thinking`) on Send!
    rt.update(|s, _| s.launch_new_thread_for_project(Some("proj-t3code".to_owned())));
    rt.frame(1.0 / 60.0);
    let draft_id = rt.state.selected_thread.clone().expect("draft selected immediately");
    assert!(
        rt.state.draft_threads.contains(&draft_id),
        "empty New Thread must open immediately as a local draft with zero network wait"
    );
    assert!(rt.state.composer.focused, "composer must focus immediately on new draft");

    rt.update(|s, _| {
        write(s, "Optimize hot path");
        s.submit_composer();
    });
    rt.frame(2.0 / 60.0);
    assert!(
        !rt.state.draft_threads.contains(&draft_id),
        "first send promotes local draft via single launchThread RPC"
    );
    assert_eq!(
        rt.state.thread_by_id(&draft_id).map(|t| t.status.as_str()),
        Some("starting"),
        "first send must mark thread starting immediately on frame 0 for instant Working/Thinking feedback"
    );
    assert!(
        rt.find("thinking-live-row").is_some(),
        "optimistic starting state must immediately render the live Thinking indicator"
    );

    // Stale empty snapshot arriving mid-flight must NOT wipe the optimistic local UserMessage!
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadTimelineLoaded {
            thread_id: draft_id.clone(),
            items: Vec::new(),
            run_ids: HashMap::new(),
            history_cursor: None,
            has_more_history: false,
        });
    });
    assert_eq!(
        rt.state.timelines.get(&draft_id).map(|v| v.len()),
        Some(1),
        "optimistic local user message must survive a concurrent empty snapshot"
    );

    // 2. PR view remembers scroll offset across PRs -> Threads -> PRs AND coming back to Threads
    // automatically focuses `"composer-input"`!
    rt.update(|s, _| {
        s.prs_scroll_positions.borrow_mut().insert(0, 340.0);
        s.switch_tab(WorkspaceTab::PullRequests);
    });
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert_eq!(
        rt.state.pending_restore_prs_scroll,
        Some((0, 340.0)),
        "switching back to PRs must queue exact saved scroll restoration"
    );

    // Simulate coming back from PRs -> Threads via sidebar nav button: composer must regain focus!
    rt.update(|s, _| s.composer.focused = false);
    rt.click("rail-threads");
    rt.frame(4.0 / 60.0);
    rt.update(|s, tx| {
        s.apply_pending_layout_effects(tx);
    });
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(
        rt.state.composer.focused,
        "returning from PRs to Threads with an open thread must auto-focus the chat composer"
    );

    // 3. Electron-style 2-column Settings modal with sidebar nav + live search + section switching!
    rt.update(|s, _| s.open_modal(ActiveModal::Settings));
    rt.frame(6.0 / 60.0);
    assert!(rt.find("settings-sidebar-nav").is_some());
    assert!(rt.find("settings-header").is_some());
    assert!(rt.find("settings-nav-Customize").is_some());
    rt.click("settings-nav-Customize");
    rt.frame(7.0 / 60.0);
    assert_eq!(rt.state.settings_tab, SettingsTab::Customize);
    assert!(rt.find("settings-theme-dark").is_some());
    rt.click("settings-close-btn");
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(
        rt.state.composer.focused,
        "closing Settings modal must restore focus to the chat composer"
    );

    // 4. Window title matches Electron `project / thread title` format for OS previews.
    rt.update(|s, _| s.select_thread("thr-rune-port".to_owned()));
    assert_eq!(
        rt.state.resolved_window_title(),
        "t3code / Full native Rune desktop client",
        "window title must show `project / title` matching Electron"
    );

    // 4b. On narrow windows, opening the right panel overlays on top instead of squeezing the main thread.
    let mut narrow_state = AppState::new_with_fixtures();
    narrow_state.open_right_panel_diff();
    let mut narrow_rt = mount_sized(narrow_state, 980.0, 820.0);
    assert!(
        narrow_rt.find("right-panel-overlay-sheet").is_some(),
        "right panel must mount as an overlay sheet on narrow windows instead of squeezing main chat"
    );
    assert!(
        narrow_rt.find("right-panel-overlay-backdrop").is_none(),
        "the panel must cover the chat, not leave an unreadable strip of it"
    );
    let scrim = rect_of(&narrow_rt, "right-panel-overlay-scrim").unwrap();
    let sheet = rect_of(&narrow_rt, "right-panel-overlay-sheet").unwrap();
    assert_eq!((sheet.0, sheet.2), (scrim.0, scrim.2));
    narrow_rt.click("rp-close");
    narrow_rt.frame(1.0 / 60.0);
    assert!(
        !narrow_rt.state.is_right_panel_open(),
        "the panel's own close button must dismiss it"
    );

    // Narrow enough to float (`<= 980px`), yet with the sidebar collapsed enough chat stage
    // remains for the overlay sheet + dismissible backdrop scrim.
    let mut wide_state = AppState::new_with_fixtures();
    wide_state.sidebar.set_open(false);
    wide_state.inspector.set_width(420.0);
    wide_state.toggle_right_panel();
    let mut wide_rt = mount_sized(wide_state, 980.0, 820.0);
    assert!(wide_rt.find("right-panel-overlay-sheet").is_some());
    wide_rt.click("right-panel-overlay-backdrop");
    wide_rt.frame(1.0 / 60.0);
    assert!(
        !wide_rt.state.is_right_panel_open(),
        "clicking the overlay scrim must dismiss the floating right panel"
    );

    // Non-thread views (Usage, Pull Requests, Automations) must never display a thread's right
    // panel or terminal drawer alongside them, while preserving the open panel when returning to Chat.
    let mut page_state = AppState::new_with_fixtures();
    page_state.open_right_panel_diff();
    page_state.toggle_terminal();
    let mut page_rt = mount_sized(page_state, 1400.0, 860.0);
    assert!(page_rt.find("diff-workspace").is_some());
    assert!(page_rt.find("ghostty-terminal-surface").is_some());
    for tab in [WorkspaceTab::Usage, WorkspaceTab::PullRequests, WorkspaceTab::Automations] {
        page_rt.update(|s, _| s.switch_tab(tab));
        page_rt.frame(1.0 / 60.0);
        assert!(
            page_rt.find("diff-workspace").is_none(),
            "thread right panel must stay hidden on {tab:?}"
        );
        assert!(
            page_rt.find("ghostty-terminal-surface").is_none(),
            "thread terminal drawer must stay hidden on {tab:?}"
        );
        assert!(
            page_rt.find("inspector-toggle").is_none(),
            "right panel toolbar toggle must stay hidden on {tab:?}"
        );
    }
    page_rt.update(|s, _| s.switch_tab(WorkspaceTab::Chat));
    page_rt.frame(2.0 / 60.0);
    assert!(
        page_rt.find("diff-workspace").is_some(),
        "returning to Chat must restore the thread's right panel"
    );

    // 5. When a nested Side Chat finishes, its parent thread moves to the top of Active
    // threads and the finished Side Chat ranks above running/older side chats!
    rt.update(|s, _| {
        for t in &mut s.threads {
            t.pinned_at = None;
            t.status = "idle".to_owned();
            if t.id == "thr-relay-reconnect" {
                t.updated_at = "2026-12-18T01:00:00Z".to_owned();
                t.latest_run_completed_at = Some("2026-12-18T01:00:00Z".into());
                t.created_at = "2026-12-18T01:00:00Z".to_owned();
            } else if t.id == "thr-rune-port" {
                t.updated_at = "2026-12-19T05:00:00Z".to_owned();
                t.latest_run_completed_at = Some("2026-12-19T05:00:00Z".into());
                t.created_at = "2026-12-19T05:00:00Z".to_owned();
            }
        }
        let mut side_done = s.threads[0].clone();
        side_done.id = "sc-just-done".to_owned();
        side_done.project_id = "proj-t3code".to_owned();
        side_done.title = "Finished side check".to_owned();
        side_done.status = "running".to_owned();
        side_done.created_at = "2026-12-19T06:00:00Z".to_owned();
        side_done.updated_at = "2026-12-19T06:00:00Z".to_owned();
        side_done.latest_run_completed_at = None;
        side_done.pinned_at = None;
        side_done.settled_at = None;
        side_done.snoozed_until = None;
        side_done.archived_at = None;
        side_done.deleted_at = None;
        side_done.group = None;
        side_done.lineage = Some(Box::new(test_lineage("thr-relay-reconnect", "side-chat")));
        s.threads.push(side_done.clone());
        // Side chat finishes cleanly -> stamps latest_run_completed_at & promotes parent!
        side_done.status = "idle".to_owned();
        side_done.latest_run_completed_at = Some("2099-01-01T00:00:00Z".into());
        s.apply_event(ClientEvent::ThreadUpdated(Box::new(side_done)));
    });
    let active_order: Vec<&str> = rt
        .state
        .lab_active_threads()
        .into_iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(
        active_order.first().copied(),
        Some("thr-relay-reconnect"),
        "parent thread whose Side Chat just finished must float to the very top of Active: {active_order:?}"
    );

    // 6. Top-level Back / Forward (`←` `→`) navigates across threads AND hub views (e.g. PRs).
    rt.update(|s, _| {
        s.nav_history.clear();
        s.nav_index = 0;
        s.select_thread("thr-rune-port".to_owned());
        s.switch_tab(WorkspaceTab::PullRequests);
        s.select_thread("thr-relay-reconnect".to_owned());
    });
    rt.frame(9.0 / 60.0);
    assert!(rt.find("nav-back").is_some());
    assert!(rt.find("nav-forward").is_some());
    assert!(rt.state.can_navigate_back());
    assert!(!rt.state.can_navigate_forward());
    rt.click("nav-back");
    rt.frame(10.0 / 60.0);
    assert_eq!(
        rt.state.active_tab,
        WorkspaceTab::PullRequests,
        "Back from a thread opened after PRs must return straight to Pull Requests"
    );
    assert!(rt.state.can_navigate_back());
    assert!(rt.state.can_navigate_forward());
    rt.click("nav-back");
    rt.frame(11.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-rune-port"));
    rt.click("nav-forward");
    rt.frame(12.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    rt.click("nav-forward");
    rt.frame(13.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-relay-reconnect"));
}

#[test]
fn worktree_base_ref_pr_row_highlight_holistic_fix_and_smooth_earlier_history_scroll() {
    // 1. Worktree workspaceStrategy wire payload ALWAYS includes a non-empty `baseRef`
    // (fixing server `Select a base branch before sending in New worktree mode.` error).
    let strat_branch = crate::client::build_launch_workspace_strategy(true, Some("main"));
    assert_eq!(strat_branch["type"], "worktree");
    assert_eq!(strat_branch["baseRef"], "main");
    assert_eq!(strat_branch["startFromOrigin"], true);

    let strat_fallback = crate::client::build_launch_workspace_strategy(true, None);
    assert_eq!(strat_fallback["type"], "worktree");
    assert_eq!(strat_fallback["baseRef"], "HEAD");
    assert!(strat_fallback.get("startFromOrigin").is_none());

    let strat_root = crate::client::build_launch_workspace_strategy(false, Some("main"));
    assert_eq!(strat_root["type"], "root");

    // 2. Holistic PR quick fix prompt covers rebase + PR review feedback + CI checks together.
    let conflict_pr = PullRequestEntry {
        mergeability: "conflicting".to_owned(),
        review_decision: Some("changes-requested".to_owned()),
        head_branch: "feat/cache-eviction".to_owned(),
        base_branch: "main".to_owned(),
        ..test_pr("proj-t3code", "acme/orders-core-rs", 142, "feat(cache): deterministic eviction")
    };
    let act = crate::ui::prs_issues_view::resolve_pr_smart_action(&conflict_pr, true, false)
        .expect("conflicting PR resolves concise follow-up action");
    assert_eq!(act.label, "Rebase & fix");
    let p_low = act.prompt.to_ascii_lowercase();
    assert!(
        p_low.contains("rebase")
            && p_low.contains("requested changes")
            && !p_low.contains("check out branch"),
        "linked PR follow-up must target actual blockers (rebase + requested changes) without checkout boilerplate, got: {}",
        act.prompt
    );
    let fresh_act = crate::ui::prs_issues_view::resolve_pr_smart_action(&conflict_pr, false, false)
        .expect("unlinked PR resolves full initial fix prompt");
    let fresh_low = fresh_act.prompt.to_ascii_lowercase();
    assert!(
        fresh_low.contains("check out branch")
            && fresh_low.contains("rebase")
            && fresh_low.contains("requested changes")
            && fresh_low.contains("ci checks"),
        "fresh unlinked PR prompt must include checkout + holistic rebase/review/CI steps, got: {}",
        fresh_act.prompt
    );

    // 3. ThreadLaunchFailed restores exact draft state, worktree baseRef, PR link, and unsent prompt.
    let mut live_state = AppState::new_with_fixtures();
    live_state.connection = connected_state();
    live_state.environment.environment_id = "env-local".to_owned();
    let pr_link = crate::ui::prs_issues_view::make_resolved_pr_link(&conflict_pr);
    let mut rt = mount(live_state);
    rt.update(|s, tx| {
        s.fork_thread_for_pr(
            "thr-rune-port".to_owned(),
            "PR #142: feat(cache)".to_owned(),
            act.prompt.clone(),
            Some(pr_link.clone()),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    let forked_id = rt.state.selected_thread.clone().expect("forked draft selected");
    assert!(rt.state.draft_threads.contains(&forked_id));
    assert_eq!(
        rt.state.draft_thread_base_ref.get(&forked_id).map(String::as_str),
        Some("main"),
        "PR fork draft must carry the PR's base branch as worktree baseRef"
    );
    assert!(
        rt.state
            .composer_context_threads
            .iter()
            .any(|(_, tid, _)| tid == "thr-rune-port"),
        "PR fork draft must carry parent thread context without copying parent worktreePath"
    );
    assert!(
        rt.state.thread_by_id(&forked_id).and_then(|t| t.worktree_path.as_ref()).is_none(),
        "PR fork draft must start with worktree_path=None so server provisions a fresh worktree"
    );
    rt.update(|s, _| {
        s.in_flight_launches.insert(
            forked_id.clone(),
            InFlightLaunch {
                was_draft: true,
                was_forked_worktree: false,
                use_worktree: true,
                worktree_base_ref: Some("main".to_owned()),
                link_pr: Some(pr_link.clone()),
                restore_title: None,
                draft: crate::client::MessageDraft {
                    context_threads: s.composer_context_threads.clone(),
                    ..crate::client::MessageDraft::text_only(
                        crate::client::ComposerKind::Main,
                        act.prompt.clone(),
                    )
                },
            },
        );
        s.draft_threads.remove(&forked_id);
        s.draft_thread_base_ref.remove(&forked_id);
        write(s, "");
        s.apply_event(ClientEvent::ThreadLaunchFailed {
            thread_id: Some(forked_id.clone()),
            error: "Transient worktree error".to_owned(),
        });
    });
    assert!(rt.state.draft_threads.contains(&forked_id));
    assert_eq!(
        rt.state.draft_thread_base_ref.get(&forked_id).map(String::as_str),
        Some("main")
    );
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), act.prompt);

    // 3b. Waiting status (Electron parity): idle thread with pending subagent/background task
    // shows `◌ Waiting <dur>` in Working shelf and does NOT falsely mark Done until tasks clear.
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-relay-reconnect") {
            t.status = "completed".to_owned();
            t.pinned_at = None;
            t.group = None;
            t.latest_run_completed_at = Some(now_iso8601_utc().into());
            t.pending_background_tasks = vec![crate::protocol::PendingBackgroundTaskSummary {
                task_id: "subagent-1".to_owned(),
                kind: "subagent".to_owned(),
                description: Some("Researching subagent".to_owned()),
                awaited: Some(true),
                ..Default::default()
            }];
        }
        s.working_shelf_open = true;
    });
    rt.frame(1.5 / 60.0);
    let wait_thr = rt.state.thread_by_id("thr-relay-reconnect").unwrap();
    assert!(wait_thr.is_waiting(), "thread with pending subagent must be Waiting");
    assert!(
        !rt.state.has_unseen_completion(wait_thr),
        "Waiting thread must NOT prematurely show Done"
    );
    assert!(
        rt.state
            .lab_working_threads()
            .iter()
            .any(|t| t.id == "thr-relay-reconnect"),
        "Waiting thread must stay in the Working shelf like Electron"
    );
    assert!(
        rt.find("row-waiting/thr-relay-reconnect").is_some(),
        "Waiting thread must render dashed-circle Waiting badge"
    );

    // 4. Opening a PR on the Pull Requests page shows it there, not in the right panel.
    rt.update(|s, _| {
        s.pull_requests.push(conflict_pr.clone());
        s.switch_tab(WorkspaceTab::PullRequests);
        s.open_pull_request_entry(&conflict_pr);
    });
    rt.frame(2.0 / 60.0);
    assert!(rt.find("pr-detail-drawer").is_none());
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("acme/orders-core-rs#142"));
    assert!(rt.find("pr-page-detail").is_some());

    // 5. Loading earlier messages across the old 4 -> 12 turn boundary stays pixel-anchored
    // at BOTH mid-scroll and offset 0.0 (never jumping to the top of newly prepended history!).
    let make_turn = |idx: usize| -> Vec<TimelineItem> {
        let body = (0..10)
            .map(|line| format!("Turn {idx} line {line}: detailed verification output for smooth scroll anchoring."))
            .collect::<Vec<_>>()
            .join("\n\n");
        vec![
            user_msg(&format!("hist-u-{idx}"), &format!("Question for turn #{idx}")),
            assistant_msg(&format!("hist-a-{idx}"), &body),
        ]
    };

    let mut scroll_state = AppState::new_with_fixtures();
    let tid = "thr-rune-port".to_owned();
    let mut initial_items = Vec::new();
    for idx in 8..12 {
        initial_items.extend(make_turn(idx));
    }
    scroll_state.select_thread(tid.clone());
    scroll_state.timelines.insert(tid.clone(), initial_items);
    scroll_state.thread_history.insert(
        tid.clone(),
        ThreadHistoryState {
            has_more: true,
            cursor: Some("page-1".to_owned()),
            loading: false,
            error: None,
            loaded_earlier_pages: 0,
        },
    );
    scroll_state.close_right_panel();

    let mut srt = Runtime::new(scroll_state, view, (1360.0, 860.0), Env::new(true, 1.0));
    // Mirror `main.rs::poll`: drain initial layout effects on frame 0 before user scrolls up.
    srt.update(|s, tx| {
        s.apply_pending_layout_effects(tx);
    });
    for i in 0..4 {
        srt.frame(i as f64 / 60.0);
    }
    let scroll_key = srt.state.active_timeline_scroll_key();
    // Scroll all the way to the very top (offset_y == 0.0) so `turn/hist-u-8` is the first visible turn.
    srt.update(move |_, tx| tx.scroll_to_instant(&scroll_key, 0.0, 0.0));
    for i in 4..8 {
        srt.frame(i as f64 / 60.0);
    }
    let find_top_y = |r: &Runtime<AppState>, key: &str| -> Option<f32> {
        r.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .map(|e| e.rect[1])
    };
    let y_before = find_top_y(&srt, "turn/hist-u-8")
        .expect("turn/hist-u-8 visible at top before loading earlier turns");

    // Prepend 8 earlier turns (crossing 4 -> 12 turns!) and apply pending layout effects atomically.
    let mut earlier_page = Vec::new();
    for idx in 0..8 {
        earlier_page.extend(make_turn(idx));
    }
    srt.update(|s, tx| {
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: earlier_page,
            run_ids: HashMap::new(),
            next_cursor: Some("page-2".to_owned()),
            has_more_history: true,
        });
        s.apply_pending_layout_effects(tx);
    });
    for i in 8..16 {
        srt.frame(i as f64 / 60.0);
    }
    let y_after = find_top_y(&srt, "turn/hist-u-8")
        .expect("turn/hist-u-8 must stay visible after prepending 8 earlier turns");
    assert!(
        (y_after - y_before).abs() < 4.0,
        "loading earlier turns must NOT jump to top: turn/hist-u-8 moved from y={y_before} to y={y_after}"
    );
    let load_btn_y = find_top_y(&srt, "load-earlier-wrap");
    assert!(
        load_btn_y.is_none_or(|y| y < -50.0),
        "load-earlier header must shift above the viewport after prepend, got y={load_btn_y:?}"
    );

    // Also test mid-scroll prepend (user scrolled partially down `turn/hist-u-8`)!
    let scroll_key2 = srt.state.active_timeline_scroll_key();
    srt.update(move |_, tx| tx.scroll_to_instant(&scroll_key2, 0.0, 220.0));
    for i in 16..20 {
        srt.frame(i as f64 / 60.0);
    }
    let visible_turn_before = srt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref().is_some_and(|k| k.starts_with("turn/"))
                && e.rect[1] >= 40.0
                && e.rect[1] < 600.0
        })
        .expect("visible turn mid-scroll");
    let mid_key = visible_turn_before.key.clone().unwrap();
    let mid_y_before = visible_turn_before.rect[1];
    let mut page2 = Vec::new();
    for idx in 100..106 {
        page2.extend(make_turn(idx));
    }
    srt.update(|s, tx| {
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: page2,
            run_ids: HashMap::new(),
            next_cursor: None,
            has_more_history: false,
        });
        s.apply_pending_layout_effects(tx);
    });
    for i in 20..28 {
        srt.frame(i as f64 / 60.0);
    }
    let mid_y_after = find_top_y(&srt, &mid_key)
        .unwrap_or_else(|| panic!("{mid_key} must stay visible after mid-scroll prepend"));
    assert!(
        (mid_y_after - mid_y_before).abs() < 4.0,
        "mid-scroll prepend shifted {mid_key} from y={mid_y_before} to y={mid_y_after}"
    );
}

#[test]
fn thread_find_scrolls_to_each_match_in_one_turn() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    state.close_right_panel();
    let long = |tail: &str| format!("{}{tail}", "Filler paragraph.\n\n".repeat(60));
    state.timelines.insert(
        tid,
        vec![
            user_msg("u1", "needle one"),
            assistant_msg("a1", &long("")),
            assistant_msg("a2", "needle two"),
            assistant_msg("a3", &long("end")),
        ],
    );
    let mut rt = mount(state);
    let settle = |rt: &mut Runtime<AppState>, step: isize| {
        rt.update(|s, tx| {
            if step == 0 {
                s.open_thread_find();
                s.thread_find_query = TextEdit::new("needle");
                s.thread_find_on_query_change();
            } else {
                s.thread_find_step(step);
            }
            s.apply_pending_layout_effects(tx);
        });
        settle_frames(rt, 60);
        rt.find(THREAD_FIND_ACTIVE_KEY).expect("active match is mounted").1
    };
    for (step, item) in [(0, "u1"), (1, "a2"), (-1, "u1")] {
        let y = settle(&mut rt, step);
        assert_eq!(rt.state.thread_find_active_item.as_deref(), Some(item));
        assert!((40.0..400.0).contains(&y), "{item} must be on screen, got y={y}");
    }
}

#[test]
fn thread_find_brings_a_match_deep_in_a_long_message_on_screen() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    state.close_right_panel();
    let filler = "Filler paragraph.\n\n".repeat(60);
    state.timelines.insert(
        tid,
        vec![assistant_msg("a1", &format!("{filler}the needle is here\n\n{filler}"))],
    );
    let mut rt = mount(state);
    rt.update(|s, tx| {
        s.open_thread_find();
        s.thread_find_query = TextEdit::new("needle");
        s.thread_find_on_query_change();
        s.apply_pending_layout_effects(tx);
    });
    settle_frames(&mut rt, 60);
    let word = rect_of(&rt, &thread_find_word_key("a1")).expect("the matched word is marked");
    let bar = rect_of(&rt, "thread-find-bar").expect("find bar is open");
    assert!(word.2 < 80.0, "only the word is marked, got width {}", word.2);
    assert!(
        word.1 >= bar.1 + bar.3 && word.1 < 700.0,
        "the word must be below the find bar and on screen: word {word:?}, bar {bar:?}"
    );
}

#[test]
fn thinking_shimmer_shader_is_plain_wgsl() {
    let wgsl = crate::ui::timeline::THINKING_SHIMMER_WGSL;
    assert!(wgsl.contains("@fragment\nfn fs_main("));
    assert!(!wgsl.contains("pub"), "Rust visibility is not WGSL");
}

#[test]
fn settings_stays_below_the_title_bar_in_small_windows() {
    for size in [(940.0, 620.0), (1360.0, 860.0), (700.0, 480.0)] {
        let mut state = AppState::new_with_fixtures();
        state.open_modal(ActiveModal::Settings);
        let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
        settle_frames(&mut rt, 30);
        let (x, y, w, h) = rect_of(&rt, "settings").expect("settings is open");
        assert!(y >= 48.0, "{size:?}: the search box must clear the traffic lights, got y={y}");
        assert!(x >= 0.0 && x + w <= size.0 && y + h <= size.1, "{size:?}: must fit the window");
    }
}

#[test]
fn hovering_a_read_only_thread_row_does_not_repeat_its_status() {
    let mut state = AppState::new_with_fixtures();
    state.connection = ConnectionState::Connected {
        base_url: "https://host.ts.net".to_owned(),
        ws_live: true,
    };
    state.auth_session = crate::protocol::AuthSessionState {
        authenticated: true,
        session_id: Some("sess-ro".to_owned()),
        session_method: Some("guest-link".to_owned()),
        scopes: Some(vec!["orchestration:read".to_owned()]),
        permissions: Some(vec!["orchestration:read".to_owned()]),
        expires_at: None,
        unknown: false,
    };
    let mut rt = mount_sized(state, 1280.0, 800.0);
    let tid = "thr-ws-backpressure";
    let approvals = |rt: &Runtime<AppState>| {
        let (x, y, w, h) = rect_of(rt, &format!("thread/{tid}")).expect("row is mounted");
        rt.elements()
            .iter()
            .filter(|e| e.text.as_deref() == Some("Approval"))
            .filter(|e| {
                let [ex, ey, ..] = e.rect;
                (x..x + w).contains(&ex) && (y..y + h).contains(&ey)
            })
            .count()
    };
    assert_eq!(approvals(&rt), 1);
    rt.update(|s, _| s.sidebar_hovered_thread = Some(tid.to_owned()));
    rt.frame(1.0 / 60.0);
    assert_eq!(approvals(&rt), 1, "hover must not add a second status");
}

#[test]
fn command_menu_matches_the_composer_and_its_rows_are_even() {
    for size in [(1360.0, 860.0), (940.0, 620.0)] {
        let mut rt = mount_sized(AppState::new_with_fixtures(), size.0, size.1);
        rt.update(|s, _| {
            s.composer = TextEdit::new("/");
            s.composer.anchor = 1;
            s.composer.focus = 1;
            s.composer.focused = true;
        });
        settle_frames(&mut rt, 30);
        let menu = rect_of(&rt, "composer-command-menu").expect("menu is open");
        let card = rect_of(&rt, "composer-card").expect("composer is mounted");
        assert!((menu.0 - card.0).abs() < 1.0, "{size:?}: left edges: {menu:?} {card:?}");
        assert!((menu.2 - card.2).abs() < 1.0, "{size:?}: widths: {menu:?} {card:?}");
        assert!(menu.3 < 300.0, "{size:?}: the menu must not fill the chat: {menu:?}");
        let heights: Vec<f32> = rt
            .elements()
            .iter()
            .filter(|e| e.key.as_deref().is_some_and(|key| key.starts_with("composer-cmd/")))
            .map(|e| e.rect[3])
            .collect();
        assert!(heights.len() > 4);
        assert!(
            heights.iter().all(|h| (h - heights[0]).abs() < 0.5),
            "rows with and without a badge must be equally tall: {heights:?}"
        );
    }
}

#[test]
fn usage_bar_dates_sit_under_their_bars() {
    for window in [UsageWindow::Days7, UsageWindow::Days30, UsageWindow::Days90] {
        let mut state = AppState::new_with_fixtures();
        state.switch_tab(WorkspaceTab::Usage);
        state.set_usage_window(window);
        let rt = mount(state);
        let canvas = rect_of(&rt, "usage-chart-canvas").expect("chart is mounted");
        let center = |r: (f32, f32, f32, f32)| r.0 + r.2 / 2.0;
        let first = rect_of(&rt, "usage-x-first").expect("first date");
        let last = rect_of(&rt, "usage-x-last").expect("last date");
        let (lead, trail) = (center(first) - canvas.0, canvas.0 + canvas.2 - center(last));
        assert!(lead > 0.0, "{window:?}: the first date starts inside the chart");
        assert!(
            (lead - trail).abs() < 1.0,
            "{window:?}: first and last dates mirror each other, got {lead} and {trail}"
        );
        assert!(last.0 + last.2 <= 1360.0, "{window:?}: the last date must not be cut off");
    }
}

#[test]
fn side_chat_header_leaves_title_and_close_to_its_tab() {
    let mut state = AppState::new_with_fixtures();
    state.start_side_chat(None);
    let side_tid = match state.active_right_panel_surface().map(|sf| &sf.kind) {
        Some(RightPanelSurfaceKind::SideChat { thread_id, .. }) => thread_id.clone(),
        other => panic!("expected SideChat surface, got {other:?}"),
    };
    let rename = |s: &mut AppState, title: &str| {
        for t in s.threads.iter_mut().filter(|t| t.id == side_tid) {
            t.title = title.to_owned();
        }
    };
    rename(&mut state, "Short title");
    let mut rt = mount(state);
    let title_key = format!("side-chat-title/{side_tid}");
    assert!(rt.find(&format!("side-chat-header/{side_tid}")).is_some());
    assert!(rt.find(&format!("side-chat-close/{side_tid}")).is_none());
    assert!(rt.find(&title_key).is_none(), "the tab already shows a short title whole");

    rt.update(|s, _| rename(s, "A title far too long for the tab to show"));
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&title_key).is_some(), "a title the tab cuts is shown whole in the header");
}

#[test]
fn electron_parity_find_history_stash_queues_setup_and_quit_guard() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-rune-port".to_owned();
    state.select_thread(tid.clone());
    state.close_right_panel();

    let mut rt = mount(state);

    // 1. In-thread Find (`⌘F`, match stepping, `Esc`)
    rt.update(|s, _| {
        s.open_thread_find();
        assert!(s.thread_find_open);
        s.thread_find_query = TextEdit::new("Rune");
        s.thread_find_on_query_change();
    });
    let matches = rt.state.thread_find_matches();
    assert!(
        !matches.is_empty(),
        "in-thread find must match text in the active timeline"
    );
    rt.frame(1.0 / 60.0);
    assert!(
        harness::shows(&rt, "thread-find-bar"),
        "floating thread find bar must mount when open"
    );
    if matches.len() >= 2 {
        let before = rt.state.thread_find_active_idx;
        rt.update(|s, _| s.thread_find_step(1));
        assert_ne!(rt.state.thread_find_active_idx, before);
        // Matches in one turn are separate stops, each with its own highlight.
        assert_eq!(
            rt.state.thread_find_active_item.as_deref(),
            Some(matches[rt.state.thread_find_active_idx].item_id.as_str())
        );
    }
    rt.update(|s, _| s.close_thread_find());
    assert!(!rt.state.thread_find_open);

    // 2. Prompt history (`↑`/`↓`) & Draft Stash (`⌘⌥S`)
    rt.update(|s, _| {
        write(s, "First prompt in history");
        assert!(s.submit_composer());
        write(s, "Second prompt in history");
        assert!(s.submit_composer());
        write(s, "Unsent wip draft");
        s.composer.anchor = 0;
        s.composer.focus = 0;
        assert!(s.prompt_history_step(-1));
        assert_eq!(
            crate::composer_md::to_markdown(&s.composer),
            "Second prompt in history"
        );
        assert!(s.prompt_history_step(-1));
        assert_eq!(
            crate::composer_md::to_markdown(&s.composer),
            "First prompt in history"
        );
        assert!(s.prompt_history_step(1));
        assert!(s.prompt_history_step(1));
        assert_eq!(
            crate::composer_md::to_markdown(&s.composer),
            "Unsent wip draft"
        );
    });

    // Stash draft -> composer clears -> restore -> delete
    rt.update(|s, _| {
        assert!(s.stash_current_composer_draft());
        assert_eq!(crate::composer_md::to_markdown(&s.composer), "");
        assert_eq!(s.composer_stashes.len(), 1);
        s.composer_stash_menu_open = true;
    });
    let stash_id = rt.state.composer_stashes[0].id.clone();
    rt.frame(2.0 / 60.0);
    rt.update(|s, _| {
        assert!(s.restore_composer_stash(&stash_id));
        assert_eq!(
            crate::composer_md::to_markdown(&s.composer),
            "Unsent wip draft"
        );
        s.delete_composer_stash(&stash_id);
        assert!(s.composer_stashes.is_empty());
    });

    // 3. Queued runs strip + Edit / Steer / Cancel + Worktree setup card + Waiting precedence
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadQueuedRunsUpdated {
            thread_id: tid.clone(),
            queued_runs: vec![
                crate::protocol::QueuedRunItem {
                    run_id: "qrun-1".to_owned(),
                    message_id: "qmsg-1".to_owned(),
                    text: "Run cargo clippy after this".to_owned(),
                    attachments: Vec::new(),
                    created_at: "2026-12-20T02:00:00Z".to_owned(),
                },
                crate::protocol::QueuedRunItem {
                    run_id: "qrun-2".to_owned(),
                    message_id: "qmsg-2".to_owned(),
                    text: "Then update changelog".to_owned(),
                    attachments: Vec::new(),
                    created_at: "2026-12-20T02:01:00Z".to_owned(),
                },
            ],
            active_run_id: Some("run-active-1".to_owned()),
        });
        assert_eq!(s.active_queued_runs().len(), 2);
        assert_eq!(s.active_run_id(), Some("run-active-1"));

        s.apply_event(ClientEvent::WorktreeSetupUpdated {
            thread_id: tid.clone(),
            snapshot: Some(Box::new(crate::protocol::WorktreeSetupSnapshot {
                thread_id: tid.clone(),
                phase: "running".to_owned(),
                started_at: "2026-12-20T02:00:00Z".to_owned(),
                ended_at: None,
                branch: Some("feat/rune".to_owned()),
                base_ref: Some("origin/main".to_owned()),
                worktree_path: Some("/tmp/wt-rune".to_owned()),
                setup_script: Some(crate::protocol::WorktreeSetupScript {
                    name: "vp install".to_owned(),
                    command: "vp i".to_owned(),
                    terminal_id: "term-setup-1".to_owned(),
                }),
                stages: vec![crate::protocol::WorktreeSetupStage {
                    id: "worktree_create".to_owned(),
                    status: "completed".to_owned(),
                    started_at: Some("2026-12-20T02:00:00Z".to_owned()),
                    ended_at: Some("2026-12-20T02:00:01Z".to_owned()),
                    percent: Some(100),
                    detail: Some("Created worktree".to_owned()),
                    tail: Vec::new(),
                }],
                error: None,
                sequence: 1,
            })),
        });
        // Working vs Waiting precedence: busy thread with pending background task is Working, not Waiting!
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == tid) {
            thr.status = "running".to_owned();
            thr.pending_background_tasks = vec![crate::protocol::PendingBackgroundTaskSummary {
                task_id: "bg-1".to_owned(),
                kind: "command".to_owned(),
                description: Some("cargo build --release".to_owned()),
                awaited: Some(true),
                needs_user_action: Some(false),
                ..Default::default()
            }];
            assert!(thr.is_busy());
            assert!(!thr.is_waiting());
            thr.status = "idle".to_owned();
            assert!(!thr.is_busy());
            assert!(thr.is_waiting());
        }
    });
    rt.frame(3.0 / 60.0);
    assert!(rt.find("activity-toggle").is_some());
    assert!(rt.find("queued-runs-strip").is_none());
    rt.click("activity-toggle");
    rt.frame(1.0 / 60.0);
    assert!(
        harness::shows(&rt, "queued-runs-strip"),
        "QueuedRunsStrip must render when queued runs exist"
    );
    assert!(
        harness::shows(&rt, "worktree-setup-card"),
        "WorktreeSetupCard must render while setup is running"
    );
    assert!(
        harness::shows(&rt, "background-work-banner"),
        "BackgroundWorkBanner must render when thread is Waiting on background work"
    );

    rt.update(|s, _| {
        s.begin_edit_queued_run("qrun-1");
        assert_eq!(
            crate::composer_md::to_markdown(&s.composer),
            "Run cargo clippy after this"
        );
        write(s, "Run cargo clippy --all-targets");
        assert!(s.submit_composer());
        assert_eq!(
            s.active_queued_runs()[0].text,
            "Run cargo clippy --all-targets"
        );
        s.promote_queued_run_to_steer("qrun-1");
        assert_eq!(s.active_queued_runs().len(), 1);
        s.cancel_queued_run("qrun-2");
        assert!(s.active_queued_runs().is_empty());

        // 4. Reopen closed right panel tab (`⌘⇧T`) & Hold-`⌘Q` quit guard
        s.open_right_panel_diff();
        assert!(s.is_right_panel_open());
        let diff_id = s
            .active_right_panel_surface()
            .expect("diff surface open")
            .id
            .clone();
        s.right_panel_close_surface(&diff_id);
        assert!(
            !s.is_right_panel_open(),
            "closing the last tab must automatically close the right panel"
        );
        assert!(s.reopen_last_closed_right_panel_surface());
        assert!(s.is_right_panel_open());
        assert_eq!(
            s.active_right_panel_surface().map(|surf| &surf.kind),
            Some(&RightPanelSurfaceKind::Diff)
        );

        assert_eq!(
            s.request_quit_with_guard(rune::QuitReason::User),
            rune::QuitResponse::Defer
        );
    });
    rt.frame(4.0 / 60.0);
    assert!(
        harness::shows(&rt, "quit-hold-overlay"),
        "QuitHoldOverlay must appear after first ⌘Q press"
    );
    rt.update(|s, _| {
        // Exercise the double-press confirm path without racing a debug `rt.frame` against the
        // 1.6s wall-clock `QUIT_HINT` window when the host is heavily loaded.
        s.quit_hold.focus_lost();
        assert_eq!(
            s.request_quit_with_guard(rune::QuitReason::User),
            rune::QuitResponse::Defer
        );
        assert_eq!(
            s.request_quit_with_guard(rune::QuitReason::User),
            rune::QuitResponse::Quit
        );
        assert_eq!(
            s.request_quit_with_guard(rune::QuitReason::SessionEnd),
            rune::QuitResponse::Quit
        );

        // 5. Click-outside dismissal for Model Picker
        s.model_picker_open = true;
    });
    rt.frame(5.0 / 60.0);
    assert!(
        harness::shows(&rt, "model-picker-drawer")
    );
    rt.pointer_down(40.0, 40.0);
    rt.pointer_up(40.0, 40.0);
    rt.frame(6.0 / 60.0);
    assert!(
        !rt.state.model_picker_open,
        "clicking outside model picker popup must dismiss it"
    );
}

#[test]
fn electron_parity_pr_bg_launch_sidebar_cleanup_and_group_menu() {
    let mut state = AppState::new_with_fixtures();
    // 1. PR smart action titles (`Review ...`) & re-review prompt
    let pr = PullRequestEntry {
        provider: "github".to_owned(),
        project_title: "t3code".to_owned(),
        head_branch: "perf/delta-caches".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "alice".to_owned(),
            name: None,
        })),
        checks_state: Some("passing".to_owned()),
        review_decision: Some("changes_requested".to_owned()),
        mergeability: "mergeable".to_owned(),
        rebase_required: Some(false),
        viewer_review_requested: false,
        additions: 140,
        deletions: 32,
        updated_at: "2026-12-20T01:00:00Z".to_owned(),
        labels: Vec::new(),
        ..test_pr("proj-t3", "pingdotgg/t3code", 991, "Delta updates for top 5 caches")
    };
    let smart = crate::ui::prs_issues_view::resolve_pr_smart_action(&pr, true, false)
        .expect("changes_requested PR must offer smart action");
    assert_eq!(smart.label, "Address feedback");
    assert!(
        smart.prompt.contains("re-request review"),
        "PR quick-fix prompt must instruct agent to re-request review: {}",
        smart.prompt
    );
    assert_eq!(
        crate::ui::prs_issues_view::pr_quick_action_thread_title(
            Some(smart.label),
            pr.number,
            &pr.title
        ),
        "Fix review Delta updates for top 5 caches"
    );
    assert_eq!(
        crate::ui::prs_issues_view::pr_quick_action_thread_title(
            Some("Rebase & fix"),
            pr.number,
            &pr.title
        ),
        "Rebase & fix Delta updates for top 5 caches"
    );

    // 2. ⌘+Click background PR launch keeps user on PRs tab & doesn't hijack focus on ThreadLaunched
    state.switch_tab(WorkspaceTab::PullRequests);
    state.pull_requests.push(pr.clone());
    let prev_selected = state.selected_thread.clone();
    let link = crate::ui::prs_issues_view::make_resolved_pr_link(&pr);
    let bg_tid = state
        .launch_pr_thread_in_background(
            prev_selected.clone(),
            pr.project_id.clone(),
            "Review Delta updates for top 5 caches".to_owned(),
            smart.prompt.clone(),
            Some(link),
            "Fix review",
        )
        .expect("background PR fork must return spawned thread id");
    assert_eq!(state.active_tab, WorkspaceTab::PullRequests);
    assert_eq!(
        state.selected_thread, prev_selected,
        "background PR launch must not switch selected thread"
    );
    assert!(
        state
            .threads
            .iter()
            .any(|t| t.id == bg_tid && t.title == "Review Delta updates for top 5 caches"),
        "background PR fork thread must exist with Review title"
    );
    state.apply_event(ClientEvent::ThreadLaunched(bg_tid.clone()));
    assert_eq!(
        state.active_tab,
        WorkspaceTab::PullRequests,
        "ThreadLaunched for background PR fork must NOT steal focus from PRs tab"
    );

    // 3. Sidebar cleanup 1 + 2 + 4 (promoted parent header, no duplicate parent child, group menu)
    let group = crate::protocol::ThreadGroup {
        id: "grp-cleanup-test".to_owned(),
        name: "Parent Cleanup Thread".to_owned(),
    };
    let parent_id = "thr-grp-parent".to_owned();
    let child_id = "thr-grp-child".to_owned();
    let mut parent = state.threads[0].clone();
    parent.id = parent_id.clone();
    parent.title = "Parent Cleanup Thread".to_owned();
    parent.status = "idle".to_owned();
    parent.settled_at = None;
    parent.snoozed_until = None;
    parent.group = Some(Box::new(group.clone()));
    let mut child = parent.clone();
    child.id = child_id.clone();
    child.title = "Review Child Followup".to_owned();
    child.lineage = Some(Box::new(test_lineage(&parent_id, "fork")));
    state.threads.push(parent);
    state.threads.push(child);
    state.persisted.saved_environments.clear(); // single host => env label hidden

    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt.state.switch_tab(WorkspaceTab::Chat);
    rt.frame(0.0);

    let keys: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.clone())
        .collect();
    assert!(
        keys.iter().any(|k| k.contains("grp-cleanup-test")),
        "grouped threads must render promoted parent group header"
    );
    assert!(
        keys.iter().any(|k| k == &format!("thread/{child_id}")),
        "child thread must render under promoted parent group header"
    );
    assert_eq!(
        keys.iter()
            .filter(|k| *k == &format!("thread/{parent_id}"))
            .count(),
        1,
        "promoted parent must appear exactly once (as header, never duplicated as a child row)"
    );

    // Group `...` menu actions: pin, rename, settle, snooze, ungroup
    rt.state.toggle_pin_group("grp-cleanup-test");
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.group.as_ref().is_some_and(|g| g.id == "grp-cleanup-test"))
            .all(ThreadShell::is_pinned)
    );
    rt.state.start_rename_group("grp-cleanup-test");
    rt.state.rename_group_input = TextEdit::new("Renamed Cleanup Group");
    rt.state.commit_rename_group();
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.group.as_ref().is_some_and(|g| g.id == "grp-cleanup-test"))
            .all(|t| t
                .group
                .as_ref()
                .is_some_and(|g| g.name == "Renamed Cleanup Group"))
    );
    rt.state.toggle_settle_group("grp-cleanup-test");
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.id == parent_id || t.id == child_id)
            .all(|t| t.is_settled())
    );
    rt.state.toggle_settle_group("grp-cleanup-test");
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.id == parent_id || t.id == child_id)
            .all(|t| !t.is_settled())
    );
    rt.state.snooze_group_preset("grp-cleanup-test", "1h");
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.id == parent_id || t.id == child_id)
            .all(|t| t.snoozed_until.is_some())
    );
    rt.state.ungroup_threads("grp-cleanup-test");
    assert!(
        rt.state
            .threads
            .iter()
            .filter(|t| t.id == parent_id || t.id == child_id)
            .all(|t| t.group.is_none())
    );
}

#[test]
fn electron_parity_quotes_steer_fanout_subagents_speech_and_annotate() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-rune-port".to_owned();
    state.select_thread(tid.clone());
    state.close_right_panel();

    // 1. Server-persisted `inputIntent: "steer"` detection + `↪ Steer` indicator
    let proj: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "visibleTurnItems": [
            {
                "item": {
                    "id": "it-steer-1",
                    "type": "user_message",
                    "messageId": "msg-steer-1",
                    "inputIntent": "steer",
                    "text": "Actually skip the mock and use real PNG bytes"
                }
            },
            {
                "item": {
                    "id": "it-normal-1",
                    "type": "user_message",
                    "messageId": "msg-normal-1",
                    "inputIntent": "user_turn",
                    "text": "Normal turn"
                }
            }
        ]
    }))
    .expect("projection parses");
    let steered = crate::protocol::extract_steered_message_ids(&proj);
    assert!(steered.contains(&"it-steer-1".to_owned()));
    assert!(steered.contains(&"msg-steer-1".to_owned()));
    assert!(!steered.contains(&"it-normal-1".to_owned()));
    state.apply_event(ClientEvent::SteeredMessagesDetected { ids: steered });
    if let Some(items) = state.timelines.get_mut(&tid) {
        items.push(TimelineItem::UserMessage {
            id: "it-steer-1".to_owned(),
            message_id: "msg-steer-1".to_owned(),
            text: "Actually skip the mock and use real PNG bytes".to_owned(),
            attachments: Vec::new(),
            timestamp: "2026-12-20T02:02:00Z".to_owned(),
            automation: None,
        });
    }

    // 2. Quote-reply & Ask in Side Chat
    state.quote_text_into_composer("Important finding\nSecond line");
    assert!(
        crate::composer_md::to_markdown(&state.composer)
            .contains("> Important finding\n> Second line")
    );
    state.ask_quote_in_side_chat("Explain this invariant");
    assert!(state.pending_side_chat_prefill.is_some() || state.is_right_panel_open());

    // 3. Multi-model fan-out send creates grouped parallel threads
    write(&mut state, "Compare two solutions for diff cache");
    state.toggle_fanout_model(ModelSelection::new("claude-code", "claude-sonnet-4-6"));
    state.toggle_fanout_model(ModelSelection::new("codex", "gpt-5.4"));
    assert_eq!(state.composer_fanout_models.len(), 2);
    let thread_count_before = state.threads.len();
    assert!(state.submit_composer());
    assert!(state.composer_fanout_models.is_empty());
    assert_eq!(state.threads.len(), thread_count_before + 2);
    let created_groups: HashSet<String> = state.threads[..2]
        .iter()
        .filter_map(|t| t.group.as_ref().map(|g| g.id.clone()))
        .collect();
    assert_eq!(
        created_groups.len(),
        1,
        "multi-model fan-out must place spawned threads into a single shared group"
    );

    // 4. Subagents strip + rolled-up `ChildThreadApprovals` banner in parent thread
    state.select_thread(tid.clone());
    let mut sub = state.threads[0].clone();
    sub.id = "thr-subagent-1".to_owned();
    sub.title = "Rust Diff Reviewer".to_owned();
    sub.lineage = Some(Box::new(test_lineage(&tid, "subagent")));
    sub.status = "waiting".to_owned();
    sub.pending_runtime_request = Some(Box::new(crate::protocol::PendingRuntimeRequestSummary {
        request_id: "req-sub-1".to_owned(),
        request_kind: Some("command".to_owned()),
        created_at: None,
    }));
    state.threads.push(sub);

    // 5. Speech controller state machine streams dictation into composer
    write(&mut state, "Existing prefix");
    state.begin_dictation(1);
    state.speech.push_test_event(crate::speech::SpeechEvent::Level(0.65));
    state
        .speech
        .push_test_event(crate::speech::SpeechEvent::Partial(
            "add unit tests".to_owned(),
        ));
    assert!(state.poll_speech());
    assert!(state.speech_level > 0.5);
    assert_eq!(
        crate::composer_md::to_markdown(&state.composer),
        "Existing prefix add unit tests"
    );
    state
        .speech
        .push_test_event(crate::speech::SpeechEvent::Final(
            "add unit tests now".to_owned(),
        ));
    state.speech.push_test_event(crate::speech::SpeechEvent::Stopped);
    assert!(state.poll_speech());
    assert!(!state.speech_listening);
    assert_eq!(
        crate::composer_md::to_markdown(&state.composer),
        "Existing prefix add unit tests now"
    );

    // 6. Screenshot Annotation Modal PNG rasterization round-trip + GPU render check
    let white_rgba = vec![255u8; 32 * 32 * 4];
    let white_png = rune_codecs::png::encode_rgba8(32, 32, &white_rgba)
        .expect("encode 32x32 test PNG");
    let preview = state.image_cache.load_scaled(white_png.clone(), 128.0, 1.0);
    state.composer_attachments.push(ComposerAttachment {
        local_id: "att-ann-1".to_owned(),
        kind: "image".to_owned(),
        name: "shot.png".to_owned(),
        mime_type: "image/png".to_owned(),
        size_bytes: white_png.len() as u64,
        preview: Some(preview),
        raw_bytes: Some(std::sync::Arc::from(white_png.clone())),
        status: ComposerAttachmentStatus::Ready("srv-att-1".to_owned()),
    });
    assert!(state.open_image_annotation("att-ann-1"));
    {
        let sess = state.annotating_image.as_mut().expect("annotation open");
        sess.strokes.push(crate::ui::annotate::AnnotationStroke {
            tool: crate::ui::annotate::AnnotationTool::Pen,
            rgba: [239, 68, 68, 255],
            width_norm: 0.08,
            points: vec![[0.1, 0.5], [0.9, 0.5]],
        });
        sess.strokes.push(crate::ui::annotate::AnnotationStroke {
            tool: crate::ui::annotate::AnnotationTool::Rect,
            rgba: [59, 130, 246, 255],
            width_norm: 0.04,
            points: vec![[0.2, 0.2], [0.8, 0.8]],
        });
        assert_eq!(sess.strokes.len(), 2);
    }

    let mut rt = mount(state);
    assert!(
        harness::shows(&rt, "activity-toggle"),
        "Subagents must be reachable in the activity section"
    );
    assert!(
        harness::shows(&rt, "child-approval/thr-subagent-1"),
        "ChildThreadApprovals banner must roll up subagent pending approvals"
    );
    assert!(
        harness::shows(&rt, "annotate-modal-card"),
        "Screenshot annotation modal must mount cleanly"
    );
    assert!(rt.state.save_image_annotation());
    let saved_png = rt.state.composer_attachments[0]
        .raw_bytes
        .as_ref()
        .expect("annotated raw_bytes saved");
    let decoded = rune_codecs::png::decode_rgba8(saved_png, rune_codecs::DecodeLimits::default())
        .expect("annotated PNG must decode cleanly");
    assert_eq!((decoded.info.width, decoded.info.height), (32, 32));
    // Center pixel (16, 16) must now be reddish from the Pen stroke, not pure white!
    let center_idx = ((16 * 32) + 16) * 4;
    assert!(
        decoded.pixels[center_idx] > 200 && decoded.pixels[center_idx + 1] < 120,
        "annotated PNG center pixel must contain baked red stroke, got {:?}",
        &decoded.pixels[center_idx..center_idx + 4]
    );
}

#[test]
fn working_subthread_moves_to_working_shelf_and_done_floats_to_top() {
    let mut state = AppState::new_with_fixtures();
    // Ensure an older Done thread and an older idle thread exist so pure return-timestamp
    // ordering (matching Electron) keeps a newly finished thread at the top even AFTER it is
    // highlighted/selected (clearing its Done badge).
    state.threads.push(ThreadShell {
        created_at: "2026-12-19T10:00:00Z".to_owned(),
        latest_run_completed_at: Some("2026-12-19T12:00:00Z".into()),
        updated_at: "2026-12-19T12:00:00Z".to_owned(),
        ..test_thread("thr-older-done", "proj-t3code", "Earlier done thread")
    });
    state.thread_completed_unseen.insert("thr-older-done".to_owned());
    state.threads.push(ThreadShell {
        created_at: "2026-12-19T11:00:00Z".to_owned(),
        updated_at: "2026-12-19T11:00:00Z".to_owned(),
        ..test_thread("thr-older-idle", "proj-t3code", "Older idle thread")
    });

    let grp = crate::protocol::ThreadGroup {
        id: "grp-work-sub".to_owned(),
        name: "Feature parent".to_owned(),
    };
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp.clone())),
        created_at: "2026-12-10T00:00:00Z".to_owned(),
        updated_at: "2026-12-10T00:00:00Z".to_owned(),
        ..test_thread("thr-grp-root", "proj-t3code", "Feature parent")
    });
    state.threads.push(ThreadShell {
        status: "running".to_owned(),
        group: Some(Box::new(grp)),
        lineage: Some(Box::new(test_lineage("thr-grp-root", "fork"))),
        created_at: "2026-12-10T01:00:00Z".to_owned(),
        updated_at: "2026-12-10T01:00:00Z".to_owned(),
        ..test_thread("thr-grp-working-sub", "proj-t3code", "Review PR subthread")
    });
    // A running side chat must still stay OUT of the Working shelf.
    state.threads.push(ThreadShell {
        status: "running".to_owned(),
        lineage: Some(Box::new(test_lineage("thr-grp-root", "side_chat"))),
        ..test_thread("sc-working-sub", "proj-t3code", "Quick side question")
    });
    state.selected_thread = Some("thr-older-idle".to_owned());

    // 1. Working grouped subthread goes into the bottom Working shelf (not Active),
    //    while side chat remains excluded from Working shelf.
    let parts_before = state.partition_lab_threads();
    assert!(
        parts_before
            .working
            .iter()
            .any(|t| t.id == "thr-grp-working-sub"),
        "working subthread in a group must move into the Working shelf"
    );
    assert!(
        !parts_before
            .active
            .iter()
            .any(|t| t.id == "thr-grp-working-sub"),
        "working subthread must not duplicate in Active while in Working shelf"
    );
    assert!(
        !parts_before.working.iter().any(|t| t.id == "sc-working-sub"),
        "side chats must stay out of the Working shelf"
    );

    // 2. When the subthread finishes, it returns to Active and floats its group to the very top!
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: "thr-grp-working-sub".to_owned(),
        patch: serde_json::json!({
            "status": "idle",
            "latestRunCompletedAt": "2026-12-20T02:45:00Z"
        }),
    });
    let parts_after = state.partition_lab_threads();
    assert!(
        !parts_after
            .working
            .iter()
            .any(|t| t.id == "thr-grp-working-sub"),
        "finished subthread must leave the Working shelf"
    );
    assert_eq!(
        parts_after.active.first().map(|t| t.id.as_str()),
        Some("thr-grp-working-sub"),
        "finished subthread must float to index 0 of Active above newer idle threads"
    );

    // Render Lab sidebar: the promoted group header containing the finished subthread sits
    // at the top — and clicking/highlighting it (clearing Done) must NOT make it jump down
    // below older still-Done threads!
    let mut rt = mount(state);
    let (_, grp_y) = rt
        .find("thread/thr-grp-root")
        .expect("promoted group header rendered");
    let (_, older_done_y) = rt
        .find("thread/thr-older-done")
        .expect("older done thread rendered");
    assert!(
        grp_y < older_done_y,
        "newly finished group ({grp_y}) must render above earlier done thread ({older_done_y})"
    );

    // Select/highlight the finished subthread -> clears Done badge, MUST stay above older Done!
    rt.update(|s, _| s.select_thread("thr-grp-working-sub".to_owned()));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_unseen_completion(
        rt.state
            .threads
            .iter()
            .find(|t| t.id == "thr-grp-working-sub")
            .unwrap()
    ));
    let (_, grp_y_selected) = rt
        .find("thread/thr-grp-root")
        .expect("promoted group header rendered after selection");
    let (_, older_done_y_selected) = rt
        .find("thread/thr-older-done")
        .expect("older done thread rendered after selection");
    assert!(
        grp_y_selected < older_done_y_selected,
        "highlighting a finished thread must keep it in place ({grp_y_selected}) above earlier Done ({older_done_y_selected})"
    );

    // 3. In project-grouped (boring) sidebar, a project whose thread just finished moves above
    //    older projects purely by completion timestamp — and stays there when highlighted!
    rt.update(|s, _| {
        s.boring_sidebar_enabled = true;
        for p in &mut s.projects {
            p.pinned_at = None;
        }
        s.projects.push(ProjectShell {
            id: "proj-done-older".to_owned(),
            title: "Older Done Project".to_owned(),
            workspace_root: "/tmp/older-done".to_owned(),
            updated_at: "2025-01-01T00:00:00Z".to_owned(),
            pinned_at: None,
            archived_at: None,
            ..ProjectShell::default()
        });
        s.threads.push(ThreadShell {
            status: "running".to_owned(),
            created_at: "2025-01-01T00:00:00Z".to_owned(),
            updated_at: "2025-01-01T00:00:00Z".to_owned(),
            ..test_thread("thr-in-older-proj", "proj-done-older", "Just finished in older project")
        });
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: "thr-in-older-proj".to_owned(),
            patch: serde_json::json!({
                "status": "idle",
                "latestRunCompletedAt": "2099-02-01T00:00:00Z"
            }),
        });
        // Even when highlighted (clearing Done), it stays at the top above older Done projects!
        s.select_thread("thr-in-older-proj".to_owned());
    });
    rt.frame(2.0 / 60.0);
    let (_, done_proj_y) = rt
        .find("thread/thr-in-older-proj")
        .expect("finished thread in older project rendered");
    let (_, older_proj_y) = rt
        .find("thread/thr-older-done")
        .expect("earlier done thread rendered");
    assert!(
        done_proj_y < older_proj_y,
        "project with most recently completed thread ({done_proj_y}) must stay above older Done project ({older_proj_y}) even when highlighted"
    );
}

#[test]
fn lightbox_commentary_spacing_sidebar_context_menu_draft_hero_and_pr_header_link() {
    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut state = AppState::new_with_fixtures();
    // Minimal valid 1x1 PNG so ImageCache decodes a real bitmap for lightbox testing.
    let png_bytes: Vec<u8> = vec![
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
        8, 2, 0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 8, 215, 99, 248, 207,
        192, 0, 0, 3, 1, 1, 0, 24, 221, 141, 176, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let preview = state.image_cache.load_scaled(png_bytes.clone(), 240.0, 2.0);
    state
        .attachment_previews
        .insert("att-img-1".to_owned(), preview.clone());
    state.cache_attachment_raw_bytes("att-img-1".to_owned(), png_bytes.clone());
    state
        .attachment_previews
        .insert("att-img-2".to_owned(), preview);
    state.cache_attachment_raw_bytes("att-img-2".to_owned(), png_bytes);

    let tid = state.selected_thread.clone().expect("active thread");
    state.timelines.insert(
        tid.clone(),
        vec![
            TimelineItem::UserMessage {
                id: "u-lb".to_owned(),
                message_id: "u-lb".to_owned(),
                text: "Check these screenshots".to_owned(),
                attachments: vec![
                    ChatAttachmentSummary {
                        id: "att-img-1".to_owned(),
                        kind: "image".to_owned(),
                        name: "first.png".to_owned(),
                        mime_type: "image/png".to_owned(),
                        size_bytes: 67,
                    },
                    ChatAttachmentSummary {
                        id: "att-img-2".to_owned(),
                        kind: "image".to_owned(),
                        name: "second.png".to_owned(),
                        mime_type: "image/png".to_owned(),
                        size_bytes: 67,
                    },
                ],
                timestamp: "now".to_owned(),
                automation: None,
            },
            assistant_msg("a-commentary", "Running workspace checks now."),
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "cmd-1".to_owned(),
                command: "cargo test".to_owned(),
                title: Some("Ran cargo test".to_owned()),
                description: None,
                output: Some("ok".to_owned()),
                running: false,
                output_from: None,
                exit_code: Some(0),
                started_at: Some("2026-12-19T19:04:05Z".to_owned()),
                updated_at: Some("2026-12-19T19:04:10Z".to_owned()),
            })),
            assistant_msg("a-final", "All checks passed cleanly."),
        ],
    );

    let mut rt = Runtime::new(state, view, (1360.0, 860.0), env);
    rt.frame(0.0);

    // 1. Intermediate commentary AssistantMessage uses a compact non-overlapping footer row
    //    below its text (shorter than the final reply's full footer) with zero vertical shift
    //    on hover and zero overlap with the message body.
    let (_, comm_md_y, _, comm_md_h) = rect_of(&rt, "md/a-commentary").expect("commentary text");
    let (_, comm_meta_y, _, comm_meta_h) =
        rect_of(&rt, "asst-meta/a-commentary").expect("commentary footer");
    let (_, final_md_y, _, final_md_h) = rect_of(&rt, "md/a-final").expect("final text");
    let (_, final_meta_y, _, final_meta_h) =
        rect_of(&rt, "asst-meta/a-final").expect("final footer");
    assert!(
        comm_meta_y >= comm_md_y + comm_md_h - 0.5,
        "commentary hover bar must sit below text (meta_y={comm_meta_y}, md_bottom={})",
        comm_md_y + comm_md_h
    );
    assert!(
        final_meta_y >= final_md_y + final_md_h - 0.5,
        "final hover bar must sit below text (meta_y={final_meta_y}, md_bottom={})",
        final_md_y + final_md_h
    );
    assert!(
        comm_meta_h <= final_meta_h,
        "intermediate commentary footer ({comm_meta_h}) should not exceed final footer ({final_meta_h})"
    );
    let (_, final_y_before) = rt
        .find("item/a-final")
        .expect("final assistant message rendered");
    rt.update(|s, _| s.hovered_timeline_item = Some("a-commentary".to_owned()));
    rt.frame(0.5 / 60.0);
    let (_, comm_meta_y_hover, _, _) =
        rect_of(&rt, "asst-meta/a-commentary").expect("commentary footer hovered");
    assert!(
        comm_meta_y_hover >= comm_md_y + comm_md_h - 0.5,
        "hovered commentary action bar must never overlap text"
    );
    let (_, final_y_during_hover) = rt
        .find("item/a-final")
        .expect("final assistant message still rendered");
    assert!(
        (final_y_before - final_y_during_hover).abs() < 0.5,
        "hovering commentary must not shift content below ({final_y_before} -> {final_y_during_hover})"
    );
    rt.update(|s, _| s.hovered_timeline_item = Some("a-final".to_owned()));
    rt.frame(0.75 / 60.0);
    assert!(
        rt.find("asst-meta/a-final").is_some(),
        "hovering final assistant reply reveals its inline action footer"
    );
    rt.update(|s, _| s.hovered_timeline_item = None);

    // 2. Clicking a thread image opens the expandable lightbox, supports zoom + next/prev + Esc.
    rt.click("msg-att/att-img-1");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("image-lightbox-scrim").is_some());
    assert_eq!(
        rt.state
            .image_lightbox
            .as_ref()
            .map(|lb| lb.cache_key.as_str()),
        Some("att-img-1")
    );
    rt.click("image-lightbox-zoom-in");
    rt.frame(2.0 / 60.0);
    assert!(
        rt.state
            .image_lightbox
            .as_ref()
            .is_some_and(|lb| lb.zoom > 1.0)
    );
    rt.click("image-lightbox-next");
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state
            .image_lightbox
            .as_ref()
            .map(|lb| lb.cache_key.as_str()),
        Some("att-img-2")
    );
    rt.click("image-lightbox-close");
    rt.frame(4.0 / 60.0);
    assert!(rt.state.image_lightbox.is_none());

    // 3. Sidebar right-click native context menu: open, Pin, Snooze submenu, Mark unread, Group, Archive, dismiss.
    let target_tid = rt
        .state
        .lab_active_threads()
        .into_iter()
        .find(|t| !t.is_busy() && !t.is_snoozed())
        .expect("idle active thread")
        .id
        .clone();
    let row_key = format!("thread/{target_tid}");
    let (rx, ry) = rt.find(&row_key).expect("target thread row");
    rt.secondary_down(rx, ry);
    rt.secondary_up(rx, ry);
    rt.frame(5.0 / 60.0);
    assert_eq!(rt.state.sidebar_thread_menu.as_deref(), Some(target_tid.as_str()));
    let ctx_menu = rt.popup_menu().expect("native thread context menu");
    assert!(harness::popup_has_item(ctx_menu, "pin"));
    assert!(harness::popup_has_item(ctx_menu, "settle"));
    assert!(harness::popup_has_item(ctx_menu, "rename"));
    assert!(harness::popup_has_item(ctx_menu, "copy-id"));
    assert!(harness::popup_has_item(ctx_menu, "delete"));
    let snooze_sub = harness::popup_submenu(ctx_menu, "Snooze").expect("Snooze submenu");
    assert!(harness::popup_has_item(snooze_sub, "snooze:1h"));
    assert!(harness::popup_submenu(ctx_menu, "Add to group").is_some());

    // Toggle Pin via native context menu and verify dismissal + state change.
    let was_pinned = rt
        .state
        .thread_by_id(&target_tid)
        .is_some_and(ThreadShell::is_pinned);
    rt.resolve_popup(Some("pin")).unwrap();
    settle_frames(&mut rt, 30);
    assert!(rt.state.sidebar_thread_menu.is_none());
    assert_eq!(
        rt.state
            .thread_by_id(&target_tid)
            .is_some_and(ThreadShell::is_pinned),
        !was_pinned
    );

    // Mark unread via native context menu.
    let [x2, y2, w2, h2] = harness::info(&rt, &row_key).rect;
    rt.secondary_down(x2 + w2 * 0.5, y2 + h2 * 0.5);
    rt.secondary_up(x2 + w2 * 0.5, y2 + h2 * 0.5);
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.sidebar_thread_menu.as_deref(), Some(target_tid.as_str()));
    rt.resolve_popup(Some("mark-unread")).unwrap();
    rt.frame(9.0 / 60.0);
    assert!(rt.state.thread_completed_unseen.contains(&target_tid));

    // 4. Centered Electron New-Thread Hero Canvas: project picker, no-project, worktree, base branch, access toggle.
    rt.click("new-thread-btn");
    rt.frame(10.0 / 60.0);
    assert!(rt.find("new-thread-hero").is_some());
    assert!(rt.find("draft-hero-project-trigger").is_some());
    let draft_id = rt.state.selected_thread.clone().expect("draft thread");

    // Open native project picker menu and switch to No project.
    rt.click("draft-hero-project-trigger");
    rt.frame(11.0 / 60.0);
    assert!(rt.state.draft_hero_project_menu_open);
    let proj_menu = rt.popup_menu().expect("draft hero native project menu");
    assert!(harness::popup_has_item(proj_menu, "no-project"));
    rt.resolve_popup(Some("no-project")).unwrap();
    rt.frame(12.0 / 60.0);
    assert!(!rt.state.draft_hero_project_menu_open);
    assert!(rt.state.is_draft_thread_no_project(&draft_id));
    assert!(rt.find("draft-hero-choose-project-btn").is_some());
    assert!(rt.find("draft-hero-worktree-toggle").is_none());

    // Switch back to a real project -> worktree toggle & base branch reappear.
    let first_proj_id = rt.state.projects[0].id.clone();
    rt.update(|s, _| s.set_draft_thread_project(Some(first_proj_id.clone())));
    rt.frame(13.0 / 60.0);
    assert!(!rt.state.is_draft_thread_no_project(&draft_id));
    assert!(rt.find("draft-hero-worktree-toggle").is_some());
    let wt_before = rt.state.draft_thread_uses_worktree(&draft_id);
    rt.click("draft-hero-worktree-toggle");
    rt.frame(14.0 / 60.0);
    assert_eq!(rt.state.draft_thread_uses_worktree(&draft_id), !wt_before);

    // Toggle Full access <-> Supervised.
    let mode_before = rt
        .state
        .active_thread()
        .map(|t| t.runtime_mode.clone())
        .unwrap_or_default();
    rt.click("draft-hero-runtime-toggle");
    rt.frame(15.0 / 60.0);
    let mode_after = rt
        .state
        .active_thread()
        .map(|t| t.runtime_mode.clone())
        .unwrap_or_default();
    assert_ne!(mode_before, mode_after);

    // Sending first prompt transitions seamlessly out of hero canvas into normal timeline!
    rt.update(|s, _| {
        write(s, "Build the feature");
        s.submit_composer();
    });
    rt.frame(16.0 / 60.0);
    assert!(!rt.state.is_active_thread_draft_hero());
    assert!(rt.find("new-thread-hero").is_none());

    // 5. PR detail header link itself opens GitHub (`pr-view-open-github`) with no separate right button.
    let sample_pr = ResolvedThreadPr {
        project_id: first_proj_id,
        host: Some("github.com".to_owned()),
        repository: "t3tools/t3code".to_owned(),
        number: 3819,
        url: "https://github.com/t3tools/t3code/pull/3819".to_owned(),
        state: Some("open".to_owned()),
        is_draft: false,
        title: Some("Sample PR".to_owned()),
        base_branch: Some("main".to_owned()),
        head_branch: Some("feat/sample".to_owned()),
        checks_state: None,
        review_decision: None,
        mergeability: None,
        rebase_required: None,
        additions: Some(10),
        deletions: Some(2),
    };
    rt.update(|s, _| s.open_thread_pr(Some(draft_id.clone()), sample_pr));
    rt.frame(17.0 / 60.0);
    let (link_x, _) = rt
        .find("pr-view-open-github")
        .expect("whole PR header link should be clickable");
    let (refresh_x, _) = rt
        .find("pr-view-refresh")
        .expect("refresh icon should remain on the right");
    assert!(
        link_x < refresh_x - 80.0,
        "PR header link ({link_x}) sits on the left of the header bar, not as a separate button right next to refresh ({refresh_x})"
    );

    // 6. HTML Artifact error/retry + memo invalidation when HTML arrives after initial render.
    rt.update(|s, _| {
        s.close_right_panel();
        s.timelines.entry(draft_id.clone()).or_default().push(
            TimelineItem::HtmlArtifact {
                id: "item-html-err".to_owned(),
                attachment_id: "att-html-big".to_owned(),
                title: "Rust client: before and after".to_owned(),
                height: 320.0,
            },
        );
        s.prefetch_thread_media(&draft_id);
    });
    rt.frame(18.0 / 60.0);
    assert!(rt.find("html-webview/att-html-big").is_some());
    assert!(rt.find("html-open/att-html-big").is_none());

    rt.update(|s, _| {
        s.apply_event(ClientEvent::AssetHtmlFailed {
            attachment_id: "att-html-big".to_owned(),
            error: "HTTP 502".to_owned(),
        });
    });
    rt.frame(19.0 / 60.0);
    assert!(
        rt.find("html-retry/att-html-big").is_some(),
        "failed HTML artifact must show Retry instead of hanging on Loading"
    );

    rt.update(|s, _| {
        s.apply_event(ClientEvent::AssetHtmlLoaded {
            attachment_id: "att-html-big".to_owned(),
            html: "<!doctype html><html><body><h1>Before & After</h1></body></html>"
                .to_owned(),
        });
    });
    rt.frame(20.0 / 60.0);
    assert!(
        rt.find("html-open/att-html-big").is_some(),
        "memoized turn must update when AssetHtmlLoaded arrives"
    );
    assert!(rt.find("html-retry/att-html-big").is_none());
}

#[test]
fn protocol_perf_and_electron_features_3_and_4_parity() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();

    // 1. Dock badge count tracks unfocused attention/unseen threads and clears when focused.
    let active_tid = state.selected_thread.clone().expect("active thread");
    let base_badge = state.dock_badge_count();
    state.threads.push(ThreadShell {
        status: "error".to_owned(),
        last_error: Some("Needs user action".into()),
        updated_at: "2026-12-20T12:00:00Z".to_owned(),
        ..test_thread("thr-badge-attn", "proj-t3code", "Needs approval")
    });
    state.window_focused = true;
    state.sync_dock_badge();
    assert_eq!(state.last_applied_dock_badge, None);

    state.handle_window_focus(false);
    assert_eq!(state.last_applied_dock_badge, Some(base_badge + 1));

    // A focused pop-out window suppresses the Dock badge too.
    state.focused_popout_windows.insert(active_tid.clone());
    state.sync_dock_badge();
    assert_eq!(state.last_applied_dock_badge, None);
    state.focused_popout_windows.clear();
    state.sync_dock_badge();
    assert_eq!(state.last_applied_dock_badge, Some(base_badge + 1));
    state.handle_window_focus(true);
    assert_eq!(state.last_applied_dock_badge, None);

    // 2. Native drag-out path validation: local loopback passes safe files, rejects `..` traversal,
    //    and refuses direct local paths when connected over an SSH tunnel (using promised bytes instead).
    let tmp_root = std::env::temp_dir().join(format!("r3-drag-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(tmp_root.join("src")).unwrap();
    let sample_file = tmp_root.join("src/lib.rs");
    std::fs::write(&sample_file, "pub fn hello() {}\n").unwrap();

    if let Some(proj) = state.projects.first_mut() {
        proj.workspace_root = tmp_root.display().to_string();
    }
    if let Some(thr) = state.active_thread_mut() {
        thr.worktree_path = None;
    }
    state.connection = connected_state();
    assert!(state.local_drag_file_path("src/lib.rs").is_some());
    assert!(state.local_drag_file_path("../etc/passwd").is_none());
    assert!(state.local_drag_file_path("/etc/passwd").is_none());
    assert!(state.drag_item_for_workspace_file("src/lib.rs").is_some());

    // Over SSH tunnel, local path resolution MUST be disabled even though base_url is 127.0.0.1.
    state.active_ssh_tunnel = Some(crate::ssh::ActiveSshTunnelInfo {
        destination: "alice@gpu-box".to_owned(),
        ssh_port: Some(22),
        local_port: 54321,
        remote_port: 3773,
        forwards: vec![crate::ssh::SshPortForwardInfo {
            local_port: 54322,
            remote_port: 5173,
        }],
    });
    assert!(state.local_drag_file_path("src/lib.rs").is_none());
    state.selected_file = Some("src/lib.rs".to_owned());
    state.selected_file_contents = std::rc::Rc::from("pub fn hello() {}\n");
    assert!(
        state.drag_item_for_workspace_file("src/lib.rs").is_some(),
        "remote loaded files should still support drag-out via promised bytes"
    );
    let _ = std::fs::remove_dir_all(&tmp_root);

    // 3. Idle thread snapshot cache stores off-screen threads and refuses stale sequence downgrades.
    let newer_detail = crate::protocol::ThreadDetailSnapshot {
        snapshot_sequence: 20,
        projection: crate::protocol::ThreadProjection {
            thread: crate::protocol::ThreadRecord {
                id: "thr-badge-attn".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let older_detail = crate::protocol::ThreadDetailSnapshot {
        snapshot_sequence: 10,
        projection: crate::protocol::ThreadProjection {
            thread: crate::protocol::ThreadRecord {
                id: "thr-badge-attn".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let env_id = state.environment.environment_id.clone();
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: env_id.clone(),
        thread_id: "thr-badge-attn".to_owned(),
        page: std::sync::Arc::new(crate::protocol::CachedThreadPage::from_detail(&newer_detail)),
    });
    assert_eq!(
        state
            .cached_thread_pages
            .get("thr-badge-attn")
            .map(|d| d.snapshot_sequence),
        Some(20)
    );
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: env_id,
        thread_id: "thr-badge-attn".to_owned(),
        page: std::sync::Arc::new(crate::protocol::CachedThreadPage::from_detail(&older_detail)),
    });
    assert_eq!(
        state
            .cached_thread_pages
            .get("thr-badge-attn")
            .map(|d| d.snapshot_sequence),
        Some(20),
        "older idle snapshot must never overwrite newer cached snapshot"
    );

    // 4. SSH tab UI, active tunnel/forwards, masked password prompt, HostPressure inspector row,
    //    and Hold-to-Quit Settings selector all render cleanly under RUNE_VERIFY_MEMO=1.
    state.discovered_ssh_hosts.push(crate::ssh::DiscoveredSshHost {
        alias: "gpu-box".to_owned(),
        host_name: Some("10.0.0.42".to_owned()),
        user: Some("alice".to_owned()),
        port: Some(2222),
        identity_file: None,
        source: "config",
    });
    state.pending_ssh_password_prompt = Some(crate::app::SshPasswordPromptState {
        target: crate::ssh::SshTunnelTarget {
            host: "gpu-box".to_owned(),
            user: Some("alice".to_owned()),
            ssh_port: Some(2222),
            remote_port: 3773,
        },
        destination: "alice@gpu-box".to_owned(),
        prompt: "Enter SSH password for alice@gpu-box".to_owned(),
        auth_mode: crate::client::AuthMode::BearerToken,
        credential: String::new(),
        expected_environment_id: None,
    });
    state.host_pressure = Some(crate::protocol::HostPressure {
        memory: "elevated".to_owned(),
        cpu: "none".to_owned(),
        io: "none".to_owned(),
        disk: "none".to_owned(),
        disk_free_bytes: None,
        heaviest_agents: Vec::new(),
        severe_since: None,
    });
    state.connect_tab = ConnectModalTab::Ssh;
    state.active_modal = ActiveModal::Connect;

    let mut rt = mount(state);
    assert!(rt.find("ssh-active-tunnel-card").is_some());
    assert!(rt.find("ssh-fwd-5173").is_some());
    assert!(rt.find("ssh-password-callout").is_some());
    assert!(rt.find("ssh-discovered-0").is_some());
    assert!(rt.find("connect-ssh-submit").is_some());

    // Render Settings General tab with Quit Confirmation mode selector.
    rt.update(|s, _| {
        s.active_modal = ActiveModal::Settings;
        s.settings_tab = SettingsTab::General;
    });
    rt.frame(1.0 / 60.0);
    rt.click("settings-quit-direct");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.persisted.quit_confirmation_mode, crate::storage::QuitConfirmationMode::Direct);

    // 5. Connect modal hides Connect button for the already-connected machine, keeps it for others.
    rt.update(|s, _| {
        s.environment.environment_id = "env-mac-studio".to_owned();
        s.connection = ConnectionState::Connected {
            base_url: "https://relay.example.com".to_owned(),
            ws_live: true,
        };
        s.persisted.cloud_account = Some(crate::t3_connect::PersistedCloudAccount {
            email: "dev@example.com".to_owned(),
            client_token: "tok".to_owned(),
            session_id: "sess".to_owned(),
            account_id: "user".to_owned(),
        });
        s.cloud_environments = vec![
            crate::t3_connect::RelayEnvironmentRecord {
                environment_id: "env-mac-studio".to_owned(),
                label: "Mac Studio".to_owned(),
                endpoint: crate::t3_connect::RelayManagedEndpoint {
                    http_base_url: "https://studio.t3coderelay.com".to_owned(),
                    ws_base_url: "wss://studio.t3coderelay.com".to_owned(),
                    provider_kind: "relay".to_owned(),
                },
                linked_at: "2026-12-20T00:00:00Z".to_owned(),
                live_status: Some("online".to_owned()),
            },
            crate::t3_connect::RelayEnvironmentRecord {
                environment_id: "env-other".to_owned(),
                label: "Linux Box".to_owned(),
                endpoint: crate::t3_connect::RelayManagedEndpoint {
                    http_base_url: "https://linux.t3coderelay.com".to_owned(),
                    ws_base_url: "wss://linux.t3coderelay.com".to_owned(),
                    provider_kind: "relay".to_owned(),
                },
                linked_at: "2026-12-20T00:00:00Z".to_owned(),
                live_status: Some("online".to_owned()),
            },
        ];
        s.connect_tab = ConnectModalTab::T3Connect;
        s.active_modal = ActiveModal::Connect;
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.find("cloud-connect-0").is_none(),
        "already-connected T3 Connect machine must not show a Connect button"
    );
    assert!(
        rt.find("cloud-connect-1").is_some(),
        "other linked T3 Connect machines should still show a Connect button"
    );

    // 6. Working timer advances clock_now_secs and schedules a smooth next-second wake when busy.
    rt.update(|s, tx| {
        s.active_modal = ActiveModal::None;
        let now = crate::protocol::epoch_secs_now();
        s.last_working_tick_sec = now - 2;
        s.threads.push(ThreadShell {
            status: "running".to_owned(),
            latest_run_started_at: Some(crate::protocol::iso8601_utc_from_epoch_secs(now - 5).into()),
            updated_at: crate::protocol::iso8601_utc_from_epoch_secs(now - 5),
            ..test_thread("thr-smooth-timer", "proj-t3code", "Smooth timer")
        });
        assert!(s.poll_working_timers(tx));
        assert!(s.clock_now_secs() >= now);
    });
}

fn entry(path: &str, kind: &str) -> ProjectEntry {
    ProjectEntry { path: path.to_owned(), kind: kind.into(), ignored: None }
}

fn tree_rows(tree: &WorkspaceTree) -> Vec<&str> {
    (0..tree.model.visible_len()).filter_map(|row| tree.model.visible_id(row)).collect()
}

#[test]
fn file_tree_fills_in_folders_as_their_listings_arrive() {
    let mut tree = WorkspaceTree::default();
    tree.show("/w");
    tree.set_loading("");
    assert_eq!(tree.root_note(), Some(FolderNote::Loading));
    tree.listing_loaded(
        "/w",
        "",
        vec![
            entry("file10.txt", "file"),
            entry("src", "directory"),
            entry("file2.txt", "file"),
            entry("empty", "directory"),
            // A server without folder listings sends the whole workspace.
            entry("src/main.rs", "file"),
        ],
    );
    assert_eq!(tree.root_note(), None);
    assert_eq!(tree_rows(&tree), ["empty", "src", "file2.txt", "file10.txt"]);

    let note = |tree: &WorkspaceTree, dir: &str| tree.model.get(dir).and_then(|n| n.note);
    tree.set_open("src", true);
    tree.set_loading("src");
    assert_eq!(note(&tree, "src"), Some(FolderNote::Loading));
    tree.listing_failed("/w", "src");
    assert_eq!(note(&tree, "src"), Some(FolderNote::Failed));
    tree.set_loading("src");
    tree.listing_loaded(
        "/w",
        "src",
        vec![entry("src/main.rs", "file"), entry("src/ui", "directory")],
    );
    assert_eq!(note(&tree, "src"), None);
    assert_eq!(
        tree_rows(&tree),
        ["empty", "src", "src/ui", "src/main.rs", "file2.txt", "file10.txt"]
    );

    tree.set_open("empty", true);
    tree.listing_loaded("/w", "empty", Vec::new());
    assert_eq!(note(&tree, "empty"), Some(FolderNote::Empty));
    tree.set_open("empty", false);
    assert_eq!(note(&tree, "empty"), None, "a closed folder says nothing");
}

#[test]
fn file_tree_refresh_keeps_open_folders_and_forgets_removed_ones() {
    let mut tree = WorkspaceTree::default();
    tree.show("/w");
    tree.listing_loaded("/w", "", vec![entry("a", "directory"), entry("b", "directory")]);
    tree.set_open("a", true);
    tree.listing_loaded("/w", "a", vec![entry("a/in", "directory"), entry("a/x.rs", "file")]);
    tree.set_open("a/in", true);
    tree.listing_loaded("/w", "a/in", vec![entry("a/in/y.rs", "file")]);
    tree.model.select("a/x.rs");
    assert_eq!(tree.visible_folders(), ["", "a", "a/in"]);

    tree.listing_loaded("/w", "", vec![entry("a", "directory"), entry("c.md", "file")]);
    assert_eq!(tree_rows(&tree), ["a", "a/in", "a/in/y.rs", "a/x.rs", "c.md"]);
    assert!(tree.model.is_selected("a/x.rs"));

    // Another workspace's late answer changes nothing.
    tree.listing_loaded("/other", "", vec![entry("z", "file")]);
    tree.listing_failed("/other", "");
    assert_eq!(tree_rows(&tree), ["a", "a/in", "a/in/y.rs", "a/x.rs", "c.md"]);

    tree.set_open("a", false);
    assert_eq!(tree.visible_folders(), [""], "folders inside a closed one are not read again");
    tree.listing_loaded("/w", "", vec![entry("c.md", "file")]);
    tree.listing_loaded("/w", "", vec![entry("a", "directory"), entry("c.md", "file")]);
    assert!(!tree.is_listed("a") && !tree.is_listed("a/in"), "a removed folder starts over");

    tree.show("/other");
    assert!(tree.model.is_empty());
}

#[test]
fn files_panel_opens_folders_and_files_by_click_and_keyboard() {
    let mut state = AppState::new_with_fixtures();
    state.open_right_panel_files();
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    // The composer takes focus as the app opens; let that settle first.
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            s.apply_pending_layout_effects(tx);
        });
    }
    let src = "apps/desktop-rune/src";
    assert!(rt.find("files-tree-pane").is_none(), "a narrow panel leaves its width to the code");
    rt.click("files-tree-toggle");
    // The tree scrolls to the open file as it appears.
    settle_frames(&mut rt, 5);
    assert!(rt.state.file_tree.model.is_selected(&format!("{src}/main.rs")));
    assert!(!tree_rows(&rt.state.file_tree).contains(&"apps/desktop-rune/src/ui/mod.rs"));

    let press_row = |rt: &mut Runtime<AppState>, name: &str| {
        let pane = rect_of(rt, "files-tree-pane").expect("tree is mounted");
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(name) && e.rect[0] < pane.0 + pane.2)
            .unwrap_or_else(|| panic!("{name} has a row"))
            .rect;
        click_rect(rt, rect);
        rt.frame(1.0 / 60.0);
        rect[3]
    };
    press_row(&mut rt, "ui");
    assert!(tree_rows(&rt.state.file_tree).contains(&"apps/desktop-rune/src/ui/mod.rs"));
    press_row(&mut rt, "mod.rs");
    assert_eq!(rt.state.selected_file.as_deref(), Some("apps/desktop-rune/src/ui/mod.rs"));

    // Down to client.rs, the next visible row, and Return opens it.
    rt.key(KeyEvent::from(Key::Down));
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected_file.as_deref(), Some("apps/desktop-rune/src/client.rs"));

    press_row(&mut rt, "apps");
    assert_eq!(tree_rows(&rt.state.file_tree), ["apps"]);
    // Opening a file from elsewhere unfolds the tree down to it.
    rt.update(|s, tx| {
        s.open_workspace_file("apps/desktop-rune/rune.toml".to_owned());
        s.apply_pending_layout_effects(tx);
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.file_tree.model.is_selected("apps/desktop-rune/rune.toml"));
    assert!(tree_rows(&rt.state.file_tree).contains(&"apps/desktop-rune/rune.toml"));
}

#[test]
fn compact_chat_text_fits_more_and_switches_live() {
    let mut state = AppState::new_with_fixtures();
    state.open_modal(ActiveModal::Settings);
    state.settings_tab = SettingsTab::Customize;
    let mut rt = Runtime::new(state, view, (1360.0, 1600.0), Env::new(true, 1.0));
    let settle = |rt: &mut Runtime<AppState>| settle_frames(rt, 60);
    // Every row of the chat with its size, and how tall they are together.
    let rows = |rt: &Runtime<AppState>| -> Vec<(String, i32)> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| Some((e.key?, e.rect[3].round() as i32)))
            .filter(|(key, _)| key.starts_with("item/"))
            .collect()
    };
    settle(&mut rt);
    assert!(!rt.state.persisted.compact_chat, "Comfortable is the default");
    let comfortable = rows(&rt);
    assert!(comfortable.len() >= 3, "{comfortable:?}");

    rt.click("settings-chat-text-compact");
    settle(&mut rt);
    assert!(rt.state.persisted.compact_chat);
    let compact = rows(&rt);
    assert_eq!(compact.len(), comfortable.len());
    for ((key, small), (_, large)) in compact.iter().zip(&comfortable) {
        assert!(small <= large, "{key}: {small} > {large}");
    }
    let total = |rows: &[(String, i32)]| rows.iter().map(|(_, h)| h).sum::<i32>();
    assert!(
        total(&compact) * 10 <= total(&comfortable) * 9,
        "compact must save a real amount: {compact:?} vs {comfortable:?}"
    );

    rt.click("settings-chat-text-comfortable");
    settle(&mut rt);
    assert_eq!(rows(&rt), comfortable, "switching back restores the same layout");
}

#[test]
fn message_footer_sits_beside_the_bubble() {
    for compact in [true, false] {
        footer_sits_beside_the_bubble(compact);
    }
}

fn footer_sits_beside_the_bubble(compact: bool) {
    let mut state = AppState::new_with_fixtures();
    state.persisted.compact_chat = compact;
    let id = state
        .active_timeline()
        .iter()
        .find_map(|item| match item {
            TimelineItem::UserMessage { id, .. } => Some(id.clone()),
            _ => None,
        })
        .expect("a message from the user");
    let mut rt = Runtime::new(state, view, (1360.0, 1600.0), Env::new(true, 1.0));
    settle_frames(&mut rt, 30);
    let (_, item_y, _, item_h) = rect_of(&rt, &format!("item/{id}")).expect("message row");
    let (_, meta_y, _, meta_h) = rect_of(&rt, &format!("msg-meta/{id}")).expect("footer");
    assert!(meta_y >= item_y && meta_y + meta_h <= item_y + item_h);
    let (x, y) = rt.find(&format!("msg-copy/{id}")).expect("copy button");
    rt.pointer_move(x, y);
    settle_frames(&mut rt, 30);
    rt.click(&format!("msg-copy/{id}"));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.copied_message_id.as_deref(), Some(id.as_str()));
}

#[test]
fn assistant_hover_actions_never_overlap_text_across_modes_and_widths() {
    let long_reply = "Based on the live `stable-public` nodes in `onchain-frankfurt-production` \
        (Prometheus) and AWS (`eu-central-1`) Linux On-Demand rates (`730 hr/mo`): \
        here is the full breakdown of current fleet allocation and monthly cost.";
    let long_commentary = "Checking live Prometheus metrics across `onchain-frankfurt-production` \
        nodes and reconciling instance pricing before producing the final summary table.";

    let make_items = || {
        vec![
            TimelineItem::UserMessage {
                id: "u-hover".to_owned(),
                message_id: "um-hover".to_owned(),
                text: "Summarize the live stable-public fleet pricing and check every node.".to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-30T15:55:00Z".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "a-comm".to_owned(),
                message_id: "am-comm".to_owned(),
                text: long_commentary.to_owned(),
                streaming: false,
                timestamp: "2026-12-30T15:56:00Z".to_owned(),
                meta: None,
            },
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "cmd-hover".to_owned(),
                command: "kubectl get nodes".to_owned(),
                title: Some("Ran kubectl get nodes".to_owned()),
                description: None,
                output: Some("ready".to_owned()),
                running: false,
                output_from: None,
                exit_code: Some(0),
                started_at: Some("2026-12-30T15:56:05Z".to_owned()),
                updated_at: Some("2026-12-30T15:57:00Z".to_owned()),
            })),
            TimelineItem::AssistantMessage {
                id: "a-reply".to_owned(),
                message_id: "am-reply".to_owned(),
                text: long_reply.to_owned(),
                streaming: false,
                timestamp: "2026-12-30T15:57:00Z".to_owned(),
                meta: None,
            },
            TimelineItem::Checkpoint {
                id: "chk-hover".to_owned(),
                checkpoint_id: "chk-1".to_owned(),
                scope_id: "default".to_owned(),
                turn_count: 1,
                files_count: 0,
            },
        ]
    };

    // 1. Main chat across Comfortable & Compact modes and both wide & narrow window widths.
    for (compact, win) in [
        (false, (1360.0, 960.0)),
        (true, (1360.0, 960.0)),
        (false, (680.0, 960.0)),
        (true, (680.0, 960.0)),
    ] {
        let mut state = AppState::new_with_fixtures();
        state.persisted.compact_chat = compact;
        let tid = state.selected_thread.clone().expect("active thread");
        if let Some(thr) = state.threads.iter_mut().find(|t| t.id == tid) {
            thr.status = "completed".to_owned();
        }
        state.timelines.insert(tid, make_items());
        let mut rt = Runtime::new(state, view, win, Env::new(true, 1.0));
        settle_frames(&mut rt, 10);

        // Final reply followed by a Checkpoint must still receive the full footer in Comfortable mode.
        let (_, _, _, comm_h) = rect_of(&rt, "asst-meta/a-comm").expect("comm meta");
        let (_, _, _, reply_h) = rect_of(&rt, "asst-meta/a-reply").expect("reply meta");
        if !compact {
            assert!(
                reply_h > comm_h,
                "final reply before Checkpoint should get full footer ({reply_h} > {comm_h})"
            );
        }

        for id in ["a-comm", "a-reply"] {
            let (item_x, item_y_before, item_w, item_h_before) =
                rect_of(&rt, &format!("item/{id}")).expect("assistant item");
            let (_, chk_y_before, _, _) = rect_of(&rt, "item/chk-hover").expect("checkpoint row");

            rt.update(|s, _| s.hovered_timeline_item = Some(id.to_owned()));
            settle_frames(&mut rt, 4);

            let (_, item_y_hover, _, item_h_hover) =
                rect_of(&rt, &format!("item/{id}")).expect("assistant item hovered");
            let (_, chk_y_hover, _, _) =
                rect_of(&rt, "item/chk-hover").expect("checkpoint row hovered");
            let (_, md_y, _, md_h) =
                rect_of(&rt, &format!("md/{id}")).expect("assistant markdown");
            let (meta_x, meta_y, meta_w, meta_h) =
                rect_of(&rt, &format!("asst-meta/{id}")).expect("assistant meta");

            assert!(
                (item_y_before - item_y_hover).abs() < 0.5
                    && (item_h_before - item_h_hover).abs() < 0.5
                    && (chk_y_before - chk_y_hover).abs() < 0.5,
                "hovering {id} (compact={compact}, win={win:?}) must cause zero layout shift"
            );
            assert!(
                meta_y >= md_y + md_h - 0.5,
                "hover bar for {id} (compact={compact}, win={win:?}) overlaps text: meta_y={meta_y}, md_bottom={}",
                md_y + md_h
            );
            assert!(
                meta_y + meta_h <= item_y_hover + item_h_hover + 0.5,
                "hover bar for {id} extends outside item bounds"
            );
            assert!(
                meta_x >= item_x - 0.5 && meta_x + meta_w <= item_x + item_w + 1.0,
                "hover bar for {id} overflows horizontally: meta=[{meta_x}..{}], item=[{item_x}..{}]",
                meta_x + meta_w,
                item_x + item_w
            );

            rt.click(&format!("asst-copy/{id}"));
            settle_frames(&mut rt, 2);
            assert_eq!(rt.state.copied_message_id.as_deref(), Some(id));
            rt.update(|s, _| {
                s.hovered_timeline_item = None;
                s.copied_message_id = None;
            });
            settle_frames(&mut rt, 2);
        }
    }

    // 2. Slide-Over Sheet (Hub) at narrow/standard width: hover bar sits strictly below text.
    {
        let mut state = AppState::new_with_fixtures();
        state.persisted.compact_chat = true;
        let env_id = state.environment.environment_id.clone();
        let tid = state.selected_thread.clone().expect("active thread");
        state.timelines.insert(tid.clone(), make_items());
        state.switch_tab(WorkspaceTab::Master);
        state.push_master_sheet_thread(env_id, tid);
        let mut rt = Runtime::new(state, view, (920.0, 900.0), Env::new(true, 1.0));
        settle_frames(&mut rt, 10);

        let (item_x, item_y, item_w, item_h) =
            rect_of(&rt, "item/a-reply").expect("sheet assistant item");
        rt.update(|s, _| s.hovered_timeline_item = Some("a-reply".to_owned()));
        settle_frames(&mut rt, 4);
        let (_, item_y_after, _, item_h_after) =
            rect_of(&rt, "item/a-reply").expect("sheet assistant item hovered");
        let (_, md_y, _, md_h) = rect_of(&rt, "md/a-reply").expect("sheet assistant markdown");
        let (meta_x, meta_y, meta_w, _) =
            rect_of(&rt, "asst-meta/a-reply").expect("sheet assistant meta");
        assert!((item_y - item_y_after).abs() < 0.5 && (item_h - item_h_after).abs() < 0.5);
        assert!(
            meta_y >= md_y + md_h - 0.5,
            "sheet hover bar must not overlap text: meta_y={meta_y}, md_bottom={}",
            md_y + md_h
        );
        assert!(meta_x >= item_x - 0.5 && meta_x + meta_w <= item_x + item_w + 1.0);
    }
}

#[test]
fn user_hover_actions_never_overlap_bubble_at_wide_and_narrow_widths() {
    let long_prompt = "Can we check every stable-public node in onchain-frankfurt-production \
        and compare its live Prometheus usage against AWS On-Demand pricing across the fleet?";

    // 1. Wide main chat: meta sits cleanly beside the user bubble without overlapping it.
    {
        let mut state = AppState::new_with_fixtures();
        let tid = state.selected_thread.clone().expect("active thread");
        state.timelines.insert(
            tid,
            vec![TimelineItem::UserMessage {
                id: "u-wide".to_owned(),
                message_id: "um-wide".to_owned(),
                text: long_prompt.to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-30T15:57:00Z".to_owned(),
                automation: None,
            }],
        );
        let mut rt = Runtime::new(state, view, (1360.0, 900.0), Env::new(true, 1.0));
        settle_frames(&mut rt, 10);

        let (item_x, item_y, item_w, item_h) = rect_of(&rt, "item/u-wide").expect("user row");
        rt.update(|s, _| s.hovered_timeline_item = Some("u-wide".to_owned()));
        settle_frames(&mut rt, 4);
        let (_, item_y_hover, _, item_h_hover) =
            rect_of(&rt, "item/u-wide").expect("user row hovered");
        let (meta_x, meta_y, meta_w, meta_h) =
            rect_of(&rt, "msg-meta/u-wide").expect("user meta");
        let (bubble_x, _, _, _) = rect_of(&rt, "user-bubble").expect("user bubble");

        assert!((item_y - item_y_hover).abs() < 0.5 && (item_h - item_h_hover).abs() < 0.5);
        assert!(
            meta_x + meta_w <= bubble_x + 0.5,
            "beside user meta must sit strictly left of bubble: meta_right={}, bubble_x={bubble_x}",
            meta_x + meta_w
        );
        assert!(meta_x >= item_x - 0.5 && meta_x + meta_w <= item_x + item_w + 1.0);
        assert!(meta_y >= item_y_hover - 0.5 && meta_y + meta_h <= item_y_hover + item_h_hover + 0.5);
    }

    // 2. Narrow Side Chat pane (`340px`, `feed_w = 308px`): user meta stacks cleanly below
    //    the bubble so it never covers or crushes the bubble text, and assistant meta sits
    //    strictly below assistant prose without overflowing horizontally.
    {
        let mut state = AppState::new_with_fixtures();
        let parent_thr = state.active_thread().expect("parent shell").clone();
        let side_id = "thr-side-narrow".to_owned();
        let mut side_thr = parent_thr.clone();
        side_thr.id = side_id.clone();
        side_thr.lineage = Some(Box::new(crate::protocol::ThreadLineage::side_chat_of(&parent_thr)));
        side_thr.title = "Narrow side chat".to_owned();
        state.threads.push(side_thr);
        state.timelines.insert(
            side_id.clone(),
            vec![
                TimelineItem::UserMessage {
                    id: "u-narrow".to_owned(),
                    message_id: "um-narrow".to_owned(),
                    text: long_prompt.to_owned(),
                    attachments: Vec::new(),
                    timestamp: "2026-12-30T15:57:00Z".to_owned(),
                    automation: None,
                },
                TimelineItem::AssistantMessage {
                    id: "a-narrow".to_owned(),
                    message_id: "am-narrow".to_owned(),
                    text: "Based on the live `stable-public` nodes in `onchain-frankfurt-production`, \
                        all instances are running within budget."
                        .to_owned(),
                    streaming: false,
                    timestamp: "2026-12-30T15:58:00Z".to_owned(),
                    meta: None,
                },
            ],
        );
        state.inspector.set_width(340.0);
        state.open_side_chat_from_sidebar(&side_id);
        let mut rt = Runtime::new(state, view, (1360.0, 900.0), Env::new(true, 1.0));
        settle_frames(&mut rt, 10);

        let (u_item_x, u_item_y, u_item_w, u_item_h) =
            rect_of(&rt, "item/u-narrow").expect("narrow user row");
        rt.update(|s, _| s.hovered_timeline_item = Some("u-narrow".to_owned()));
        settle_frames(&mut rt, 4);
        let (_, u_item_y_h, _, u_item_h_h) =
            rect_of(&rt, "item/u-narrow").expect("narrow user row hovered");
        let (u_meta_x, u_meta_y, u_meta_w, _) =
            rect_of(&rt, "msg-meta/u-narrow").expect("narrow user meta");
        let (_, u_bubble_y, _, u_bubble_h) = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some("user-bubble"))
            .find(|e| e.rect[0] >= u_item_x - 1.0 && e.rect[0] + e.rect[2] <= u_item_x + u_item_w + 1.0)
            .map(|e| (e.rect[0], e.rect[1], e.rect[2], e.rect[3]))
            .expect("narrow user bubble");

        assert!((u_item_y - u_item_y_h).abs() < 0.5 && (u_item_h - u_item_h_h).abs() < 0.5);
        assert!(
            u_meta_y >= u_bubble_y + u_bubble_h - 0.5,
            "narrow user meta must stack strictly below bubble: meta_y={u_meta_y}, bubble_bottom={}",
            u_bubble_y + u_bubble_h
        );
        assert!(u_meta_x >= u_item_x - 0.5 && u_meta_x + u_meta_w <= u_item_x + u_item_w + 1.0);
        rt.click("msg-copy/u-narrow");
        settle_frames(&mut rt, 2);
        assert_eq!(rt.state.copied_message_id.as_deref(), Some("u-narrow"));

        let (a_item_x, a_item_y, a_item_w, a_item_h) =
            rect_of(&rt, "item/a-narrow").expect("narrow assistant row");
        rt.update(|s, _| s.hovered_timeline_item = Some("a-narrow".to_owned()));
        settle_frames(&mut rt, 4);
        let (_, a_item_y_h, _, a_item_h_h) =
            rect_of(&rt, "item/a-narrow").expect("narrow assistant row hovered");
        let (_, a_md_y, _, a_md_h) = rect_of(&rt, "md/a-narrow").expect("narrow assistant md");
        let (a_meta_x, a_meta_y, a_meta_w, _) =
            rect_of(&rt, "asst-meta/a-narrow").expect("narrow assistant meta");
        assert!((a_item_y - a_item_y_h).abs() < 0.5 && (a_item_h - a_item_h_h).abs() < 0.5);
        assert!(
            a_meta_y >= a_md_y + a_md_h - 0.5,
            "narrow assistant meta must sit below text: meta_y={a_meta_y}, md_bottom={}",
            a_md_y + a_md_h
        );
        assert!(a_meta_x >= a_item_x - 0.5 && a_meta_x + a_meta_w <= a_item_x + a_item_w + 1.0);
    }
}

#[test]
fn holding_quit_fills_the_bar_without_rebuilding_the_window() {
    let (keys, rx) = std::sync::mpsc::channel();
    let mut state = AppState::new_with_fixtures();
    state.set_quit_keys(rx);
    let mut rt = Runtime::new(state, view, (1320.0, 820.0), Env::new(true, 1.0));
    rt.check_live_only(false);
    let shown = |rt: &Runtime<AppState>| harness::shows(rt, "quit-hold-overlay");
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    rt.frame(0.0);

    keys.send((QuitKey::Down, t)).unwrap();
    rt.update_if(|s, tx| s.poll_quit_hold(t, true, tx));
    rt.frame(1.0 / 60.0);
    assert!(shown(&rt));

    let built = rt.stats.commits;
    for ms in (8..1200).step_by(8) {
        rt.update_if(|s, tx| s.poll_quit_hold(at(ms), true, tx));
        rt.frame(1.0 / 120.0);
        let fill = rt.state.quit_progress.fill.get();
        assert!((fill - ms as f32 / 1200.0).abs() < 1e-3, "{ms} ms: {fill}");
    }
    assert_eq!(rt.stats.commits, built, "filling the bar must not rebuild the view");

    // Held long enough: the window goes now, the app once the key is up.
    rt.update(|s, _| assert!(matches!(s.step_quit_hold(at(1200), true), QuitStep::Hide(_))));
    rt.frame(1.0 / 60.0);
    assert!(!shown(&rt));
    keys.send((QuitKey::Up, at(1300))).unwrap();
    rt.update(|s, _| assert_eq!(s.step_quit_hold(at(1300), false), QuitStep::Quit));
}

#[test]
fn tapping_quit_shows_the_hint_then_puts_it_away() {
    let (keys, rx) = std::sync::mpsc::channel();
    let mut state = AppState::new_with_fixtures();
    state.set_quit_keys(rx);
    let t = Instant::now();
    let at = |ms: u64| t + Duration::from_millis(ms);
    keys.send((QuitKey::Down, t)).unwrap();
    keys.send((QuitKey::Up, at(90))).unwrap();
    assert!(matches!(state.step_quit_hold(at(100), true), QuitStep::Wait(_)));
    assert!(state.quit_hold.hint_visible());
    assert_eq!(state.quit_progress.fill.get(), 0.0);
    assert_eq!(state.step_quit_hold(at(1700), true), QuitStep::Rest);
    assert!(!state.quit_hold.hint_visible());
}

#[test]
fn parse_markdown_file_link_handles_abs_file_uri_line_ranges_and_rejects_urls() {
    assert_eq!(
        parse_markdown_file_link("/Users/demo/r3/src/ui/timeline/items.rs#L1808-L1823"),
        Some(ParsedFileLink {
            path: "/Users/demo/r3/src/ui/timeline/items.rs".to_owned(),
            start_line: Some(1808),
            end_line: Some(1823),
        })
    );
    assert_eq!(
        parse_markdown_file_link("/abs/path/http.ts:42"),
        Some(ParsedFileLink {
            path: "/abs/path/http.ts".to_owned(),
            start_line: Some(42),
            end_line: None,
        })
    );
    assert_eq!(
        parse_markdown_file_link("/abs/path/http.ts:42:9"),
        Some(ParsedFileLink {
            path: "/abs/path/http.ts".to_owned(),
            start_line: Some(42),
            end_line: None,
        })
    );
    assert_eq!(
        parse_markdown_file_link("/abs/path/items.rs:10-25"),
        Some(ParsedFileLink {
            path: "/abs/path/items.rs".to_owned(),
            start_line: Some(10),
            end_line: Some(25),
        })
    );
    assert_eq!(
        parse_markdown_file_link("file:///Users/demo/my%20repo/src/lib.rs#L12-L19"),
        Some(ParsedFileLink {
            path: "/Users/demo/my repo/src/lib.rs".to_owned(),
            start_line: Some(12),
            end_line: Some(19),
        })
    );
    assert_eq!(
        parse_markdown_file_link("file://localhost/tmp/notes.md#L5"),
        Some(ParsedFileLink {
            path: "/tmp/notes.md".to_owned(),
            start_line: Some(5),
            end_line: None,
        })
    );
    assert_eq!(
        parse_markdown_file_link("./src/app/mod.rs:88"),
        Some(ParsedFileLink {
            path: "src/app/mod.rs".to_owned(),
            start_line: Some(88),
            end_line: None,
        })
    );
    assert_eq!(
        parse_markdown_file_link("~/r3/AGENTS.md"),
        Some(ParsedFileLink {
            path: "~/r3/AGENTS.md".to_owned(),
            start_line: None,
            end_line: None,
        })
    );
    assert_eq!(parse_markdown_file_link("https://github.com/org/repo/pull/1"), None);
    assert_eq!(parse_markdown_file_link("http://localhost:3773/foo.rs"), None);
    assert_eq!(parse_markdown_file_link("mailto:dev@example.com"), None);
    assert_eq!(parse_markdown_file_link("t3://thread/123"), None);
    assert_eq!(parse_markdown_file_link("conversation://abc"), None);
    assert_eq!(parse_markdown_file_link("#heading-anchor"), None);
    assert_eq!(parse_markdown_file_link("plainword"), None);
}

#[test]
fn clicking_markdown_file_link_opens_files_panel_highlights_lines_and_scrolls() {
    let mut state = AppState::new_with_fixtures();
    state.close_right_panel();
    let sample_lines = (1..=120)
        .map(|i| format!("let line_{i} = {i};"))
        .collect::<Vec<_>>()
        .join("\n");
    state
        .demo_file_contents
        .insert("src/ui/timeline/items.rs".to_owned(), sample_lines);
    let cwd = state.active_workspace_cwd().expect("demo workspace cwd");
    let link = format!("{cwd}/src/ui/timeline/items.rs#L60-L65");

    let mut rt = mount(state);
    assert!(!rt.state.is_right_panel_open());

    rt.update(|s, tx| s.handle_markdown_link_tx(&link, tx));
    for i in 1..4 {
        rt.update(|s, tx| {
            s.apply_pending_layout_effects(tx);
        });
        rt.frame(i as f64 / 60.0);
    }

    assert!(rt.state.is_right_panel_open(), "file link must open right panel");
    assert_eq!(
        rt.state.active_right_panel_surface().map(|s| &s.kind),
        Some(&RightPanelSurfaceKind::Files)
    );
    assert_eq!(
        rt.state.selected_file.as_deref(),
        Some("src/ui/timeline/items.rs")
    );
    assert_eq!(rt.state.selected_file_highlight_lines, Some((59, 64)));
    let scroll_y = rt
        .scroll_offset_f64("file-code-scroll")
        .map(|(_, y)| y)
        .unwrap_or(0.0);
    assert!(
        scroll_y > 400.0,
        "file viewer must scroll to highlighted line 60, got scroll_y={scroll_y}"
    );

    // Failed remote read must clear loading state and show an inline error instead of hanging.
    rt.update(|s, _| {
        s.selected_file = Some("src/missing.rs".to_owned());
        s.selected_file_loading = true;
        s.apply_event(ClientEvent::ProjectFileLoadFailed {
            cwd: s.selected_file_cwd.clone().unwrap(),
            relative_path: "src/missing.rs".to_owned(),
            error: "ENOENT: no such file".to_owned(),
        });
    });
    rt.frame(4.0 / 60.0);
    assert!(!rt.state.selected_file_loading);
    assert_eq!(
        rt.state.selected_file_error.as_deref(),
        Some("ENOENT: no such file")
    );
    assert!(rt.find("file-code-error").is_some());
}

#[test]
fn thread_hover_intent_prefetch_debounces_and_hydrates_in_flight_click() {
    let mut state = AppState::new_with_fixtures();
    state.connection = connected_state();
    let target_tid = "thr-hover-target".to_owned();
    state.threads.push(ThreadShell {
        updated_at: "2026-12-20T01:00:00Z".to_owned(),
        ..test_thread(&target_tid, "proj-t3code", "Hover prefetch target")
    });
    let mut rt = mount(state);

    // Brief hover (< 150ms) and leave cancels without firing prefetch.
    rt.update(|s, tx| {
        s.on_thread_row_hover(&target_tid, true);
        s.poll_thread_hover_prefetch(1.0, tx);
    });
    assert_eq!(
        rt.state.thread_hover_prefetch_pending.as_deref(),
        Some(target_tid.as_str())
    );
    rt.update(|s, tx| {
        s.poll_thread_hover_prefetch(1.08, tx);
        s.on_thread_row_hover(&target_tid, false);
        s.poll_thread_hover_prefetch(1.25, tx);
    });
    assert!(
        !rt.state.in_flight_idle_prefetches.contains(&target_tid),
        "leaving row before 150ms must cancel hover prefetch"
    );

    // Dwelling >= 150ms triggers prefetch.
    rt.update(|s, tx| {
        s.on_thread_row_hover(&target_tid, true);
        s.poll_thread_hover_prefetch(2.0, tx);
        s.poll_thread_hover_prefetch(2.16, tx);
    });
    assert!(
        rt.state.in_flight_idle_prefetches.contains(&target_tid),
        "150ms hover dwell must enqueue HTTP bounded prefetch"
    );

    // User clicks into the thread WHILE the hover prefetch is still in flight.
    rt.update(|s, _| s.select_thread(target_tid.clone()));
    assert!(rt.state.loading_threads.contains(&target_tid));

    // When the in-flight prefetch lands, it immediately hydrates the active timeline, clears
    // loading_threads, restores deduped checkpoint/subagent bodies, and records thread_sequences.
    let mut detail = crate::protocol::ThreadDetailSnapshot {
        snapshot_sequence: 77,
        projection: crate::protocol::ThreadProjection {
            visible_turn_items: vec![
                crate::protocol::ProjectedTurnItem {
                    source_item_id: "u-hover-1".to_owned(),
                    item: serde_json::json!({
                        "id": "u-hover-1",
                        "type": "user_message",
                        "status": "completed",
                        "messageId": "m-hover-1",
                        "text": "",
                        "textOmitted": true,
                        "updatedAt": "2026-12-20T01:00:00Z"
                    }),
                },
                crate::protocol::ProjectedTurnItem {
                    source_item_id: "cp-hover-1".to_owned(),
                    item: serde_json::json!({
                        "id": "cp-hover-1",
                        "type": "checkpoint",
                        "checkpointId": "cp-1",
                        "scopeId": "default",
                        "turnCount": 1,
                        "files": [],
                        "filesOmitted": true
                    }),
                },
                crate::protocol::ProjectedTurnItem {
                    source_item_id: "sa-hover-1".to_owned(),
                    item: serde_json::json!({
                        "id": "sa-hover-1",
                        "type": "subagent",
                        "subagentId": "sa-1",
                        "status": "completed",
                        "prompt": "",
                        "promptOmitted": true,
                        "result": null,
                        "resultOmitted": true
                    }),
                },
            ],
            messages: vec![crate::protocol::ConversationMessage {
                id: "m-hover-1".to_owned(),
                role: "user".to_owned(),
                text: "Hydrated from deduped message record".to_owned(),
                ..Default::default()
            }],
            checkpoints: vec![serde_json::json!({
                "id": "cp-1",
                "files": [{ "path": "src/main.rs", "kind": "modified", "additions": 3, "deletions": 1 }]
            })],
            subagents: vec![serde_json::json!({
                "id": "sa-1",
                "prompt": "Audit transport",
                "result": "All clear"
            })],
            ..Default::default()
        },
        history_cursor: Some("cur-77".to_owned()),
        has_more_history: true,
        turn_items_omit_local_visible: true,
    };
    detail.projection.restore_deduped_bodies();

    rt.update(|s, _| {
        let env_id = s.environment.environment_id.clone();
        s.apply_event(ClientEvent::IdleThreadSnapshotCached {
            environment_id: env_id,
            thread_id: target_tid.clone(),
            page: std::sync::Arc::new(crate::protocol::CachedThreadPage::from_detail(&detail)),
        });
    });

    assert!(
        !rt.state.loading_threads.contains(&target_tid),
        "in-flight hover prefetch landing must clear active loading state"
    );
    assert_eq!(rt.state.thread_sequences.get(&target_tid), Some(&77));
    assert_eq!(
        rt.state
            .thread_history
            .get(&target_tid)
            .and_then(|h| h.cursor.as_deref()),
        Some("cur-77")
    );
    let items = rt.state.timelines.get(&target_tid).expect("hydrated timeline");
    assert_eq!(items.len(), 3);
    assert!(matches!(
        &items[0],
        TimelineItem::UserMessage { text, .. } if text == "Hydrated from deduped message record"
    ));
    assert!(matches!(
        &items[1],
        TimelineItem::Checkpoint { files_count: 1, .. }
    ));
    assert!(matches!(
        &items[2],
        TimelineItem::Subagent(sub)
            if sub.title == "Audit transport" && sub.summary.as_deref() == Some("All clear")
    ));
}

#[test]
fn settled_shelf_stays_bounded_above_bottom_and_never_crushes_active_list() {
    let mut state = AppState::new_with_fixtures();
    for i in 0..110 {
        state.threads.push(ThreadShell {
            settled_override: Some("settled".into()),
            settled_at: Some(format!("2026-12-{:02}T10:00:00Z", 1 + (i % 20)).into()),
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-10T00:00:00Z".to_owned(),
            ..test_thread(&format!("thr-settled-{i:03}"), "proj-t3code", &format!("Settled thread #{i}"))
        });
    }
    state.settled_shelf_open = true;
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 2.0));
    for i in 0..4 {
        rt.frame(i as f64 / 60.0);
    }

    let (_, sb_y, _, sb_h) = rect_of(&rt, "sidebar").expect("sidebar rect");
    let (_, active_y, _, active_h) = rect_of(&rt, "lab-sidebar-body").expect("active list rect");
    let (_, wrap_y, _, wrap_h) =
        rect_of(&rt, "sidebar-sticky-shelves-wrap").expect("sticky shelves rect");
    let (_, list_y, _, list_h) = rect_of(&rt, "shelf-settled-list").expect("settled list rect");
    let (_, first_row_y, _, first_row_h) =
        rect_of(&rt, "thread/thr-settled-019").expect("first settled row rect");

    assert!(
        active_h >= 300.0,
        "expanding Settled shelf must not crush active thread list (got {active_h}pt at y={active_y})"
    );
    assert!(
        ((wrap_y + wrap_h) - (sb_y + sb_h)).abs() <= 2.0,
        "sticky shelves must end flush with sidebar bottom ({} vs {}) with no empty gap",
        wrap_y + wrap_h,
        sb_y + sb_h
    );
    assert!(
        (220.0..=260.0).contains(&list_h),
        "overflowing Settled shelf must clamp cleanly to bounded height, got {list_h}"
    );
    assert!(
        (first_row_y - list_y).abs() <= 1.0 && (first_row_h - 30.0).abs() <= 1.0,
        "first settled row must align flush at top of shelf without cutoff (row y={first_row_y}, list y={list_y})"
    );
    let max_scroll = rt
        .scroll_max_f64("shelf-settled-list")
        .map(|(_, y)| y)
        .unwrap_or(0.0);
    assert!(
        max_scroll > 400.0,
        "Settled shelf must remain scrollable over its visible page, got max={max_scroll}"
    );
}

#[test]
fn loading_earlier_history_preserves_scroll_for_orphan_tail_and_zero_user_messages() {
    let tid = "thr-ws-backpressure".to_owned();
    let make_tall_turn = |idx: usize, paragraphs: usize| -> Vec<TimelineItem> {
        vec![
            user_msg(&format!("u-{idx}"), &format!("Question #{idx}")),
            assistant_msg(&format!("a-{idx}"), &format!("Answer #{idx}\n\n").repeat(paragraphs)),
        ]
    };

    // Case A: Bounded snapshot starts mid-turn with a tall orphaned assistant reply before UserMessage.
    let mut s_a = AppState::new_with_fixtures();
    s_a.select_thread(tid.clone());
    s_a.close_right_panel();
    let mut items_a = vec![assistant_msg("a-orphan-0", &"Tall orphaned reply block.\n\n".repeat(45))];
    for idx in 10..14 {
        items_a.extend(make_tall_turn(idx, 12));
    }
    s_a.timelines.insert(tid.clone(), items_a);
    s_a.thread_history.insert(
        tid.clone(),
        ThreadHistoryState {
            has_more: true,
            cursor: Some("cur-1".to_owned()),
            loading: false,
            error: None,
            loaded_earlier_pages: 0,
        },
    );
    let mut rt_a = Runtime::new(s_a, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt_a.update(|s, tx| {
        s.apply_pending_layout_effects(tx);
    });
    for i in 0..4 {
        rt_a.frame(i as f64 / 60.0);
    }
    let sk_a = rt_a.state.active_timeline_scroll_key();
    rt_a.update(move |_, tx| tx.scroll_to_instant(&sk_a, 0.0, 0.0));
    for i in 4..8 {
        rt_a.frame(i as f64 / 60.0);
    }
    let orphan_y_before = rect_of(&rt_a, "item/a-orphan-0")
        .expect("orphan visible before prepend")
        .1;
    let mut page_a = Vec::new();
    for idx in 0..10 {
        page_a.extend(make_tall_turn(idx, 15));
    }
    rt_a.update(|s, tx| {
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: page_a,
            run_ids: HashMap::new(),
            next_cursor: None,
            has_more_history: false,
        });
        s.apply_pending_layout_effects(tx);
    });
    for i in 8..16 {
        rt_a.frame(i as f64 / 60.0);
    }
    let orphan_y_after = rect_of(&rt_a, "item/a-orphan-0")
        .expect("orphan must stay visible after prepend")
        .1;
    assert!(
        (orphan_y_after - orphan_y_before).abs() < 4.0,
        "mid-turn orphan shifted from y={orphan_y_before} to y={orphan_y_after}"
    );
    assert!(
        rect_of(&rt_a, "turn/u-0").is_none(),
        "must not jump to top turn/u-0 after prepending earlier turns"
    );

    // Case B: Bounded tail window contains 0 UserMessages (long autonomous run), then earlier
    // history introduces UserMessages (must never flip virtualize_turns or jump to top offset 0).
    let mut s_c = AppState::new_with_fixtures();
    s_c.select_thread(tid.clone());
    s_c.close_right_panel();
    s_c.timelines.insert(
        tid.clone(),
        vec![
            assistant_msg("a-only-1", &"First chunk of long turn.\n\n".repeat(35)),
            assistant_msg("a-only-2", &"Second chunk of long turn.\n\n".repeat(35)),
        ],
    );
    s_c.thread_history.insert(
        tid.clone(),
        ThreadHistoryState {
            has_more: true,
            cursor: Some("cur-1".to_owned()),
            loading: false,
            error: None,
            loaded_earlier_pages: 0,
        },
    );
    let mut rt_c = Runtime::new(s_c, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt_c.update(|s, tx| {
        s.apply_pending_layout_effects(tx);
    });
    for i in 0..4 {
        rt_c.frame(i as f64 / 60.0);
    }
    let sk_c = rt_c.state.active_timeline_scroll_key();
    rt_c.update(move |_, tx| tx.scroll_to_instant(&sk_c, 0.0, 0.0));
    for i in 4..8 {
        rt_c.frame(i as f64 / 60.0);
    }
    let mut page_c = Vec::new();
    for idx in 0..6 {
        page_c.extend(make_tall_turn(idx, 12));
    }
    rt_c.update(|s, tx| {
        s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
            thread_id: tid.clone(),
            items: page_c,
            run_ids: HashMap::new(),
            next_cursor: None,
            has_more_history: false,
        });
        s.apply_pending_layout_effects(tx);
    });
    rt_c.frame(8.0 / 60.0);
    for i in 9..16 {
        rt_c.update(|s, tx| {
            s.apply_pending_layout_effects(tx);
        });
        rt_c.frame(i as f64 / 60.0);
    }
    let sk_c = rt_c.state.active_timeline_scroll_key();
    let off_after = rt_c.scroll_offset_f64(&sk_c).map(|(_, y)| y).unwrap_or(0.0);
    assert!(
        off_after > 1500.0,
        "zero-UserMessage history prepend must NOT jump to top (got offset={off_after})"
    );
    assert!(
        rect_of(&rt_c, "turn/u-0").is_none(),
        "must not jump to top turn/u-0"
    );
    let a1_y = rect_of(&rt_c, "item/a-only-1")
        .expect("a-only-1 must remain visible after orphan adoption")
        .1;
    assert!(
        (40.0..=140.0).contains(&a1_y),
        "a-only-1 should land cleanly near top of viewport, got y={a1_y}"
    );
}

#[test]
fn offline_drop_keeps_workspace_open_shows_offline_bar_and_preserves_cached_cloud_machines() {
    let mut state = AppState::new_with_fixtures();
    state.persisted.cloud_account = Some(crate::t3_connect::PersistedCloudAccount {
        client_token: "ctok".to_owned(),
        session_id: "sess".to_owned(),
        email: "dev@example.com".to_owned(),
        account_id: "acct-1".to_owned(),
    });
    state.environment.environment_id = "env-studio".to_owned();
    state.environment.label = "Demo Workstation".to_owned();
    state.connection = ConnectionState::Connected {
        base_url: "https://prod-studio.t3coderelay.com".to_owned(),
        ws_live: true,
    };
    let studio = crate::t3_connect::RelayEnvironmentRecord {
        environment_id: "env-studio".to_owned(),
        label: "Demo Workstation".to_owned(),
        endpoint: crate::t3_connect::RelayManagedEndpoint {
            http_base_url: "https://prod-studio.t3coderelay.com".to_owned(),
            ws_base_url: "wss://prod-studio.t3coderelay.com".to_owned(),
            provider_kind: "cloudflare_tunnel".to_owned(),
        },
        linked_at: "2026-12-20T00:00:00Z".to_owned(),
        live_status: Some("online".to_owned()),
    };
    state.apply_event(ClientEvent::CloudEnvironmentsLoaded(vec![studio.clone()]));
    assert_eq!(state.persisted.cached_cloud_environments.len(), 1);

    let thread_count_before = state.threads.len();

    // Simulate Wi-Fi dropping: network goes offline, WS pauses, and relay refresh fails.
    state.last_network_online = Some(false);
    state.apply_event(ClientEvent::WsStatus(false));
    state.apply_event(ClientEvent::CloudEnvironmentsLoadFailed(
        "Network error contacting Clerk: nodename nor servname provided".to_owned(),
    ));

    // Must stay Connected (reconnecting), keep all threads open, never force Connect modal,
    // and never wipe the cached cloud environments list.
    assert!(
        matches!(
            state.connection,
            ConnectionState::Connected { ws_live: false, .. }
        ),
        "Wi-Fi drop must keep session in Connected(ws_live: false), got {:?}",
        state.connection
    );
    assert_eq!(state.active_modal, ActiveModal::None);
    assert_eq!(state.threads.len(), thread_count_before);
    assert_eq!(state.cloud_environments.len(), 1);
    assert!(state.cloud_environments_error.is_some());

    let mut rt = mount(state);
    assert!(
        rt.find("banner-offline").is_some(),
        "expected Electron-style offline banner docked above the chat composer"
    );
    assert!(rt.find("banner-offline-disconnect").is_some());
    assert!(rt.find("banner-offline-retry").is_some());
    assert!(
        rt.find("composer-card").is_some(),
        "composer card must remain visible and draftable while offline"
    );

    // Switching to a non-Chat tab without a composer falls back to the floating offline toast
    // with Reconnect + Switch actions (so offline awareness persists everywhere without duplicating
    // on Chat).
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("banner-offline").is_some());
    assert!(rt.find("banner-offline-retry").is_some());
    assert!(rt.find("banner-offline-connect").is_some());

    // Open Connect modal while offline: cached machine stays listed with Retry + warning callout.
    rt.click("banner-offline-connect");
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.active_modal, ActiveModal::Connect);
    assert!(
        rt.find("cloud-env-0").is_some(),
        "cached T3 Connect machine must remain visible while offline"
    );
    assert!(
        rt.find("cloud-envs-error-callout").is_some(),
        "offline relay refresh failure must render warning callout with Retry"
    );
    assert!(rt.find("cloud-retry-refresh-envs").is_some());

    // Also verify cold-start offline transition keeps warm-cached workspace open without slamming Connect modal.
    rt.update(|s, _| {
        s.active_modal = ActiveModal::None;
        s.switch_tab(WorkspaceTab::Chat);
        s.connection = ConnectionState::Connecting("T3 Connect · Demo Workstation".to_owned());
        s.apply_event(ClientEvent::ConnectionOffline {
            label: "Demo Workstation".to_owned(),
            detail: "Network error contacting Clerk".to_owned(),
        });
    });
    rt.frame(3.0 / 60.0);
    assert!(matches!(
        rt.state.connection,
        ConnectionState::Offline { .. }
    ));
    assert_eq!(
        rt.state.active_modal,
        ActiveModal::None,
        "cold-start offline must NOT force open Connect modal over warm-cached workspace"
    );
    assert!(rt.find("banner-offline").is_some());
    assert!(rt.find("composer-card").is_some());
}

#[test]
fn system_offline_docks_electron_banner_above_composer_keeps_drafting_and_handles_actions() {
    let mut state = AppState::new_with_fixtures();
    let (bridge, sent) = crate::client::ServerBridge::recording();
    state.bridge = Some(bridge);
    state.environment.environment_id = "env-mac-studio".to_owned();
    state.environment.label = "Studio Workstation".to_owned();
    state.connected_via_t3_connect = true;
    state.connection = ConnectionState::Connected {
        base_url: "https://mac-studio.t3coderelay.com".to_owned(),
        ws_live: true,
    };

    // 1. OS reports device offline while connected to a remote server -> immediately shows
    //    Electron-style docked amber banner with "<Host> is offline" + "This device is offline".
    let mut offline_net = rune::NetworkStatus::default();
    offline_net.online = false;
    state.handle_network_change(offline_net);
    let copy = state
        .offline_banner_copy()
        .expect("remote server should report offline immediately when device goes offline");
    assert_eq!(copy.title, "Studio Workstation is offline");
    assert_eq!(copy.description.as_deref(), Some("This device is offline"));
    assert!(!copy.reconnecting);
    assert!(state.shows_composer_offline_banner());

    let mut rt = mount_sized(state, 1360.0, 860.0);
    let banner = rect_of(&rt, "banner-offline").expect("docked offline banner mounted");
    let card = rect_of(&rt, "composer-card").expect("composer card stays mounted while offline");
    let disconnect = rect_of(&rt, "banner-offline-disconnect").expect("Disconnect server button");
    let retry = rect_of(&rt, "banner-offline-retry").expect("Reconnect button");

    // Banner is horizontally inset inside composer-card and tucked directly onto its top edge.
    assert!(
        banner.0 > card.0 + 10.0 && banner.0 + banner.2 < card.0 + card.2 - 10.0,
        "offline banner must be horizontally inset inside composer-card: banner={banner:?} card={card:?}"
    );
    assert!(
        banner.1 < card.1 && (banner.1 + banner.3) >= card.1 - 1.0 && (banner.1 + banner.3) <= card.1 + 8.0,
        "offline banner must tuck cleanly onto the top rim of composer-card: banner={banner:?} card={card:?}"
    );
    // Disconnect server sits immediately left of Reconnect on the right side of the banner,
    // and both sit above the composer card's top border so clicks are never intercepted.
    assert!(
        disconnect.0 + disconnect.2 <= retry.0 + 1.0
            && disconnect.1 + disconnect.3 <= card.1 + 0.5
            && retry.1 + retry.3 <= card.1 + 0.5,
        "Disconnect server and Reconnect must stay clear of composer-card: disc={disconnect:?} retry={retry:?} card={card:?}"
    );
    // No duplicate floating toast stack when only the docked offline banner is active.
    assert!(
        rt.find("floating-toast-stack").is_none(),
        "Chat composer offline banner must not duplicate the floating toast"
    );

    // 2. Cold-start ConnectionState::Offline with live bridge still keeps composer visible & draftable
    //    (never replaced by composer-offline), disables sending, and never slams Connect modal.
    rt.update(|s, _| {
        s.connection = ConnectionState::Offline {
            label: "Studio Workstation".to_owned(),
            detail: "network unreachable".to_owned(),
        };
        s.composer = crate::composer_md::new_edit("Draft written while offline");
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-offline").is_none());
    assert!(rt.find("composer-card").is_some());
    assert!(rt.find("banner-offline").is_some());
    assert!(!rt.state.can_send_composer());
    assert!(!rt.state.submit_composer());
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.composer.text, "Draft written while offline");

    // 3. Reconnect button sends WakeProbe without disturbing the draft.
    rt.click("banner-offline-retry");
    rt.frame(2.0 / 60.0);
    assert!(
        sent.try_iter()
            .any(|cmd| matches!(cmd, crate::client::ClientCommand::WakeProbe)),
        "Reconnect must send WakeProbe"
    );
    assert_eq!(rt.state.composer.text, "Draft written while offline");

    // 4. Online network + ws_live: false switches copy to "<Host> is reconnecting" + "Retry now".
    rt.update(|s, _| {
        s.last_network_online = Some(true);
        s.connection = ConnectionState::Connected {
            base_url: "https://mac-studio.t3coderelay.com".to_owned(),
            ws_live: false,
        };
    });
    rt.frame(3.0 / 60.0);
    let reconnecting = rt
        .state
        .offline_banner_copy()
        .expect("ws_live: false should show reconnecting banner");
    assert_eq!(reconnecting.title, "Studio Workstation is reconnecting");
    assert_eq!(reconnecting.description, None);
    assert!(reconnecting.reconnecting);

    // 5. Loopback local server with ws_live: true is NOT falsely marked offline when Wi-Fi drops.
    rt.update(|s, _| {
        s.connected_via_t3_connect = false;
        s.active_ssh_tunnel = None;
        s.connection = ConnectionState::Connected {
            base_url: "http://127.0.0.1:3773".to_owned(),
            ws_live: true,
        };
        let mut offline_net = rune::NetworkStatus::default();
        offline_net.online = false;
        s.handle_network_change(offline_net);
    });
    rt.frame(4.0 / 60.0);
    assert!(!rt.state.is_connection_offline_or_reconnecting());
    assert!(rt.find("banner-offline").is_none());

    // 6. Disconnect server disables a remote catalog server cleanly (clearing draft guard first).
    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("");
        s.connected_via_t3_connect = true;
        s.persisted.environment_catalog.push(crate::storage::CatalogEnvironment {
            environment_id: "env-mac-studio".to_owned(),
            label: "Studio Workstation".to_owned(),
            machine_kind: Some("mac-studio".to_owned()),
            is_local: false,
            enabled: true,
            pinned: false,
            routes: Vec::new(),
        });
        s.connection = ConnectionState::Connected {
            base_url: "https://mac-studio.t3coderelay.com".to_owned(),
            ws_live: false,
        };
    });
    rt.frame(5.0 / 60.0);
    rt.click("banner-offline-disconnect");
    rt.frame(6.0 / 60.0);
    assert!(
        !rt.state
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == "env-mac-studio")
            .expect("catalog entry exists")
            .enabled,
        "Disconnect server must disable the remote catalog environment"
    );
    assert_eq!(rt.state.connection, ConnectionState::Disconnected);
}

#[test]
fn window_focus_and_network_interface_switch_wake_reconnecting_and_offline_servers() {
    let (mut state, sent) = harness::live();
    state.connected_via_t3_connect = true;
    state.connection = ConnectionState::Connected {
        base_url: "https://mac-studio.t3coderelay.com".to_owned(),
        ws_live: false,
    };

    // Add one offline pooled server and one healthy live pooled server.
    let (off_bridge, off_rx) = crate::client::ServerBridge::recording();
    let mut offline_srv =
        crate::app::other_servers::OtherServer::new("env-off".to_owned(), "Offline Box".to_owned());
    offline_srv.reach = crate::app::other_servers::Reach::Offline;
    offline_srv.bridge = Some(off_bridge);
    state.other_servers.list_mut().push(offline_srv);

    let (live_bridge, live_rx) = crate::client::ServerBridge::recording();
    let mut live_srv =
        crate::app::other_servers::OtherServer::new("env-live".to_owned(), "Live Box".to_owned());
    live_srv.reach = crate::app::other_servers::Reach::Live;
    live_srv.bridge = Some(live_bridge);
    state.other_servers.list_mut().push(live_srv);

    // 1. Focusing the window while reconnecting immediately wakes focused + offline pooled servers,
    //    without probing healthy live pooled servers.
    state.handle_window_focus(true);
    assert!(
        sent.try_iter()
            .any(|cmd| matches!(cmd, crate::client::ClientCommand::WakeProbe)),
        "focusing while reconnecting must send WakeProbe to focused bridge"
    );
    assert!(
        off_rx
            .try_iter()
            .any(|cmd| matches!(cmd, crate::client::ClientCommand::WakeProbe)),
        "focusing must wake offline pooled servers"
    );
    assert!(
        live_rx.try_iter().next().is_none(),
        "focusing must not needlessly probe healthy live pooled servers"
    );

    // 2. Switching network interface (Wifi -> Wired) while staying `online: true` must wake
    //    both the focused connection and pooled servers so stale sockets recover immediately.
    state.connection = ConnectionState::Connected {
        base_url: "https://mac-studio.t3coderelay.com".to_owned(),
        ws_live: true,
    };
    state.handle_network_change(rune::NetworkStatus::new(
        true,
        false,
        false,
        rune::NetworkKind::Wifi,
    ));
    // Initial transition from None -> online(Wifi) triggers WakeProbe; drain it.
    let _ = sent.try_iter().count();
    let _ = live_rx.try_iter().count();

    state.handle_network_change(rune::NetworkStatus::new(
        true,
        false,
        false,
        rune::NetworkKind::Wired,
    ));
    assert!(
        sent.try_iter()
            .any(|cmd| matches!(cmd, crate::client::ClientCommand::WakeProbe)),
        "switching Wifi -> Wired while online must trigger WakeProbe"
    );
    assert!(
        live_rx
            .try_iter()
            .any(|cmd| matches!(cmd, crate::client::ClientCommand::WakeProbe)),
        "switching Wifi -> Wired must wake pooled servers too"
    );
}

#[test]
fn t3_connect_empty_tab_allows_direct_connect_and_host_linking() {
    let mut state = AppState::new_with_fixtures();
    state.persisted.cloud_account = Some(crate::t3_connect::PersistedCloudAccount {
        client_token: "ctok".to_owned(),
        session_id: "sess".to_owned(),
        email: "dev@example.com".to_owned(),
        account_id: "acct-1".to_owned(),
    });
    state.cloud_environments.clear();
    state.cloud_environments_error = None;
    state.connect_tab = ConnectModalTab::T3Connect;
    state.active_modal = ActiveModal::Connect;
    state.environment.environment_id = "env-local-1".to_owned();
    state.environment.label = "My MacBook".to_owned();
    state.connection = connected_state();
    state.host_cloud_link_state = Some(crate::t3_connect::HostCloudLinkState {
        linked: false,
        linkable_here: true,
        ..Default::default()
    });

    let mut rt = mount(state);
    assert!(
        rt.find("cloud-enable-current-host").is_some(),
        "empty T3 Connect tab must allow enabling T3 Connect on a linkable active host directly"
    );
    assert!(
        rt.find("cloud-direct-url-input").is_some(),
        "empty T3 Connect tab must provide direct server URL / pairing link input"
    );
    assert!(
        rt.find("cloud-direct-connect-btn").is_some(),
        "empty T3 Connect tab must provide direct Connect button"
    );
    assert!(rt.find("cloud-direct-ssh-btn").is_some());

    // When disconnected with a discovered local server, show one-click Connect to local server directly.
    rt.update(|s, _| {
        s.connection = ConnectionState::Disconnected;
        s.host_cloud_link_state = None;
        s.discovered_local_servers = vec![crate::local_server::DiscoveredLocalServer {
            base_dir: std::path::PathBuf::from("/tmp/t3-local"),
            origin: "http://127.0.0.1:3773".to_owned(),
            pid: 1234,
            environment_id: "env-local-disc".to_owned(),
            label: "MacBook Local".to_owned(),
            server_version: Some("0.1.18".to_owned()),
        }];
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("cloud-attach-local-0").is_some(),
        "empty T3 Connect tab must allow one-click attach to discovered local server"
    );

    // When disconnected with no local server running, offer Start Local Server directly.
    rt.update(|s, _| {
        s.discovered_local_servers.clear();
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.find("cloud-start-local").is_some(),
        "empty T3 Connect tab must allow starting a local server directly"
    );

    // Settings -> Connections also exposes Enable T3 Connect when active host is linkable.
    rt.update(|s, _| {
        s.connection = connected_state();
        s.host_cloud_link_state = Some(crate::t3_connect::HostCloudLinkState {
            linked: false,
            linkable_here: true,
            ..Default::default()
        });
        s.settings_tab = SettingsTab::Connections;
        s.active_modal = ActiveModal::Settings;
    });
    rt.frame(3.0 / 60.0);
    assert!(
        rt.find("settings-enable-t3-connect").is_some(),
        "Settings -> Connections must expose direct Enable T3 Connect button"
    );
}

#[test]
fn floating_toasts_never_push_workspace_content_down() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = mount(state);

    let baseline_pr_y = rt
        .find("pr-page-split")
        .or_else(|| rt.find("pr-hub-workspace"))
        .or_else(|| rt.find("workspace-main"))
        .expect("PR page rendered")
        .1;

    // Show notice toast (like "Started an agent on PR #3782 in the background"):
    // PR page y-coordinate must stay byte-for-byte identical!
    rt.update(|s, _| {
        s.set_notice_banner(
            "Sent follow-up on PR #3796 to \"Rebase & fix perf(worker): cache pinned index metadata, scoped failure bounds, and latency tracking\"",
        );
    });
    rt.frame(1.0 / 60.0);
    let notice_rect = rect_of(&rt, "banner-notice").expect("floating notice toast rendered");
    let after_notice_y = rt
        .find("pr-page-split")
        .or_else(|| rt.find("pr-hub-workspace"))
        .or_else(|| rt.find("workspace-main"))
        .unwrap()
        .1;
    assert!(
        (after_notice_y - baseline_pr_y).abs() < 0.5,
        "floating notice toast must NEVER push view down (before={baseline_pr_y}, after={after_notice_y})"
    );
    assert!(
        notice_rect.1 > 650.0 && notice_rect.0 > 700.0,
        "PR-page toast should float in the bottom-right corner clear of header actions, got rect={notice_rect:?}"
    );
    assert!(
        notice_rect.2 >= 300.0 && notice_rect.3 < 140.0,
        "wrapped floating toast must stay wide and never collapse into a vertical column, got rect={notice_rect:?}"
    );

    // Also test Chat view with offline + error toasts simultaneously: timeline y stays untouched!
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        s.clear_notice_banner();
    });
    rt.frame(2.0 / 60.0);
    let chat_scroll_key = rt.state.active_timeline_scroll_key();
    let baseline_chat_y = rect_of(&rt, &chat_scroll_key)
        .expect("timeline scroll mounted")
        .1;

    rt.update(|s, _| {
        s.connection = ConnectionState::Offline {
            label: "Demo Workstation".to_owned(),
            detail: "offline".to_owned(),
        };
        s.set_error_banner("Network unreachable");
    });
    rt.frame(3.0 / 60.0);
    let after_toasts_chat_y = rect_of(&rt, &chat_scroll_key).unwrap().1;
    assert!(
        (after_toasts_chat_y - baseline_chat_y).abs() < 0.5,
        "offline + error toasts must NEVER shift chat timeline (before={baseline_chat_y}, after={after_toasts_chat_y})"
    );
    assert!(rt.find("banner-offline").is_some());
    let chat_err_rect = rect_of(&rt, "banner-error").expect("error toast mounted");
    let stack_rect = rect_of(&rt, "floating-toast-stack");
    let off_rect = rect_of(&rt, "banner-offline");
    assert!(
        (48.0..200.0).contains(&chat_err_rect.1) && chat_err_rect.0 > 700.0,
        "Chat-page toast should float below the toolbar on the right, clear of the composer, got err={chat_err_rect:?} off={off_rect:?} stack={stack_rect:?} modal={} rp={} tab={:?}",
        rt.state.has_blocking_modal(),
        rt.state.is_right_panel_open(),
        rt.state.active_tab,
    );

    // Dismissing error toast works cleanly from the floating layer.
    rt.click("banner-error-dismiss");
    rt.frame(4.0 / 60.0);
    assert!(rt.find("banner-error").is_none());
}

#[test]
fn pr_page_filters_by_project_author_status_and_search_tokens() {
    let mut state = AppState::new_with_fixtures();
    state.projects.push(crate::protocol::ProjectShell {
        id: "proj-billing".to_owned(),
        title: "billing-api".to_owned(),
        workspace_root: "/Users/demo/src/billing-api".to_owned(),
        ..Default::default()
    });
    state.pr_viewers.insert("github.com".to_owned(), "alice".to_owned());
    state.pull_requests = vec![
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "alice".to_owned(),
                name: None,
            })),
            checks_state: Some("failing".to_owned()),
            labels: vec![crate::protocol::PullRequestLabel {
                name: "bug".to_owned(),
            }],
            ..test_pr("proj-t3code", "acme/t3code", 101, "Fix flaky WS reconnect")
        },
        PullRequestEntry {
            project_title: "billing-api".to_owned(),
            is_draft: true,
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "bob".to_owned(),
                name: None,
            })),
            checks_state: Some("passing".to_owned()),
            viewer_review_requested: true,
            ..test_pr("proj-billing", "acme/billing-api", 202, "Draft invoice ledger")
        },
        PullRequestEntry {
            project_title: "billing-api".to_owned(),
            author: Some(Box::new(crate::protocol::PullRequestActor {
                login: "charlie".to_owned(),
                name: None,
            })),
            checks_state: Some("passing".to_owned()),
            viewer_review_requested: false,
            ..test_pr("proj-billing", "acme/billing-api", 303, "Other teammate PR without review request")
        },
    ]
    .into();
    state.switch_tab(WorkspaceTab::PullRequests);

    let mut rt = mount_sized(state, 1400.0, 900.0);
    assert!(rt.find("pr-proj-chip-btn").is_some(), "visible project filter chip must render");
    assert!(rt.find("pr-author-filter/mine").is_some());
    assert!(rt.find("pr-author-filter/others").is_some());
    assert!(rt.find("pr-row/acme/t3code-101").is_some());
    assert!(rt.find("pr-row/acme/billing-api-202").is_some());
    assert!(rt.find("pr-row/acme/billing-api-303").is_some());

    // 1. Author chips: Mine -> #101; Review -> #202 (review requested); Others -> #202 & #303.
    rt.click("pr-author-filter/mine");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_some());
    assert!(rt.find("pr-row/acme/billing-api-202").is_none());
    assert!(rt.find("pr-row/acme/billing-api-303").is_none());

    rt.click("pr-author-filter/review");
    rt.frame(2.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_none());
    assert!(rt.find("pr-row/acme/billing-api-202").is_some());
    assert!(rt.find("pr-row/acme/billing-api-303").is_none());

    rt.click("pr-author-filter/others");
    rt.frame(2.5 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_none());
    assert!(rt.find("pr-row/acme/billing-api-202").is_some());
    assert!(rt.find("pr-row/acme/billing-api-303").is_some());

    rt.click("pr-author-filter/all");
    rt.frame(3.0 / 60.0);

    // 2. Status filter inside Filters popover: Failing CI shows #101; Drafts shows #202.
    rt.click("pr-proj-chip-btn");
    rt.frame(4.0 / 60.0);
    rt.click("pr-status-filter/checks-failing");
    rt.frame(5.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_some());
    assert!(rt.find("pr-row/acme/billing-api-202").is_none());

    rt.click("pr-status-filter/drafts");
    rt.frame(6.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_none());
    assert!(rt.find("pr-row/acme/billing-api-202").is_some());

    rt.click("pr-status-filter/any");
    rt.click("pr-proj-dropdown-close");
    rt.frame(7.0 / 60.0);

    // 3. Structured search tokens (`author:`, `label:`, `is:draft`, `repo:`):
    rt.update(|s, _| s.pr_search_query = TextEdit::new("author:alice label:bug is:failing"));
    rt.frame(8.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_some());
    assert!(rt.find("pr-row/acme/billing-api-202").is_none());

    rt.update(|s, _| s.pr_search_query = TextEdit::new("is:draft repo:billing"));
    rt.frame(9.0 / 60.0);
    assert!(rt.find("pr-row/acme/t3code-101").is_none());
    assert!(rt.find("pr-row/acme/billing-api-202").is_some());
}

#[test]
fn pr_page_excludes_umbrella_catch_all_project_and_filters_external_prs_by_repo() {
    let mut state = AppState::new_with_fixtures();
    state.projects.push(crate::protocol::ProjectShell {
        id: "proj-home".to_owned(),
        title: "demo".to_owned(),
        workspace_root: "/Users/demo".to_owned(),
        ..Default::default()
    });
    state.projects.push(crate::protocol::ProjectShell {
        id: "proj-payments".to_owned(),
        title: "payments-api".to_owned(),
        workspace_root: "/Users/demo/payments-api".to_owned(),
        ..Default::default()
    });
    state.pull_requests = vec![
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            checks_state: Some("failing".to_owned()),
            ..test_pr("proj-t3code", "t3tools/t3code", 101, "Workspace PR")
        },
        PullRequestEntry {
            project_title: "demo".to_owned(),
            viewer_review_requested: true,
            ..test_pr("proj-home", "acme/payments-api", 519, "Tracked payments-api PR via umbrella")
        },
        PullRequestEntry {
            project_title: "demo".to_owned(),
            viewer_review_requested: true,
            ..test_pr("proj-home", "acme/legacy-svn", 25105, "Untracked external legacy PR")
        },
    ]
    .into();
    state.switch_tab(WorkspaceTab::PullRequests);

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // Open project filter popover: umbrella `proj-home` ("demo") AND untracked external repos
    // (`acme/legacy-svn`) must not appear; only tracked projects (`t3code`, `payments-api`) appear.
    rt.click("pr-proj-chip-btn");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("pr-proj-filter/proj-home").is_none());
    assert!(rt.find("pr-proj-filter/repo:acme/legacy-svn").is_none());
    assert!(rt.find("pr-proj-filter/proj-t3code").is_some());
    assert!(rt.find("pr-proj-filter/proj-payments").is_some());

    // Untracked external PR is excluded from "All projects" too.
    assert!(rt.find("pr-row/acme/legacy-svn-25105").is_none());

    // Filtering by tracked `payments-api` shows only payments-api's PR (even though it arrived under the
    // umbrella project), and its header uses `payments-api #519` (never `demo #519`).
    rt.click("pr-proj-filter/proj-payments");
    rt.frame(2.0 / 60.0);
    rt.click("pr-proj-dropdown-close");
    rt.frame(2.5 / 60.0);
    assert!(rt.find("pr-row/acme/payments-api-519").is_some());
    assert!(rt.find("pr-row/acme/legacy-svn-25105").is_none());
    assert!(rt.find("pr-row/t3tools/t3code-101").is_none());

    rt.click("pr-row/acme/payments-api-519");
    rt.frame(3.0 / 60.0);
    assert!(
        harness::says(&rt, "payments-api #519"),
        "PR detail header must display the repo name instead of the umbrella folder name"
    );
    assert!(
        !harness::says(&rt, "demo #519"),
        "PR detail header must not display the umbrella catch-all folder name"
    );
}

#[test]
fn pr_agent_reuses_and_remembers_same_thread_across_review_rounds() {
    let mut state = AppState::new_with_fixtures();
    state.pr_viewers.insert("github.com".to_owned(), "alice".to_owned());
    let unlinked_pr = PullRequestEntry {
        project_title: "t3code".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "alice".to_owned(),
            name: None,
        })),
        review_decision: Some("changes-requested".to_owned()),
        mergeability: "conflicting".to_owned(),
        head_branch: "fix/retry-backoff".to_owned(),
        base_branch: "main".to_owned(),
        ..test_pr("proj-t3code", "acme/t3code", 777, "Tighten retry backoff")
    };
    state.pull_requests = vec![unlinked_pr.clone()].into();
    state.switch_tab(WorkspaceTab::PullRequests);

    let mut rt = mount_sized(state, 1400.0, 900.0);
    let initial_threads = rt.state.threads.len();

    // Round 1: unlinked PR has no remembered thread yet -> creates ONE new worktree thread and persists memory.
    rt.click("pr-page/agent");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.threads.len(), initial_threads + 1);
    let first_tid = rt.state.selected_thread.clone().expect("created thread selected");
    assert_eq!(
        rt.state
            .persisted
            .pr_thread_memory
            .get("acme/t3code#777")
            .map(String::as_str),
        Some(first_tid.as_str()),
        "first review must persist PR -> thread memory"
    );

    // Suppose the user finishes Round 1 and settles that thread.
    rt.update(|s, _| {
        s.set_thread_settled(&first_tid, true);
        s.switch_tab(WorkspaceTab::PullRequests);
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.state.thread_by_id(&first_tid).unwrap().is_settled(),
        "thread settled after round 1"
    );

    // Round 2a (pure navigation): `Open thread` is available beside the specific blocker action
    // (`Rebase & fix`, never vague `Continue in thread`) and switches with an untouched composer.
    assert!(rt.find("pr-page-open-agent").is_some());
    assert!(rt.find("pr-page/agent").is_some());
    let pr_action_texts: Vec<String> = visible_texts(&rt);
    assert!(
        pr_action_texts.iter().any(|t| t == "Rebase & fix"),
        "PR blocker button should name the concrete action (`Rebase & fix`)"
    );
    assert!(
        !pr_action_texts.iter().any(|t| t == "Continue in thread"),
        "PR header must not use generic `Continue in thread` label"
    );
    rt.update(|s, _| {
        s.composer_drafts.remove(&first_tid);
    });
    rt.click("pr-page-open-agent");
    rt.frame(2.5 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(first_tid.as_str()));
    assert!(
        rt.state.composer.text.is_empty(),
        "Open thread must navigate without prefilling a prompt, got: {}",
        rt.state.composer.text
    );

    // Return to Pull Requests and click the explicit blocker action (`Rebase & fix`).
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(2.8 / 60.0);

    // Round 2b (normal click on blocker action): PR still needs fixing -> reuses the EXACT SAME
    // remembered thread, automatically unsettles it, prefills a concise follow-up prompt without
    // cold-start checkout boilerplate, and creates ZERO new threads!
    assert!(rt.find("pr-page/agent").is_some());
    rt.click("pr-page/agent");
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(first_tid.as_str()),
        "round 2 must reuse the remembered thread instead of opening a new one"
    );
    assert_eq!(
        rt.state.threads.len(),
        initial_threads + 1,
        "round 2 must not spawn a duplicate thread"
    );
    assert!(
        !rt.state.thread_by_id(&first_tid).unwrap().is_settled(),
        "reusing a settled PR thread must automatically unsettle it"
    );
    assert!(rt.state.composer.text.contains("PR #777"));
    assert!(
        !rt.state.composer.text.to_ascii_lowercase().contains("check out branch"),
        "follow-up in existing PR thread must skip cold-start checkout boilerplate: {}",
        rt.state.composer.text
    );

    // Round 3 (background ⌘↩ / Cmd+click): stays on Pull Requests, sends follow-up directly to
    // the SAME thread without spawning a duplicate, and marks it running.
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    rt.frame(4.0 / 60.0);
    let msgs_before = rt
        .state
        .timelines
        .get(&first_tid)
        .map_or(0, |v| v.len());
    rt.update(crate::ui::pr_page::start_agent_in_background);
    rt.frame(5.0 / 60.0);
    assert_eq!(
        rt.state.active_tab,
        WorkspaceTab::PullRequests,
        "background follow-up must keep user on Pull Requests page"
    );
    assert_eq!(
        rt.state.threads.len(),
        initial_threads + 1,
        "background follow-up must reuse the remembered thread, not create a new one"
    );
    assert!(
        rt.state.thread_by_id(&first_tid).unwrap().is_busy(),
        "background follow-up must start running in the remembered thread"
    );
    assert_eq!(
        rt.state.timelines.get(&first_tid).map_or(0, |v| v.len()),
        msgs_before + 1,
        "background follow-up must append the UserMessage to the remembered thread"
    );
    // While running, the top-right action switches to `Open thread` instead of double-sending.
    assert!(rt.find("pr-page-open-agent").is_some());
    assert!(rt.find("pr-page/agent").is_none());

    // Pressing `O` on the Pull Requests view opens the linked thread without prefilling a prompt.
    rt.on_key = Some(handle_key);
    rt.update(|s, _| {
        s.composer = rune::TextEdit::new("");
        s.composer_drafts.remove(&first_tid);
    });
    rt.key(KeyEvent::from(Key::Text("o".into())));
    rt.frame(6.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(first_tid.as_str()),
        "pressing O on PR view must open the PR's linked thread"
    );
    assert!(
        rt.state.composer.text.is_empty(),
        "pressing O on PR view must leave composer untouched"
    );
}

#[test]
fn sidebar_starting_and_queued_runs_stay_working_with_continuous_timer() {
    let mut state = AppState::new_with_fixtures();
    let now = state.clock_now_secs();
    let started_17m_ago = crate::protocol::iso8601_utc_from_epoch_secs(now - 17 * 60 - 15);
    let tid = "thr-rune-port".to_owned();
    if let Some(thr) = state.threads.iter_mut().find(|t| t.id == tid) {
        thr.pinned_at = Some("2026-12-20T00:00:00Z".into());
        thr.status = "starting".to_owned();
        thr.activity_run_status = Some("starting".into());
        thr.activity_run_started_at = Some(started_17m_ago.clone().into());
    }

    let mut rt = mount(state);
    let row_texts: Vec<String> = visible_texts(&rt);
    assert!(
        row_texts.iter().any(|t| t == "Working 17m"),
        "starting run must stay 'Working 17m' matching Electron (got texts: {row_texts:?})"
    );
    assert!(
        !row_texts.iter().any(|t| t.starts_with("Starting")),
        "sidebar must never flicker from Working to Starting"
    );

    // Queued run also renders as Working (never 'Queued'); only `preparing` renders 'Setting up'.
    rt.update(|s, _| {
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == tid) {
            thr.status = "queued".to_owned();
            thr.activity_run_status = Some("queued".into());
        }
    });
    rt.frame(1.0 / 60.0);
    assert!(
        shows_text(&rt, "Working 17m"),
        "queued run must stay 'Working 17m'"
    );

    rt.update(|s, _| {
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == tid) {
            thr.status = "preparing".to_owned();
            thr.activity_run_status = Some("preparing".into());
        }
    });
    rt.frame(2.0 / 60.0);
    assert!(
        shows_text(&rt, "Setting up 17m"),
        "preparing run must show 'Setting up'"
    );
}

#[test]
fn right_panel_narrows_to_sit_beside_the_chat() {
    let mut state = AppState::new_with_fixtures();
    state.open_right_panel_diff();
    let mut rt = Runtime::new(state, view, (1280.0, 820.0), Env::new(true, 1.0));
    settle_frames(&mut rt, 60);
    assert!(rt.find("right-panel-overlay-sheet").is_none(), "the panel docks, it doesn't cover the chat");
    let (panel_x, panel_y, panel_w, panel_h) =
        rect_of(&rt, "right-panel-card").expect("docked panel card");
    let (main_x, main_y, main_w, main_h) = rect_of(&rt, "main-pane").expect("main pane card");
    assert!((340.0..560.0).contains(&panel_w), "narrower than its usual 560: {panel_w}");
    assert!(
        (panel_y - main_y).abs() <= 1.0 && (panel_h - main_h).abs() <= 1.0,
        "docked right panel card must align flush top and bottom with main-pane ({panel_y}..{} vs {main_y}..{})",
        panel_y + panel_h,
        main_y + main_h
    );
    let gutter = panel_x - (main_x + main_w);
    assert!(
        (gutter - 8.0).abs() <= 1.0,
        "docked right panel must keep a clean 8px gutter beside main-pane, got {gutter}"
    );
    let (chat_x, _, chat_w, _) = rect_of(&rt, "timeline-stage").expect("chat");
    assert!(chat_w >= 400.0, "the chat keeps a readable width: {chat_w}");
    assert!(chat_x + chat_w <= panel_x + 1.0, "side by side");
    // The chosen width isn't lost: a wider window gives it back.
    assert_eq!(rt.state.inspector.width(), 560.0);
}

#[test]
fn status_parts_above_the_composer_share_one_box() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("a thread");
    state.apply_event(ClientEvent::ThreadQueuedRunsUpdated {
        thread_id: tid.clone(),
        queued_runs: vec![crate::protocol::QueuedRunItem {
            run_id: "qrun-1".to_owned(),
            message_id: "qmsg-1".to_owned(),
            text: "Run cargo clippy after this".to_owned(),
            attachments: Vec::new(),
            created_at: "2026-12-20T02:00:00Z".to_owned(),
        }],
        active_run_id: Some("run-active-1".to_owned()),
    });
    if let Some(thr) = state.threads.iter_mut().find(|t| t.id == tid) {
        thr.pending_background_tasks = vec![crate::protocol::PendingBackgroundTaskSummary {
            task_id: "bg-1".to_owned(),
            kind: "command".to_owned(),
            description: Some("cargo test --release".to_owned()),
            ..Default::default()
        }];
    }
    let mut rt = mount(state);
    rt.click("activity-toggle");
    // The shared card grows upward as the activity rows appear.
    settle_frames(&mut rt, 30);
    let (bx, by, bw, bh) = rect_of(&rt, "composer-status-stack").expect("one box");
    for part in ["background-work-banner", "queued-runs-strip"] {
        let (x, y, w, h) = rect_of(&rt, part).expect(part);
        assert!(
            x >= bx && y >= by && x + w <= bx + bw + 0.5 && y + h <= by + bh + 0.5,
            "{part} ({x}, {y}, {w}, {h}) should fit the shared box ({bx}, {by}, {bw}, {bh})"
        );
    }
}

#[test]
fn checkpoint_without_file_changes_is_a_quiet_rollback() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("a thread");
    state.timelines.insert(
        tid,
        vec![
            user_msg("u-1", "Explain the reconnect logic"),
            TimelineItem::Checkpoint {
                id: "chk-empty".to_owned(),
                checkpoint_id: "cp-1".to_owned(),
                scope_id: "default".to_owned(),
                turn_count: 1,
                files_count: 0,
            },
            TimelineItem::Checkpoint {
                id: "chk-one".to_owned(),
                checkpoint_id: "cp-2".to_owned(),
                scope_id: "default".to_owned(),
                turn_count: 2,
                files_count: 1,
            },
        ],
    );
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    settle_frames(&mut rt, 10);
    assert!(!shows_text(&rt, "Checkpoint · Turn 1 (0 files)"));
    assert!(shows_text(&rt, "Checkpoint · Turn 2 (1 file)"));
    let (_, _, _, h) = rect_of(&rt, "item/chk-empty").expect("rollback line");
    assert!(h <= 16.5, "no taller than a gap: {h}");
    assert!(rt.find("chk-rb-chk-empty").is_some(), "rollback is still there");
}

#[test]
fn file_viewer_counts_the_lines_it_numbers() {
    let mut state = AppState::new_with_fixtures();
    state.selected_file = Some("src/lib.rs".to_owned());
    state.selected_file_contents = std::rc::Rc::from("fn a() {}\nfn b() {}\n");
    assert_eq!(state.file_view_text().as_ref(), "fn a() {}\nfn b() {}");
    state.open_right_panel_files();
    let mut rt = mount(state);
    assert!(shows_text(&rt, "2 lines"));
    // Editing starts from the file as it is, final newline included.
    rt.update(|s, _| {
        s.selected_file_read_only = false;
        s.start_editing_file();
    });
    assert_eq!(rt.state.file_editor.text, "fn a() {}\nfn b() {}\n");
}

#[test]
fn new_scheduled_task_form_opens_from_its_button() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = mount(state);
    assert!(rt.find("sched-new-form").is_none(), "closed until asked for");
    rt.click("sched-new-btn");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("sched-new-form").is_some());
    rt.update(|s, _| {
        s.new_task.title = TextEdit::new("Nightly lint");
        s.new_task.prompt = TextEdit::new("Run clippy and report warnings");
    });
    rt.click("sched-create-btn");
    rt.frame(2.0 / 60.0);
    assert!(rt.find("sched-new-form").is_none(), "closes once the task is made");
    assert!(rt.state.scheduled_tasks.iter().any(|t| t.title == "Nightly lint"));
}

#[test]
fn review_actions_require_write_access_and_a_confirmed_response() {
    let mut s = AppState::new_with_fixtures();
    let key = crate::client::RuntimeKey {
        thread_id: "thr-ws-backpressure".into(),
        request_id: "req-42".into(),
    };
    s.select_thread(key.thread_id.clone());
    s.connection = ConnectionState::Connected {
        base_url: "https://example.invalid".into(),
        ws_live: true,
    };
    s.auth_session.permissions = Some(vec!["orchestration:read".into()]);
    let mut rt = mount_sized(s, 940.0, 620.0);
    assert!(rt.find("review-request/req-42").is_none());
    assert!(rt.find("approve/req-42").is_none());
    rt.update(|s, _| {
        s.review_approval(key.clone());
        assert_eq!(s.active_modal, ActiveModal::None);
        s.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
        s.review_approval(key.clone());
    });
    harness::settle(&mut rt);
    for name in ["review-command", "approve/req-42", "decline/req-42"] {
        let (x, y, w, h) = rect_of(&rt, name).unwrap();
        assert!(
            x >= 0.0 && x + w <= 940.0 && y >= 48.0 && y + h <= 620.0,
            "{name}"
        );
    }
    let s = &mut rt.state;
    let Some(TimelineItem::ApprovalRequest(req)) = s.pending_request(&key) else {
        panic!("expected command");
    };
    let prompt = req.prompt.clone();
    s.auth_session.permissions = Some(vec![]);
    s.decide_approval("accept", &prompt);
    assert!(s.pending_request(&key).is_some());
    s.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
    s.bridge = Some(ServerBridge::spawn());
    s.decide_approval("accept", &prompt);
    assert!(s.runtime_requests.sending.contains_key(&key));
    assert!(s.pending_request(&key).is_some());
    assert!(s.active_thread().unwrap().pending_runtime_request.is_some());
    s.apply_event(ClientEvent::RuntimeResponseFinished {
        key: key.clone(),
        result: Err("Try again".into()),
    });
    assert!(s.pending_request(&key).is_some());
    assert!(!s.runtime_requests.sending.contains_key(&key));
    s.review_approval(key.clone());
    s.decide_approval("accept", &prompt);
    s.selected_thread = Some("thr-rune-port".into());
    s.apply_event(ClientEvent::RuntimeResponseFinished {
        key: key.clone(),
        result: Ok(()),
    });
    assert!(s.pending_request(&key).is_none());
    assert!(
        s.thread_by_id(&key.thread_id)
            .unwrap()
            .pending_runtime_request
            .is_none()
    );
    assert!(s.error_banner.is_none());
}

#[test]
fn question_form_keeps_each_answer_until_submit_and_retries_with_provider_values() {
    let mut state = AppState::new_with_fixtures();
    let key = crate::client::RuntimeKey {
        thread_id: "thr-ws-backpressure".into(),
        request_id: "survey".into(),
    };
    state.select_thread(key.thread_id.clone());
    let question = TimelineItem::from_turn_item_value(&serde_json::json!({
        "type":"user_input_request", "id":"q", "requestId":"survey", "status":"pending",
        "questions":[
            {"id":"area","question":"Choose a target","allowCustomAnswer":false,
             "options":[{"label":"Desktop","value":"desktop"},{"label":"Web","value":"web"}]},
            {"id":"parts","question":"Which areas?","multiSelect":true,"minSelections":2,"required":true,
             "options":[{"label":"Chat"},{"label":"Files"}]}
        ]
    }), &[]).unwrap();
    state
        .timelines
        .insert(key.thread_id.clone(), vec![question]);
    let mut rt = mount_sized(state, 940.0, 620.0);
    // Single-select Q1 picks "web" and auto-advances to multi-select Q2 ("parts").
    rt.click("composer-qopt/area/1");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("composer-qopt/parts/0").is_some());
    // Selecting only 1 of minSelections=2 must keep submit disabled and not submit.
    rt.click("composer-qopt/parts/0");
    rt.frame(2.0 / 60.0);
    rt.click("composer-ui-submit");
    assert!(rt.state.pending_request(&key).is_some());
    // Go back, switch Q1 to provider value "desktop", then finish Q2.
    rt.click("composer-ui-back");
    rt.frame(3.0 / 60.0);
    rt.click("composer-qopt/area/0");
    rt.frame(4.0 / 60.0);
    rt.click("composer-qopt/parts/1");
    rt.frame(5.0 / 60.0);
    let Some(TimelineItem::UserInputRequest { questions, .. }) = rt.state.pending_request(&key)
    else {
        panic!("selecting a choice cannot submit");
    };
    let answers = rt.state.runtime_requests.answers(&key, questions).unwrap();
    assert_eq!(answers["area"], "desktop");
    assert_eq!(answers["parts"], serde_json::json!(["Chat", "Files"]));
    rt.update(|s, _| {
        s.connection = ConnectionState::Connected {
            base_url: "https://example.invalid".into(),
            ws_live: true,
        };
        s.bridge = Some(ServerBridge::spawn());
    });
    rt.click("composer-ui-submit");
    assert!(rt.state.runtime_requests.sending.contains_key(&key));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished {
            key: key.clone(),
            result: Err("Retry".into()),
        });
    });
    rt.frame(6.0 / 60.0);
    rt.click("composer-ui-submit");
    assert!(rt.state.runtime_requests.sending.contains_key(&key));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished {
            key: key.clone(),
            result: Ok(()),
        });
    });
    rt.frame(7.0 / 60.0);
    assert!(!rt.state.runtime_requests.drafts.contains_key(&key));
    assert!(rt.state.pending_request(&key).is_none());
}

#[test]
fn narrow_draft_and_thread_toolbar_fit_and_share_status() {
    let mut rt = mount_sized(scene("draft-long-project"), 940.0, 620.0);
    let stage = rect_of(&rt, "chat-workspace").unwrap();
    let selector = rect_of(&rt, "draft-hero-project-trigger").unwrap();
    assert!(selector.0 >= stage.0 && selector.0 + selector.2 <= stage.0 + stage.2);
    assert!(selector.1 > rect_of(&rt, "draft-hero-heading").unwrap().1 + 24.0);
    rt.update(|s, _| {
        s.select_thread("thr-ws-backpressure".into());
        let thr = s.active_thread_mut().unwrap();
        thr.pending_runtime_request.as_mut().unwrap().request_kind = Some("user_input".into());
    });
    for (label, kind) in [
        ("Input", Some("command")),
        ("Approval", None),
        ("Failed", None),
    ] {
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| !e.exiting && e.text.as_deref() == Some(label))
                .count(),
            2,
            "{label}"
        );
        rt.update(|s, _| {
            let thr = s.active_thread_mut().unwrap();
            if let Some(kind) = kind {
                thr.pending_runtime_request.as_mut().unwrap().request_kind = Some(kind.into());
            } else {
                thr.pending_runtime_request = None;
                thr.status = "failed".into();
            }
        });
    }
    rt.click("toolbar-files");
    assert!(rt.find("files-workspace").is_some());
    rt.update(|s, _| s.diff_state.set_mode(rune_kit::diff::DiffMode::Split));
    rt.click("toolbar-diff");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("diff-workspace").is_some());
    assert_eq!(
        rt.state.diff_state.mode(),
        rune_kit::diff::DiffMode::Unified
    );
    rt.click("diff-mode-split");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.diff_state.mode(), rune_kit::diff::DiffMode::Split);
    rt.click("diff-mode-unified");
    rt.set_viewport((1600.0, 900.0), 1.0);
    rt.update(|s, _| s.toggle_right_panel_maximized());
    settle_frames(&mut rt, 30);
    assert!(rect_of(&rt, "diff-workspace").unwrap().2 > 720.0);
    assert_eq!(rt.state.diff_state.mode(), rune_kit::diff::DiffMode::Split);
}

#[test]
fn child_review_stays_visible_with_activity_closed_and_opens_the_thread() {
    let mut rt = mount_sized(scene("activity-expanded"), 940.0, 620.0);
    assert!(rt.find("queued-runs-strip").is_some());
    assert!(rt.find("subagent-row/thr-sub-demo").is_some());
    rt.click("activity-toggle");
    assert!(rt.find("activity-details").is_none());
    assert!(rt.find("child-approval-accept/thr-sub-demo").is_none());
    assert!(rt.find("child-approval-open/thr-sub-demo").is_some());
    rt.click("child-approval-open/thr-sub-demo");
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-sub-demo"));
    assert_eq!(
        rt.state
            .active_thread()
            .unwrap()
            .pending_runtime_request
            .as_ref()
            .unwrap()
            .request_id,
        "req-demo"
    );
}

#[test]
fn markdown_images_in_assistant_messages_extract_render_and_open_lightbox() {
    use crate::ui::timeline::{extract_markdown_image_sources, normalize_markdown_image_path};

    // 1. Extraction skips fenced and inline code, handles spaces / file:// / parens.
    let sample = "\
Here are the shots:\n\
\n\
![Side panel beside the chat](/tmp/shots/side-panel.png)\n\
![Request cards](file:///tmp/shots/request%20cards.png \"caption\")\n\
![With spaces](</tmp/shots/with spaces (1).png>)\n\
Inline `![ignored](/tmp/ignored.png)` and fence:\n\
```md\n\
![also ignored](/tmp/fenced.png)\n\
```\n";
    let srcs = extract_markdown_image_sources(sample);
    assert_eq!(
        srcs,
        vec![
            "/tmp/shots/side-panel.png",
            "file:///tmp/shots/request%20cards.png",
            "/tmp/shots/with spaces (1).png",
        ]
    );
    assert_eq!(
        normalize_markdown_image_path("file:///tmp/shots/request%20cards.png").as_deref(),
        Some("/tmp/shots/request cards.png")
    );
    assert_eq!(
        normalize_markdown_image_path("/tmp/shots/side-panel.png?v=2#top").as_deref(),
        Some("/tmp/shots/side-panel.png")
    );
    assert_eq!(
        normalize_markdown_image_path("https://example.com/remote.png"),
        None
    );

    // 2. Rendering: decoded images replace the broken-image placeholder and open the lightbox on click!
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("selected fixture thread");
    let shot_path = "/tmp/shots/side-panel.png";
    let cache_key = AppState::media_preview_key(&tid, shot_path);
    let rgba: Vec<u8> = (0..(120 * 80))
        .flat_map(|_| [40u8, 120u8, 220u8, 255u8])
        .collect();
    let png = rune_codecs::png::encode_rgba8(120, 80, &rgba).expect("encode test PNG");

    state.timelines.insert(
        tid.clone(),
        vec![assistant_msg("msg-img-1", &format!("Look below:\n\n![Side panel beside the chat]({shot_path})\n"))],
    );

    let mut rt = mount(state);
    // Before the image loads, broken placeholder height is small (~16-24pt).
    let before_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "image" && e.label.as_deref() == Some("Side panel beside the chat"))
        .expect("image element rendered")
        .rect;
    assert!(before_rect[3] < 40.0, "unloaded image should show compact placeholder");

    // Feed `AssetImageLoaded`, wait for decode, and re-render — memo must invalidate and draw the real 120x80 image!
    rt.update(|s, _| {
        s.apply_event(ClientEvent::AssetImageLoaded {
            cache_key: cache_key.clone(),
            bytes: png.clone(),
        });
        if let Some(img) = s.attachment_previews.get(&cache_key) {
            let _ = img.wait();
        }
    });
    rt.frame(1.0 / 60.0);
    let after_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.role == "image" && e.label.as_deref() == Some("Side panel beside the chat"))
        .expect("decoded markdown image rendered")
        .rect;
    assert!(
        after_rect[3] >= 70.0,
        "decoded markdown image must render its real picture (height={})",
        after_rect[3]
    );

    // Clicking the rendered markdown image opens the lightbox for that exact asset!
    click_rect(&mut rt, after_rect);
    rt.frame(2.0 / 60.0);
    assert_eq!(
        rt.state.image_lightbox.as_ref().map(|lb| lb.title.as_str()),
        Some("Side panel beside the chat"),
        "clicking a rendered markdown image must open the image lightbox"
    );
}

#[test]
fn sidebar_settle_keeps_group_order_adjacent_selection_and_vlist_stable() {
    let mut state = AppState::new_with_fixtures();
    state.threads.clear();

    let grp_a = crate::protocol::ThreadGroup {
        id: "grp-audit".to_owned(),
        name: "Orders Core Refactoring Audit".to_owned(),
    };
    let grp_b = crate::protocol::ThreadGroup {
        id: "grp-perf".to_owned(),
        name: "Improve Performance by 10x".to_owned(),
    };

    // Group A has a fresh member (24m ago) and an older member (1d ago).
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp_a.clone())),
        created_at: "2026-12-21T07:30:00Z".to_owned(),
        updated_at: "2026-12-21T07:30:00Z".to_owned(),
        ..test_thread("thr-a-recent", "proj-t3code", "Rebase & fix perf(core)")
    });
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp_a)),
        created_at: "2026-12-20T01:00:00Z".to_owned(),
        updated_at: "2026-12-20T01:00:00Z".to_owned(),
        ..test_thread("thr-a-older", "proj-t3code", "Batched cache entry hydration")
    });

    // Group B sits between Group A's recent and older members in timestamp (12h ago).
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp_b.clone())),
        created_at: "2026-12-20T20:00:00Z".to_owned(),
        updated_at: "2026-12-20T20:00:00Z".to_owned(),
        ..test_thread("thr-b-1", "proj-t3code", "Improve Performance by 10x")
    });
    state.threads.push(ThreadShell {
        group: Some(Box::new(grp_b)),
        created_at: "2026-12-20T18:00:00Z".to_owned(),
        updated_at: "2026-12-20T18:00:00Z".to_owned(),
        ..test_thread("thr-b-2", "proj-t3code", "Worker failure and cap pruning")
    });

    // Add enough standalone threads below so the list crosses 20 rows and scrolls cleanly.
    for i in 0..18 {
        state.threads.push(ThreadShell {
            created_at: format!("2026-12-19T{:02}:00:00Z", 23 - i),
            updated_at: format!("2026-12-19T{:02}:00:00Z", 23 - i),
            ..test_thread(&format!("thr-extra-{i:02}"), "proj-t3code", &format!("Standalone thread {i:02}"))
        });
    }

    // 1. Settling the fresh member of Group A must NOT teleport Group A below Group B!
    state.selected_thread = Some("thr-b-1".to_owned());
    let mut rt = mount(state);
    assert!(
        harness::shows(&rt, "sidebar-active-vlist"),
        "Lab sidebar must always render via unified virtual list"
    );

    rt.update(|s, _| s.set_thread_settled("thr-a-recent", true));
    rt.frame(1.0 / 60.0);
    let active_ids: Vec<String> = rt
        .state
        .partition_lab_threads()
        .active
        .into_iter()
        .map(|t| t.id.clone())
        .collect();
    let idx_a = active_ids
        .iter()
        .position(|id| id == "thr-a-older")
        .expect("Group A remaining member still active");
    let idx_b = active_ids
        .iter()
        .position(|id| id == "thr-b-1")
        .expect("Group B still active");
    assert!(
        idx_a < idx_b,
        "settling Group A's recent member must hold Group A ({idx_a}) above Group B ({idx_b})"
    );
    let (_, a_y) = rt.find("thread/thr-a-older").expect("Group A member rendered");
    let (_, b_y) = rt.find("thread/thr-b-1").expect("Group B member rendered");
    assert!(
        a_y < b_y,
        "Group A ({a_y}) must visually stay above Group B ({b_y}) after settling its sibling"
    );

    // 2. Settling the currently selected middle row advances selection to the adjacent neighbor
    //    (NOT back to index 0!).
    rt.update(|s, _| s.select_thread("thr-extra-05".to_owned()));
    rt.frame(2.0 / 60.0);
    rt.update(|s, _| s.set_thread_settled("thr-extra-05", true));
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-extra-06"),
        "settling a middle selected row must advance to the immediately adjacent row, not index 0"
    );
    assert!(
        harness::shows(&rt, "sidebar-active-vlist"),
        "settling across 20 rows must keep sidebar-active-vlist mounted without a subtree swap"
    );
}

#[test]
fn waiting_banner_and_multiline_command_stay_single_line_until_expanded() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("selected thread");
    let huge_script = (0..28)
        .map(|i| format!("echo \"step {i}: building linux/arm64 docker image --build-arg PGO=release\""))
        .collect::<Vec<_>>()
        .join("\n");

    if let Some(thr) = state.threads.iter_mut().find(|t| t.id == tid) {
        thr.status = "idle".to_owned();
        thr.pending_background_tasks = vec![crate::protocol::PendingBackgroundTaskSummary {
            task_id: "bg-docker".to_owned(),
            kind: "command".to_owned(),
            description: Some(huge_script.clone()),
            command: Some(huge_script.clone()),
            item_id: Some("cmd-docker".to_owned()),
            awaited: Some(true),
            ..Default::default()
        }];
    }
    state.timelines.insert(
        tid.clone(),
        vec![
            user_msg("u-wait", "Run docker build"),
            TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                id: "cmd-docker".to_owned(),
                title: None,
                command: huge_script.clone(),
                description: None,
                output: None,
                output_from: None,
                exit_code: Some(0),
                running: false,
                started_at: Some("2026-12-21T08:00:00Z".to_owned()),
                updated_at: Some("2026-12-21T08:02:30Z".to_owned()),
            })),
            assistant_msg("a-wait", "Running two docker buildx tests now."),
        ],
    );
    state.expanded_work_groups.insert("wg-cmd-docker".to_owned());

    let mut rt = mount(state);

    let banner_rect = rect_of(&rt, "thread-activity").expect("Waiting activity bar rendered");
    assert!(
        banner_rect.3 < 48.0,
        "collapsed Waiting banner must be a compact single-line row (got height={})",
        banner_rect.3
    );
    assert!(
        harness::shows(&rt, "activity-toggle"),
        "Waiting banner must show expandable activity toggle"
    );
    assert!(
        harness::shows(&rt, "background-work-stop"),
        "Waiting banner must show Stop action"
    );
    assert!(shows_text(&rt, "Stop thread"));
    assert!(
        !harness::shows(&rt, "activity-details"),
        "Details panel must start collapsed by default"
    );

    let cmd_rect = rect_of(&rt, "item/cmd-docker").expect("CommandExecution row rendered");
    assert!(
        cmd_rect.3 < 42.0,
        "collapsed multiline CommandExecution row must stay single-line (got height={})",
        cmd_rect.3
    );

    // Expanding Details reveals the bounded scrollable details panel with background-work-banner.
    rt.click("activity-toggle");
    harness::settle(&mut rt);
    let details_rect =
        rect_of(&rt, "activity-details").expect("Details panel expanded on click");
    assert!(
        details_rect.3 <= 160.0,
        "expanded Waiting details panel must stay bounded/scrollable (got height={})",
        details_rect.3
    );
    assert!(
        rect_of(&rt, "background-work-banner").is_some(),
        "expanded details must render background-work-banner"
    );
}

#[test]
fn idle_subagents_hidden_from_composer_and_visible_in_inspector() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("selected thread");
    let mut sub1 = state.threads[0].clone();
    sub1.id = "thr-sub-done-1".to_owned();
    sub1.title = "PR Impact Scorer".to_owned();
    sub1.status = "idle".to_owned();
    sub1.pending_runtime_request = None;
    sub1.pending_background_tasks.clear();
    sub1.lineage = Some(Box::new(test_lineage(&tid, "subagent")));
    let mut sub2 = sub1.clone();
    sub2.id = "thr-sub-done-2".to_owned();
    sub2.title = "Conflict Checker".to_owned();
    state.threads.push(sub1);
    state.threads.push(sub2);
    state.open_right_panel_details();

    let mut rt = mount(state);

    assert!(
        !harness::shows(&rt, "thread-activity"),
        "completed/idle subagents must NOT clutter the composer dock"
    );
    assert!(
        harness::shows(&rt, "inspector-subagent/thr-sub-done-1"),
        "historical subagents must stay accessible inside Inspector"
    );

    // When a subagent is actively working, the composer activity strip appears and expands to show it.
    rt.update(|s, _| {
        if let Some(sub) = s.threads.iter_mut().find(|t| t.id == "thr-sub-done-1") {
            sub.status = "running".to_owned();
        }
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("activity-toggle").is_some(),
        "active/running subagents must surface above the composer"
    );
    rt.click("activity-toggle");
    harness::settle(&mut rt);
    assert!(
        harness::shows(&rt, "subagents-strip"),
        "expanding composer activity strip must reveal active subagents"
    );
}

#[test]
fn inline_markdown_pr_link_hover_shows_preview_card() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("selected thread");
    let pr_url = "https://github.com/acme/orders-core-rs/pull/1422";
    state.timelines.insert(
        tid.clone(),
        vec![
            user_msg("u-pr-hover", "Summarize merged PRs"),
            assistant_msg("a-pr-hover", &format!("5 more merged since Dec 18: [#1422]({pr_url})")),
        ],
    );
    state.apply_event(ClientEvent::PullRequestPreviewLoaded {
        key: "acme/orders-core-rs#1422".to_owned(),
        preview: Box::new(crate::protocol::PullRequestPreview {
            project_id: "proj-t3code".to_owned(),
            repository: "acme/orders-core-rs".to_owned(),
            number: 1422,
            title: "fix(codec): enforce strict frame size limits on all batched packets"
                .to_owned(),
            url: pr_url.to_owned(),
            author: Some(crate::protocol::PullRequestActor {
                login: "octocat".to_owned(),
                name: Some("Octo Cat".to_owned()),
            }),
            state: "merged".to_owned(),
            is_draft: false,
            created_at: "2026-12-20T08:00:00Z".to_owned(),
            updated_at: None,
        }),
    });

    let mut rt = mount(state);

    // Simulate hovering the inline PR link and ticking past the 220ms open delay.
    rt.update(|s, tx| {
        s.handle_markdown_link_hover(Some(pr_url), Some([520.0, 420.0, 56.0, 18.0]), tx);
        s.poll_pr_link_hover_card(1.0, tx);
        s.poll_pr_link_hover_card(1.3, tx);
    });
    rt.frame(1.0 / 60.0);

    assert!(
        harness::shows(&rt, "pr-link-hover-body"),
        "hovering an inline GitHub PR link must show the PullRequestLinkPreview card"
    );

    // Leaving the link and ticking past the 160ms close delay dismisses the card cleanly.
    rt.update(|s, tx| {
        s.handle_markdown_link_hover(None, None, tx);
        s.poll_pr_link_hover_card(2.0, tx);
        s.poll_pr_link_hover_card(2.3, tx);
    });
    rt.frame(2.0 / 60.0);
    assert!(
        !harness::shows(&rt, "pr-link-hover-body"),
        "leaving the hovered inline PR link must dismiss the preview card"
    );
}

#[test]
fn conflicting_own_pr_shows_resolve_conflicts_and_hides_approve_and_merge() {
    let mut state = AppState::new_with_fixtures();
    state
        .pr_viewers
        .insert("github.com".to_owned(), "octocat".to_owned());
    let pr = ResolvedThreadPr {
        project_id: "proj-t3code".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/orders-core-rs".to_owned(),
        number: 211,
        url: "https://github.com/acme/orders-core-rs/pull/211".to_owned(),
        state: Some("open".to_owned()),
        is_draft: false,
        title: Some("perf(stream): size buffer limits by queue capacity".to_owned()),
        head_branch: Some("perf/size-buffer-limits".to_owned()),
        base_branch: Some("perf/bounded-stream-queue".to_owned()),
        checks_state: None,
        review_decision: Some("approved".to_owned()),
        mergeability: None,
        rebase_required: None,
        additions: Some(420),
        deletions: Some(64),
    };
    state.open_thread_pr(state.selected_thread.clone(), pr);
    if let Some(view) = state.active_pr_view.as_mut() {
        view.loading = false;
        view.detail = Some(PullRequestDetail {
            project_id: "proj-t3code".to_owned(),
            author: Some(crate::protocol::PullRequestActor {
                login: "octocat".to_owned(),
                name: Some("Octo Cat".to_owned()),
            }),
            mergeability: "conflicting".to_owned(),
            head_branch: "perf/scale-replay-buffer-budget".to_owned(),
            base_branch: "perf/stream-bounded-memory".to_owned(),
            review_decision: Some("approved".to_owned()),
            viewer_permissions: Some(crate::protocol::PullRequestViewerPermissions {
                actions: vec!["merge".to_owned()],
                verdicts: Vec::new(), // Own PR: GitHub forbids self-approval
                comment: Some(true),
                resolve: Some(true),
            }),
            ..test_pr_detail("acme/orders-core-rs", 211, "perf(stream): size buffer limits by queue capacity")
        });
    }

    let mut rt = mount(state);

    assert!(
        rt.find("pr-view-resolve-conflicts").is_some(),
        "conflicting PR must display Resolve conflicts as primary action"
    );
    assert!(
        rt.find("pr-view-approve").is_none(),
        "own PR with empty viewerPermissions.verdicts must NOT show Approve button"
    );
    assert!(
        rt.find("pr-view-merge").is_none(),
        "conflicting PR must replace disabled Merge button with Resolve conflicts"
    );
    assert!(
        rt.find("pr-view-merge-method").is_none(),
        "conflicting PR must hide merge method switcher"
    );

    // PR conversation comments must order newest first (top) to oldest last (bottom).
    rt.update(|s, _| {
        if let Some(view) = s.active_pr_view.as_mut() {
            view.activity = Some(crate::protocol::PullRequestActivity {
                comments: vec![
                    crate::protocol::PullRequestComment {
                        id: "c-oldest".to_owned(),
                        kind: "review".to_owned(),
                        author: Some(crate::protocol::PullRequestActor {
                            login: "monalisa".to_owned(),
                            name: None,
                        }),
                        body: "LGTM yesterday".to_owned(),
                        created_at: "2026-12-20T08:00:00Z".to_owned(),
                        path: None,
                        review_state: Some("dismissed".to_owned()),
                        url: None,
                    },
                    crate::protocol::PullRequestComment {
                        id: "c-middle".to_owned(),
                        kind: "comment".to_owned(),
                        author: Some(crate::protocol::PullRequestActor {
                            login: "octocat".to_owned(),
                            name: None,
                        }),
                        body: "Rebased onto main".to_owned(),
                        created_at: "2026-12-21T08:10:00Z".to_owned(),
                        path: None,
                        review_state: None,
                        url: None,
                    },
                    crate::protocol::PullRequestComment {
                        id: "c-newest".to_owned(),
                        kind: "review".to_owned(),
                        author: Some(crate::protocol::PullRequestActor {
                            login: "monalisa".to_owned(),
                            name: None,
                        }),
                        body: "Re-approved on latest".to_owned(),
                        created_at: "2026-12-21T08:44:00Z".to_owned(),
                        path: None,
                        review_state: Some("approved".to_owned()),
                        url: None,
                    },
                ],
                ..Default::default()
            });
        }
    });
    let ordered_ids: Vec<&str> = crate::ui::pr_detail_view::conversation(
        rt.state.active_pr_view.as_ref().expect("active pr view"),
    )
    .into_iter()
    .map(|c| c.id.as_str())
    .collect();
    assert_eq!(
        ordered_ids,
        vec!["c-newest", "c-middle", "c-oldest"],
        "PR comments must render newest first at top to oldest at bottom"
    );
}

#[test]
fn assistant_citation_protocol_round_trips_electron_wire_format() {
    use crate::protocol::{
        AssistantCitation, UserMessageSegment, assistant_citation_label,
        assistant_citations_to_plain_text, create_assistant_citation,
        format_assistant_citation_href, parse_assistant_citation_href,
        serialize_assistant_citation, split_message_with_citations,
    };

    // Exact Electron wire URL (including `+` query encoding and `.` / `..` segments).
    let href = "t3-citation://v1/env%201/../msg-42?text=Want+me+to+run+that+ablation%3F&start=120&end=149&prefix=d+simplify+the+remaining+code%29.+&suffix=&comment=yes+do+it";
    let parsed = parse_assistant_citation_href(href).expect("must parse Electron citation href");
    assert_eq!(parsed.environment_id, "env 1");
    assert_eq!(parsed.thread_id, "..");
    assert_eq!(parsed.message_id, "msg-42");
    assert_eq!(parsed.text, "Want me to run that ablation?");
    assert_eq!(parsed.start, 120);
    assert_eq!(parsed.end, 149);
    assert_eq!(parsed.prefix, "d simplify the remaining code). ");
    assert_eq!(parsed.suffix, "");
    assert_eq!(parsed.comment.as_deref(), Some("yes do it"));
    assert_eq!(assistant_citation_label(&parsed), "yes do it");

    // Round-trip serialization must remain valid and identical.
    let serialized = serialize_assistant_citation(&parsed);
    assert!(serialized.starts_with("[Assistant quote](t3-citation://v1/"));
    let reparsed = parse_assistant_citation_href(&format_assistant_citation_href(&parsed))
        .expect("serialized href must round-trip");
    assert_eq!(reparsed, parsed);

    // Extracting context from Markdown assistant prose where inline code / bold were rendered out.
    let md_source = "Then **strip out every layer** (`cliff`, `kkt`) and simplify the remaining code).\n\nWant me to run that ablation and show you the exact tradeoff table?";
    let created = create_assistant_citation(
        "env-studio",
        "thread-9",
        "msg-9",
        md_source,
        "Want me to run that ablation and show you the exact tradeoff table?",
    )
    .expect("must create citation from markdown source");
    assert!(
        created.prefix.ends_with("simplify the remaining code). "),
        "prefix should preserve trailing boundary space before quote: {:?}",
        created.prefix
    );
    assert!(created.prefix.encode_utf16().count() <= 32);
    assert!(created.start > 0);
    assert_eq!(
        created.end - created.start,
        created.text.encode_utf16().count()
    );

    // Splitting a user message with embedded citation + extra follow-up text.
    let msg = format!("{serialized}\n\nAlso check memory usage.");
    let segs = split_message_with_citations(&msg);
    assert_eq!(
        segs,
        vec![
            UserMessageSegment::Citation(Box::new(parsed.clone())),
            UserMessageSegment::Text("Also check memory usage.".to_owned()),
        ]
    );
    let plain = assistant_citations_to_plain_text(&msg);
    assert!(plain.contains("Want me to run that ablation?"));
    assert!(plain.contains("Comment: yes do it"));
    assert!(plain.contains("Also check memory usage."));

    // Reject malformed URLs (missing required key, extra key, hash fragment).
    assert!(parse_assistant_citation_href("t3-citation://v1/a/b/c?text=hi").is_none());
    assert!(
        parse_assistant_citation_href(&format!("{href}#frag")).is_none(),
        "hash fragments must be rejected"
    );
    let no_comment = AssistantCitation {
        comment: None,
        ..parsed
    };
    assert_eq!(
        assistant_citation_label(&no_comment),
        "Want me to run that ablation?"
    );
}

#[test]
fn assistant_citation_inline_popover_save_edit_send_and_user_embed() {
    use crate::protocol::{
        TimelineItem, create_assistant_citation, serialize_assistant_citation,
    };

    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("demo thread selected");
    let source_body = "Then strip out every layer and simplify the remaining code). Want me to run that ablation and show you the exact line-count vs. USD tradeoff table before cutting?";
    let excerpt = "Want me to run that ablation and show you the exact line-count vs. USD tradeoff table before cutting?";
    let incoming_cit = create_assistant_citation("env-demo", &tid, "asst-src", source_body, excerpt)
        .expect("create incoming citation")
        .with_comment("yes do it");
    let incoming_wire = serialize_assistant_citation(&incoming_cit);

    state.timelines.insert(
        tid.clone(),
        vec![
            assistant_msg("asst-src", source_body),
            user_msg("usr-cited", &incoming_wire),
        ],
    );

    let mut rt = mount_sized(state, 1320.0, 860.0);

    // 1. Incoming Electron citation renders as nested quote card + comment (not raw `Assistant quote` link).
    assert!(
        rt.find("user-citation-card/usr-cited/0").is_some(),
        "user bubble must render nested citation card"
    );
    assert!(
        rt.find("user-citation-comment/usr-cited/0").is_some(),
        "user bubble must render citation comment text below quote card"
    );
    let rendered_texts: Vec<String> = visible_texts(&rt);
    assert!(
        rendered_texts.iter().any(|t| t.contains("Want me to run that ablation")),
        "rendered quote card must show the quoted excerpt"
    );
    assert!(
        rendered_texts.iter().any(|t| t.contains("yes do it")),
        "rendered citation embed must show the user comment text"
    );
    assert!(
        !rendered_texts.iter().any(|t| t.contains("t3-citation://") || t == "Assistant quote"),
        "rendered user bubble must never expose raw citation URL or bare Assistant quote link"
    );

    // Thread find should match both the quoted excerpt and the comment text.
    rt.state.thread_find_query = TextEdit::new("yes do it");
    let matches = rt.state.thread_find_matches();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].item_id, "usr-cited");
    rt.state.thread_find_query = TextEdit::new("");

    // Clicking the quote card jumps toward the source assistant message.
    rt.click("user-citation-card/usr-cited/0");
    rt.frame(0.0);
    assert!(
        rt.state.timeline_away_from_bottom,
        "clicking citation embed should scroll to the source assistant message"
    );

    // 2. Real mouse drag across the assistant Markdown prose selects text, fires
    // `on_selection_change`, captures marks, and shows the floating `Cite` toolbar directly above!
    let asst_rect = rt
        .elements()
        .into_iter()
        .find(|el| el.text.as_deref().is_some_and(|t| t.contains("Want me to run that ablation")))
        .expect("rendered assistant markdown text element must exist")
        .rect;
    let drag_y = asst_rect[1] + 8.0;
    let drag_x0 = asst_rect[0] + 12.0;
    let drag_x1 = asst_rect[0] + (asst_rect[2] * 0.65).max(120.0);
    rt.pointer_down(drag_x0, drag_y);
    rt.pointer_move(drag_x1, drag_y);
    rt.pointer_up(drag_x1, drag_y);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);

    let dragged = rt
        .state
        .selected_assistant_quote
        .as_ref()
        .expect("real pointer drag across assistant Markdown prose must populate selected_assistant_quote");
    assert!(!dragged.text.is_empty(), "dragged selection text must be non-empty");
    assert!(
        !dragged.marks.is_empty(),
        "dragged selection must capture Rune TextMarks so the quote stays highlighted while commenting"
    );
    assert!(
        rt.find("selection-quote-toolbar").is_some(),
        "floating selection toolbar must appear after dragging assistant prose"
    );
    let (_, tb_y) = rt
        .find("selection-quote-toolbar")
        .expect("toolbar center");
    assert!(
        (tb_y - asst_rect[1]).abs() < 100.0,
        "floating selection toolbar must anchor right beside the selected text, not bottom fallback (tb_y={tb_y}, asst_y={})",
        asst_rect[1]
    );
    assert!(
        rt.find("selection-quote-reply").is_some(),
        "Cite button must appear in selection toolbar"
    );

    rt.click("selection-quote-reply");
    rt.frame(3.0 / 60.0);
    assert!(
        rt.state.citation_editor.is_some(),
        "clicking Cite must open the inline citation comment editor"
    );
    assert!(
        !rt.state.citation_editor.as_ref().unwrap().marks.is_empty(),
        "inline citation editor must preserve TextMarks while open"
    );
    assert!(rt.find("citation-comment-popover").is_some());
    assert!(rt.find("citation-comment-input").is_some());
    assert!(rt.find("citation-comment-save").is_some());
    assert!(rt.find("citation-comment-send").is_some());
    assert!(rt.find("citation-comment-cancel").is_some());
    assert!(rt.find("citation-comment-mic").is_some());

    // 3. Typing a comment and pressing `Enter` saves a citation chip to the composer, and the
    // composer text input aligns flush with the saved chip on the left.
    rt.update(|s, _| {
        s.citation_comment_input = TextEdit::new("yes do it");
        s.citation_comment_input.focused = true;
    });
    rt.frame(4.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(5.0 / 60.0);
    assert!(
        rt.state.citation_editor.is_none(),
        "Enter in citation comment input must save and close the inline comment popover"
    );
    assert_eq!(rt.state.composer_citations.len(), 1);
    assert_eq!(
        rt.state.composer_citations[0].comment.as_deref(),
        Some("yes do it")
    );
    assert!(
        rt.state.can_send_composer(),
        "composer must be sendable when a citation chip is attached even with empty text"
    );
    assert!(
        rt.find("composer-citation/0").is_some(),
        "saved citation chip must render inside the composer"
    );
    let chip_left = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("composer-citation/0"))
        .expect("composer citation chip rect")
        .rect[0];
    let input_left = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("composer-input"))
        .expect("composer input rect")
        .rect[0];
    assert!(
        (chip_left - input_left).abs() <= 1.0,
        "composer text input must align flush with attachment/citation chips (chip_left={chip_left}, input_left={input_left})"
    );

    // 4. Clicking the saved citation chip re-opens the popover for editing; Escape cancels without
    // losing the saved chip; re-opening and pressing `⌘Enter` immediately submits a serialized
    // `t3-citation://v1/...` user message.
    rt.click("composer-citation-edit/0");
    rt.frame(0.0);
    assert!(rt.state.citation_editor.is_some());
    assert_eq!(rt.state.citation_comment_input.text, "yes do it");
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(
        rt.state.citation_editor.is_none(),
        "Escape must cancel the citation comment popover"
    );
    assert_eq!(rt.state.composer_citations.len(), 1);

    rt.click("composer-citation-edit/0");
    rt.frame(0.0);
    rt.update(|s, _| {
        s.citation_comment_input = TextEdit::new("yes do it now");
        s.citation_comment_input.focused = true;
    });
    rt.frame(0.0);
    rt.key(key_ev(Key::Enter, true, false, false));
    rt.frame(0.0);
    assert!(rt.state.citation_editor.is_none());
    assert!(rt.state.composer_citations.is_empty());

    let timeline = rt.state.timelines.get(&tid).expect("thread timeline");
    let last_user_text = timeline
        .iter()
        .rev()
        .find_map(|it| match it {
            TimelineItem::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .expect("submitted citation message must exist in timeline");
    assert!(
        last_user_text.starts_with("[Assistant quote](t3-citation://v1/"),
        "sent citation must use Electron's t3-citation://v1/ wire link: {last_user_text}"
    );
    assert!(
        last_user_text.contains("comment=yes+do+it+now"),
        "sent citation must carry the edited comment query param: {last_user_text}"
    );
}

#[test]
fn custom_answer_is_editable_and_clears_when_resolved_elsewhere() {
    let mut s = AppState::new_with_fixtures();
    let key = crate::client::RuntimeKey {
        thread_id: "thr-ws-backpressure".into(),
        request_id: "input".into(),
    };
    s.select_thread(key.thread_id.clone());
    let mut question = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type":"user_input_request", "id":"question", "requestId":"input", "status":"pending",
            "questions":[{"id":"name","question":"Name?","options":[{"label":"Default"}]}]
        }),
        &[],
    )
    .unwrap();
    s.timelines
        .insert(key.thread_id.clone(), vec![question.clone()]);
    let mut rt = mount_sized(s, 940.0, 620.0);
    rt.click("composer-qinput/input/name");
    rt.paste("  Alternate  ");
    rt.frame(1.0 / 60.0);
    let TimelineItem::UserInputRequest {
        ref mut status,
        ref questions,
        ..
    } = question
    else {
        unreachable!()
    };
    let answers = rt.state.runtime_requests.answers(&key, questions).unwrap();
    assert_eq!(answers["name"], "Alternate");
    *status = "completed".into();
    rt.state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: key.thread_id.clone(),
        item: Box::new(question),
        run_id: None,
    });
    assert!(!rt.state.runtime_requests.drafts.contains_key(&key));
    assert!(
        !rt.state
            .runtime_requests
            .panel_custom_edits
            .contains_key(&(key.clone(), "name".to_owned()))
    );
}

#[test]
fn approval_options_follow_provider_and_session_permissions() {
    let mut s = AppState::new_with_fixtures();
    s.connection = ConnectionState::Connected {
        base_url: "https://example.invalid".into(),
        ws_live: true,
    };
    s.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
    let key = crate::client::RuntimeKey {
        thread_id: "thr-ws-backpressure".into(),
        request_id: "op".into(),
    };
    s.select_thread(key.thread_id.clone());
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "id":"a", "type":"approval_request","requestId":"op","status":"pending",
            "requestKind":"command","prompt":"cargo test",
            "options":[
                {"decision":"accept","label":"Run once","warning":"Runs tests in this checkout"},
                {"decision":"decline","label":"Skip"},
                {"decision":"acceptAlways","label":"Allow in project","scope":"project"}
            ]
        }),
        &[],
    )
    .unwrap();
    s.timelines.insert(key.thread_id.clone(), vec![item]);
    s.review_approval(key.clone());
    let mut rt = mount_sized(s, 940.0, 620.0);
    assert!(rt.find("approve/op").is_some());
    assert!(rt.find("decline/op").is_some());
    assert!(rt.find("approve-session/op").is_none());
    assert!(rt.find("approve-always/op").is_none());
    assert!(
        shows_text(&rt, "Runs tests in this checkout")
    );
    rt.state.decide_approval("acceptForSession", "cargo test");
    assert!(rt.state.pending_request(&key).is_some());
    rt.state.apply_event(ClientEvent::WsStatus(false));
    assert!(!rt.state.can_respond());
}

#[test]
fn subagent_inline_rows_side_pane_hydration_and_live_updates() {
    use crate::protocol::{
        ProjectedSubagent, ThreadLineage, ThreadShell, TimelineItem,
    };
    use crate::ui::timeline::SPINNER_ROTATE_WGSL;

    // 1. Spinner rotation WGSL shader must never contain Rust tokens and must call
    //    `rune_sample_srgb` unconditionally (uniform control flow).
    assert!(!SPINNER_ROTATE_WGSL.contains("\npub "));
    assert!(SPINNER_ROTATE_WGSL.contains("fn fs_main("));
    assert!(SPINNER_ROTATE_WGSL.contains("rune_sample_srgb("));
    assert!(
        !SPINNER_ROTATE_WGSL.contains("if ("),
        "spinner shader must stay branchless before texture sampling"
    );

    // 2. Build a parent thread with 4 consecutive subagents (> INLINE_AGENT_LIMIT = 3).
    //    Notice the child thread `thr-sub-unlisted-1` is NOT in `state.threads` initially
    //    (simulating `omitIdleSubagents=1` / provider-native subagents omitted from shell snapshot).
    let mut state = AppState::new_with_fixtures();
    let parent_id = state.selected_thread.clone().expect("parent selected");
    let make_sub = |idx: usize, child_id: &str, title: &str| {
        TimelineItem::Subagent(Box::new(crate::protocol::SubagentItem {
            id: format!("item-sa-{idx}"),
            subagent_id: Some(format!("sa-{idx}")),
            title: title.to_owned(),
            status: "running".to_owned(),
            driver: Some("antigravity".to_owned()),
            provider_instance_id: None,
            origin: Some("provider_native".to_owned()),
            child_thread_id: Some(child_id.to_owned()),
            progress: Some("Scanning crates".to_owned()),
            summary: None,
            started_at: Some("2026-12-21T15:00:00Z".to_owned()),
            completed_at: None,
            updated_at: Some("2026-12-21T15:05:00Z".to_owned()),
        }))
    };
    state.timelines.insert(
        parent_id.clone(),
        vec![
            user_msg("u-sa", "Run 4 parallel refactorers"),
            make_sub(1, "thr-sub-unlisted-1", "Adapters & Test Harness Refactorer"),
            make_sub(2, "thr-sub-unlisted-2", "Catalog & Registry Refactorer"),
            make_sub(3, "thr-sub-unlisted-3", "Routing & Workers Refactorer"),
            make_sub(4, "thr-sub-unlisted-4", "Core Infra & Stream Refactorer"),
        ],
    );

    let mut rt = mount_sized(state, 1320.0, 820.0);

    // First 3 rows visible inline; 4th collapsed behind `"Show 1 more"`.
    assert!(rt.find("item/item-sa-1").is_some());
    assert!(rt.find("item/item-sa-3").is_some());
    assert!(
        rt.find("item/item-sa-4").is_none(),
        "4th consecutive subagent must start collapsed behind Show N more"
    );
    assert!(
        rt.find("subagents-toggle/agents-item-sa-1").is_some(),
        "Show N more toggle must render when >3 consecutive subagents"
    );

    // Expanding reveals the 4th subagent row.
    rt.click("subagents-toggle/agents-item-sa-1");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("item/item-sa-4").is_some(),
        "clicking Show N more must reveal hidden subagent rows"
    );

    // 3. Clicking an inline subagent opens it in the right-panel SideThreadPane (Electron default).
    rt.click("item/item-sa-1");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.is_right_panel_open());
    assert!(matches!(
        rt.state.active_right_panel_surface().map(|surf| &surf.kind),
        Some(RightPanelSurfaceKind::Subagent { thread_id, .. })
            if thread_id == "thr-sub-unlisted-1"
    ));
    assert!(
        rt.find("subagent-open-main/thr-sub-unlisted-1").is_some(),
        "Subagent pane header must expose Open in main view button"
    );

    // 4. Hydrate the unlisted provider-native subagent via ThreadProjectionMeta + ThreadTimelineLoaded.
    let child_shell = ThreadShell {
        creation_source: Some("provider".into()),
        lineage: Some(Box::new(ThreadLineage { root_thread_id: None, ..test_lineage(&parent_id, "subagent") })),
        status: "running".to_owned(),
        latest_run_started_at: Some("2026-12-21T15:00:00Z".into()),
        ..test_thread("thr-sub-unlisted-1", "", "Adapters & Test Harness Refactorer")
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadProjectionMeta {
            thread_id: "thr-sub-unlisted-1".to_owned(),
            shell: Some(Box::new(child_shell)),
            subagents: Vec::new(),
        });
        s.apply_event(ClientEvent::ThreadTimelineLoaded {
            thread_id: "thr-sub-unlisted-1".to_owned(),
            items: vec![TimelineItem::AssistantMessage {
                id: "sub-msg-1".to_owned(),
                message_id: "sub-msg-1".to_owned(),
                text: "Refactoring test_adapters harness cleanly.".to_owned(),
                streaming: true,
                timestamp: "15:02".to_owned(),
                meta: None,
            }],
            run_ids: std::collections::HashMap::new(),
            history_cursor: None,
            has_more_history: false,
        });
    });
    rt.frame(2.0 / 60.0);

    assert!(
        rt.state.thread_by_id("thr-sub-unlisted-1").is_some(),
        "unlisted subagent shell must hydrate into AppState.threads"
    );
    assert!(
        rt.state.is_thread_effectively_busy("thr-sub-unlisted-1"),
        "provider-native subagent with running root_turn must be effectively busy"
    );
    assert!(
        rt.find("item/sub-msg-1").is_some(),
        "right-panel subagent pane must render hydrated timeline messages instead of opening to nothing"
    );
    assert!(
        harness::says(&rt, "Read-only"),
        "provider-native subagent pane must render read-only bar instead of composer"
    );

    // 5. Live WS `subagent.updated` transitions the subagent to completed and settles the child shell.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSubagentUpdated {
            thread_id: parent_id.clone(),
            subagent: Box::new(ProjectedSubagent {
                id: "sa-1".to_owned(),
                title: Some("Adapters & Test Harness Refactorer".to_owned()),
                status: "completed".to_owned(),
                driver: Some("antigravity".to_owned()),
                origin: Some("provider_native".to_owned()),
                child_thread_id: Some("thr-sub-unlisted-1".to_owned()),
                result: Some("Refactored 12 files cleanly".to_owned()),
                started_at: Some("2026-12-21T15:00:00Z".to_owned()),
                completed_at: Some("2026-12-21T15:06:00Z".to_owned()),
                updated_at: Some("2026-12-21T15:06:00Z".to_owned()),
                ..Default::default()
            }),
        });
    });
    rt.frame(3.0 / 60.0);
    assert!(
        !rt.state.is_thread_effectively_busy("thr-sub-unlisted-1"),
        "subagent.updated=completed must clear running state on the child shell"
    );

    // 6. Clicking `Open in main view` switches the main pane to the subagent thread.
    rt.click("subagent-open-main/thr-sub-unlisted-1");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-sub-unlisted-1"),
        "Open in main view must navigate main timeline to the subagent thread"
    );
}

#[test]
fn sidebar_pinned_section_header_badge_and_filter_trigger() {
    let mut state = AppState::new_with_fixtures();
    let target_id = state
        .threads
        .iter()
        .find(|t| t.is_listed() && !t.is_archived() && !t.is_settled())
        .map(|t| t.id.clone())
        .expect("top-level thread");
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == target_id) {
        t.pinned_at = Some("2026-12-21T10:00:00Z".into());
    }
    state.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
    state.connection = ConnectionState::Connected {
        base_url: "https://example.invalid".into(),
        ws_live: true,
    };

    let mut rt = mount_sized(state, 1280.0, 820.0);

    assert!(
        rt.find("project-scope-trigger").is_some(),
        "sidebar project filter button must be present"
    );
    assert!(
        rt.find("pinned-section-header").is_some(),
        "pinned threads must show an explicit Pinned section header in sidebar"
    );
    let badge_key = format!("pin-badge/{target_id}");
    assert!(
        rt.find(&badge_key).is_some(),
        "pinned thread row must show a prominent clickable pin badge"
    );

    // Clicking the pin badge unpins the thread.
    rt.click(&badge_key);
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.thread_by_id(&target_id).unwrap().is_pinned(),
        "clicking the sidebar pin badge must unpin the thread"
    );

    // An unselected thread with an unseen completion must render an unmistakable green `Done` pill.
    let done_id = rt
        .state
        .threads
        .iter()
        .find(|t| {
            t.is_listed()
                && !t.is_archived()
                && !t.is_settled()
                && !t.is_working_or_waiting()
                && rt.state.selected_thread.as_deref() != Some(t.id.as_str())
        })
        .map(|t| t.id.clone())
        .expect("unselected idle thread");
    rt.update(|s, _| {
        s.thread_completed_unseen.insert(done_id.clone());
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.find(&format!("row-done/{done_id}")).is_some(),
        "unseen completed thread must render its Done pill"
    );
    assert!(
        shows_text(&rt, "Done"),
        "Done pill must display an explicit `Done` label, not only a faint circle icon"
    );
}

#[test]
fn workspace_card_pr_health_colors_and_pr_detail_header_layout() {
    use crate::protocol::{
        PullRequestEntry, ResolvedThreadPr, ThreadPullRequestLink, ThreadPullRequestSnapshot,
    };
    use crate::ui::theme::ICON_ALERT_TRIANGLE;
    use crate::ui::timeline::pr_health_visual;
    use rune_kit::Kit;

    let mut state = AppState::new_with_fixtures();
    let k = Kit::neutral(true);

    let make_pr = |num: u64, st: &str, draft: bool| ResolvedThreadPr {
        project_id: "proj-1".to_owned(),
        host: None,
        repository: "acme/orders-core-rs".to_owned(),
        number: num,
        url: format!("https://github.com/acme/orders-core-rs/pull/{num}"),
        state: Some(st.to_owned()),
        is_draft: draft,
        title: Some(format!("PR #{num}")),
        head_branch: Some(format!("branch-{num}")),
        base_branch: Some("main".to_owned()),
        checks_state: None,
        review_decision: None,
        mergeability: None,
        rebase_required: None,
        additions: Some(10),
        deletions: Some(2),
    };
    let make_link = |num: u64, st: &str| ThreadPullRequestLink {
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some(st.to_owned()),
            title: Some(format!("PR #{num}")),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", num)
    };

    // Populate PR entries with distinct health states to verify semantic color mapping.
    state.pull_requests = vec![
        PullRequestEntry {
            mergeability: "conflicting".to_owned(),
            ..test_pr("", "acme/orders-core-rs", 501, "")
        },
        PullRequestEntry {
            review_decision: Some("changes-requested".to_owned()),
            ..test_pr("", "acme/orders-core-rs", 502, "")
        },
        PullRequestEntry {
            checks_state: Some("failing".to_owned()),
            ..test_pr("", "acme/orders-core-rs", 503, "")
        },
        PullRequestEntry {
            review_decision: Some("review-required".to_owned()),
            ..test_pr("", "acme/orders-core-rs", 504, "")
        },
        PullRequestEntry {
            review_decision: Some("approved".to_owned()),
            mergeability: "mergeable".to_owned(),
            ..test_pr("", "acme/orders-core-rs", 505, "")
        },
    ]
    .into();

    let (ic_conflict, col_conflict, lbl_conflict) =
        pr_health_visual(&state, None, &make_pr(501, "open", false), &k);
    assert!(std::ptr::eq(ic_conflict, &ICON_ALERT_TRIANGLE));
    assert_eq!(col_conflict, k.c.danger.fg);
    assert_eq!(lbl_conflict, "Conflicts");

    let (_, col_cr, lbl_cr) = pr_health_visual(&state, None, &make_pr(502, "open", false), &k);
    assert_eq!(col_cr, k.c.danger.fg);
    assert_eq!(lbl_cr, "Changes requested");

    let (_, col_fail, lbl_fail) = pr_health_visual(&state, None, &make_pr(503, "open", false), &k);
    assert_eq!(col_fail, k.c.danger.fg);
    assert_eq!(lbl_fail, "Checks failing");

    let (_, col_rev, lbl_rev) = pr_health_visual(&state, None, &make_pr(504, "open", false), &k);
    assert_eq!(col_rev, k.c.warning.fg);
    assert_eq!(lbl_rev, "Review needed");

    let (_, col_ok, lbl_ok) = pr_health_visual(&state, None, &make_pr(505, "open", false), &k);
    assert_eq!(col_ok, k.c.success.fg);
    assert_eq!(lbl_ok, "Ready to merge");

    let (_, _, lbl_merged) = pr_health_visual(&state, None, &make_pr(506, "merged", false), &k);
    assert_eq!(lbl_merged, "Merged");

    // Verify PR detail drawer puts the sibling PR switcher on its own row below the top bar
    // and keeps the repo + PR number visible in `pr-view-open-github` without crowding.
    let tid = state.selected_thread.clone().expect("selected thread");
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        t.pull_requests = vec![
            make_link(201, "merged"),
            make_link(202, "closed"),
            make_link(205, "open"),
            make_link(204, "open"),
        ];
    }
    state.open_thread_pr(Some(tid), make_pr(205, "open", false));

    let mut rt = mount_sized(state, 1280.0, 820.0);

    let (_, github_cy) = rt
        .find("pr-view-open-github")
        .expect("PR GitHub header link must remain visible");
    let (_, switcher_cy) = rt
        .find("pr-view-switcher")
        .expect("sibling PR switcher must render for multi-PR threads");
    assert!(
        switcher_cy > github_cy + 12.0,
        "sibling PR switcher (cy={switcher_cy}) must sit cleanly on its own row below top bar (cy={github_cy})"
    );
    // Two texts, so that a long repository name gives way before the number does.
    let in_link = |words: &str| {
        rt.elements()
            .iter()
            .any(|e| e.path.contains("pr-view-open-github") && e.text.as_deref() == Some(words))
    };
    assert!(
        in_link("acme/orders-core-rs") && in_link("#205"),
        "top bar must keep the repo and PR number visible even when sibling PRs exist"
    );

    // Open PRs (205, 204) must appear to the left of older merged/closed PRs (201, 202).
    let (open_cx, _) = rt
        .find("pr-switch/acme/orders-core-rs#205")
        .expect("open PR pill");
    let (merged_cx, _) = rt
        .find("pr-switch/acme/orders-core-rs#201")
        .expect("merged PR pill");
    assert!(
        open_cx < merged_cx,
        "open PRs should sort ahead of merged/closed PRs in the switcher strip"
    );

    // When a PR has `changes-requested` (#502), the top-bar main button must be the magic
    // `Address feedback` action rather than `Merge PR`.
    rt.update(|s, _| {
        let tid = s.selected_thread.clone().unwrap();
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == tid) {
            t.status = "idle".to_owned();
        }
        s.open_thread_pr(Some(tid), make_pr(502, "open", false));
        if let Some(v) = s.active_pr_view.as_mut() {
            v.loading = false;
        }
    });
    rt.frame(1.0 / 60.0);
    let (_, gh_cy2) = rt.find("pr-view-open-github").expect("top bar github link");
    let (_, magic_cy) = rt
        .find("pr-detail-quick-side-chat")
        .expect("Address feedback primary action button");
    assert!(
        (magic_cy - gh_cy2).abs() < 10.0,
        "Address feedback button (cy={magic_cy}) must live in the top action bar (cy={gh_cy2})"
    );
    assert!(
        rt.find("pr-view-merge").is_none(),
        "Merge PR must not be the primary button when changes are requested"
    );
    assert!(
        shows_text(&rt, "Address feedback"),
        "top action bar primary button must read `Address feedback`"
    );
}

#[test]
fn waiting_user_input_request_renders_electron_composer_drawer_steps_and_submits() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    // Exact V2 server shape: `status: "waiting"` (not `"pending"`), 2 questions with options +
    // custom answers allowed + `responseMode: "message"`.
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request",
            "id": "ui-1",
            "requestId": "req-ask-1",
            "status": "waiting",
            "responseMode": "message",
            "questions": [
                {
                    "id": "tests",
                    "header": "Tests",
                    "question": "Which tests should I refactor?",
                    "options": [
                        {"label": "Unit tests only", "description": "Fast crate-local tests"},
                        {"label": "All workspace tests", "description": "Unit + integration harness"}
                    ]
                },
                {
                    "id": "base",
                    "header": "Git base",
                    "question": "Which git base should I refactor on?",
                    "options": [
                        {"label": "origin/main"},
                        {"label": "Current branch"}
                    ]
                }
            ]
        }),
        &[],
    )
    .expect("parse waiting user_input_request");
    state.timelines.insert(tid.clone(), vec![item]);

    let mut rt = mount_sized(state, 1280.0, 820.0);

    // 1. `status: "waiting"` must be treated as pending (`Waiting for you`, interactive composer drawer).
    assert!(
        rt.find("composer-user-input-panel").is_some(),
        "waiting user_input_request must dock Electron-style ComposerPendingUserInputPanel above composer"
    );
    assert!(
        rt.find("composer-ui-dismiss").is_some(),
        "message-mode question must show dismiss button"
    );
    assert!(
        rt.find("composer-qopt/tests/0").is_some(),
        "first question options must render in composer drawer"
    );
    assert!(
        shows_text(&rt, "Waiting for you"),
        "waiting user_input_request must display `Waiting for you`, not green `Waiting`"
    );

    // 2. Clicking a single-select option on Q1 selects it AND auto-advances to Q2 (2/2).
    rt.click("composer-qopt/tests/1");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("composer-qopt/base/0").is_some(),
        "single-select option on Q1 must auto-advance composer drawer to Q2"
    );
    assert!(
        rt.find("composer-ui-back").is_some(),
        "Q2 must show Back button"
    );
    assert!(
        rt.find("composer-ui-submit").is_some(),
        "last question must show Submit answers button"
    );

    // 3. Typing a custom answer in the composer input box for Q2 completes the form & submits cleanly!
    rt.click("composer-qinput/req-ask-1/base");
    rt.paste("perf/refactor-base");
    rt.frame(2.0 / 60.0);
    let key = crate::client::RuntimeKey {
        thread_id: tid.clone(),
        request_id: "req-ask-1".to_owned(),
    };
    let answers = match rt.state.pending_request(&key) {
        Some(TimelineItem::UserInputRequest { questions, .. }) => {
            rt.state.runtime_requests.answers(&key, questions)
        }
        _ => None,
    }
    .expect("both Q1 choice and Q2 custom text must resolve");
    assert_eq!(answers["tests"], "All workspace tests");
    assert_eq!(answers["base"], "perf/refactor-base");

    rt.click("composer-ui-submit");
    rt.frame(3.0 / 60.0);
    assert!(
        rt.find("composer-user-input-panel").is_none(),
        "after submitting answers, the question drawer must close and restore the normal composer"
    );
    assert!(
        rt.find("composer-input").is_some(),
        "normal chat composer must return once question is answered"
    );

    // 4. WS `runtime-request.updated` with resolved answers populates answered summary on timeline card.
    rt.update(|s, _| {
        let mut ans = std::collections::BTreeMap::new();
        ans.insert("tests".to_owned(), "All workspace tests".to_owned());
        ans.insert("base".to_owned(), "perf/refactor-base".to_owned());
        s.apply_event(ClientEvent::RuntimeRequestUpdated {
            thread_id: tid.clone(),
            request_id: "req-ask-1".to_owned(),
            status: "resolved".to_owned(),
            response_mode: Some("message".to_owned()),
            answers: ans,
        });
    });
    rt.frame(4.0 / 60.0);
    assert!(
        shows_text(&rt, "perf/refactor-base"),
        "resolved timeline card must display recorded answers"
    );
}

#[test]
fn pr_magic_button_rejects_parent_threads_stays_hidden_without_action_and_forks_single_pr_parents() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();

    let pr_221 = PullRequestEntry {
        mergeability: "mergeable".to_owned(),
        review_decision: Some("review-required".to_owned()),
        head_branch: "fix/codec-frame-limit".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        ..test_pr(&project_id, "acme/orders-core-rs", 221, "fix(codec): enforce frame size limits")
    };
    let pr_222 = PullRequestEntry {
        mergeability: "mergeable".to_owned(),
        review_decision: Some("approved".to_owned()),
        head_branch: "perf/tighten-cache".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        ..test_pr(&project_id, "acme/orders-core-rs", 222, "perf(cache): tighten pool bounds")
    };
    let pr_223 = PullRequestEntry {
        mergeability: "mergeable".to_owned(),
        review_decision: Some("review-required".to_owned()),
        head_branch: "fix/single-pr-feature".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        ..test_pr(&project_id, "acme/orders-core-rs", 223, "fix(service): single PR feature")
    };

    // Multi-PR parent thread linked to #221 and #222, even with
    // `fork` lineage from an unrelated parent and stale v0 `pr_thread_memory`.
    let multi_pr_parent = ThreadShell {
        lineage: Some(Box::new(test_lineage("thr-unrelated-root", "fork"))),
        pull_requests: vec![
            test_pr_link(&pr_221.repository, pr_221.number),
            test_pr_link(&pr_222.repository, pr_222.number),
        ],
        ..test_thread("thr-perf-overhaul", &project_id, "Optimize batch pipeline")
    };
    // Single-PR original parent thread for #223, also sitting in stale v0 `pr_thread_memory`.
    let single_pr_parent = ThreadShell {
        pull_requests: vec![test_pr_link(&pr_223.repository, pr_223.number)],
        ..test_thread("thr-single-parent", &project_id, "Fix service single feature")
    };

    state.threads.push(multi_pr_parent);
    state.threads.push(single_pr_parent);
    state.pull_requests.push(pr_221.clone());
    state.pull_requests.push(pr_222.clone());
    state.pull_requests.push(pr_223.clone());
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());

    // Simulate stale legacy v0 persisted memory from an older build.
    state.persisted.pr_thread_memory_version = 0;
    state
        .pr_quick_fix_threads
        .insert(("acme/orders-core-rs".to_owned(), 221), "thr-perf-overhaul".to_owned());
    state.persisted.pr_thread_memory.insert(
        "acme/orders-core-rs#221".to_owned(),
        "thr-perf-overhaul".to_owned(),
    );
    state
        .pr_quick_fix_threads
        .insert(("acme/orders-core-rs".to_owned(), 223), "thr-single-parent".to_owned());
    state.persisted.pr_thread_memory.insert(
        "acme/orders-core-rs#223".to_owned(),
        "thr-single-parent".to_owned(),
    );

    assert!(
        state.pr_action_thread_for_pr(&pr_221).is_none(),
        "multi-PR parent thread must NEVER be treated as a dedicated PR action thread"
    );
    assert!(
        state.pr_action_thread_for_pr(&pr_223).is_none(),
        "stale legacy single-PR parent thread must NEVER be treated as a dedicated PR action thread"
    );

    // 1. Nothing needs action & no dedicated PR thread yet -> magic button stays HIDDEN!
    state.open_pull_request_entry(&pr_221);
    let mut rt = mount_sized(state, 1400.0, 900.0);
    assert!(
        rt.find("pr-detail-quick-side-chat").is_none(),
        "magic button must stay hidden on PR #221 when nothing needs action and no PR thread was forked"
    );

    // Same for single-PR parent on PR #223 when waiting for review (nothing needs action).
    rt.update(|s, _| s.open_pull_request_entry(&pr_223));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("pr-detail-quick-side-chat").is_none(),
        "magic button must stay hidden on single-PR #223 when nothing needs action and no fork exists"
    );

    // 2. When PR #223 DOES need action (changes requested), clicking the magic button MUST fork
    // a new dedicated thread even though its parent only had a single PR!
    rt.update(|s, _| {
        if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 223) {
            p.review_decision = Some("changes-requested".to_owned());
        }
        let updated = s
            .pull_requests
            .iter()
            .find(|p| p.number == 223)
            .cloned()
            .unwrap();
        s.open_pull_request_entry(&updated);
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.find("pr-detail-quick-side-chat").is_some(),
        "changes-requested PR #223 must show magic button"
    );
    rt.click("pr-detail-quick-side-chat");
    rt.frame(3.0 / 60.0);
    let forked_223 = rt
        .state
        .selected_thread
        .clone()
        .expect("forked thread selected");
    assert_ne!(
        forked_223, "thr-single-parent",
        "single-PR parent must still fork a new dedicated thread on first magic button click"
    );
    assert_eq!(
        rt.state.persisted.pr_thread_memory_version, 2,
        "recording a forked PR thread must upgrade memory schema to v2"
    );
    assert!(
        !rt.state
            .pr_quick_fix_threads
            .contains_key(&("acme/orders-core-rs".to_owned(), 221)),
        "upgrading memory to v2 must prune stale legacy multi-PR parent entries"
    );

    // 3. Once PR #223 is approved (nothing needs action), the magic button shows `PR thread`
    // linking back to `forked_223` without any `auto-suggest` copy!
    rt.update(|s, _| {
        if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 223) {
            p.review_decision = Some("approved".to_owned());
        }
        let updated = s
            .pull_requests
            .iter()
            .find(|p| p.number == 223)
            .cloned()
            .unwrap();
        s.open_pull_request_entry(&updated);
    });
    rt.frame(4.0 / 60.0);
    assert!(
        rt.find("pr-detail-quick-side-chat").is_some(),
        "approved PR with an existing dedicated PR thread must show `PR thread` button"
    );
    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts.iter().any(|t| t == "PR thread"),
        "dedicated PR thread link must use `PR thread` label, got: {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.to_ascii_lowercase().contains("auto-suggest")),
        "UI must never render literal `auto-suggest` copy"
    );
}

#[test]
fn conflicting_pr_shows_working_for_stacked_waiting_and_optimistic_followup_threads() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();

    let pr_6 = PullRequestEntry {
        mergeability: "conflicting".to_owned(),
        head_branch: "t3/cache-quality-6-stale-entries".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        ..test_pr(&project_id, "acme/orders-core-rs", 3906, "feat(cache-quality): Stale-entry detection, eviction penalties, and alerts")
    };

    // Dedicated `Rebase & fix` thread that:
    // - has a slightly truncated title (different from full PR title),
    // - also inspected stacked sibling PR #3905 (`active_pull_requests().len() == 2`),
    // - is currently `waiting` on background subagents (`is_busy() == false`, `is_waiting() == true`).
    let rebase_thr = ThreadShell {
        status: "running".to_owned(),
        activity_run_status: Some("running".into()),
        blocked_on_thread_wait: Some(true),
        pull_requests: vec![
            crate::protocol::ThreadPullRequestLink {
                source: "linked".to_owned(),
                ..test_pr_link(&pr_6.repository, pr_6.number)
            },
            crate::protocol::ThreadPullRequestLink {
                source: "mentioned".to_owned(),
                ..test_pr_link(&pr_6.repository, 3905)
            },
        ],
        ..test_thread("thr-rebase-3906", &project_id, "Rebase & fix feat(cache-quality): Stale-entry detection…")
    };
    assert!(!rebase_thr.is_busy() && rebase_thr.is_waiting());

    state.threads.push(rebase_thr);
    state.pull_requests.push(pr_6.clone());
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
    state.open_pull_request_entry(&pr_6);

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // 1. Conflicting stacked PR with waiting dedicated thread must show `Working…`, NOT `Rebase & fix`.
    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts.iter().any(|t| t == "Working…"),
        "waiting dedicated PR thread must render `Working…` on conflicting PR, got: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "Rebase & fix"),
        "conflicting PR must not offer `Rebase & fix` while its dedicated PR thread is working"
    );

    // 2. When that thread completes (`activity_run_status = Some("completed")`) and the user sends
    // a background follow-up, optimistic status must override stale `activity_run_status` immediately!
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rebase-3906") {
            t.status = "idle".to_owned();
            t.activity_run_status = Some("completed".into());
            t.blocked_on_thread_wait = None;
        }
    });
    rt.frame(1.0 / 60.0);
    let idle_texts: Vec<String> = visible_texts(&rt);
    assert!(
        idle_texts.iter().any(|t| t == "Resolve conflicts" || t == "Rebase & fix"),
        "idle conflicting PR must restore conflict action button, got: {idle_texts:?}"
    );

    rt.update(|s, _| {
        let link = crate::ui::prs_issues_view::make_resolved_pr_link(&pr_6);
        s.send_pr_followup_in_background(
            "thr-rebase-3906".to_owned(),
            "Please rebase again".to_owned(),
            Some(link),
            "Rebase & fix",
        );
    });
    rt.frame(2.0 / 60.0);
    let thr_after_send = rt.state.thread_by_id("thr-rebase-3906").unwrap();
    assert!(
        thr_after_send.is_busy(),
        "optimistic background follow-up must override stale `activity_run_status = completed`"
    );
    let busy_texts: Vec<String> = visible_texts(&rt);
    assert!(
        busy_texts.iter().any(|t| t == "Working…"),
        "after background follow-up, button must immediately switch back to `Working…`, got: {busy_texts:?}"
    );

    // 3. While an in-flight LaunchThread is creating a worktree, an intermediate `ThreadUpdated`
    // with `status: "idle"` must NOT reset the thread back to idle.
    rt.update(|s, _| {
        s.in_flight_launches.insert(
            "thr-rebase-3906".to_owned(),
            InFlightLaunch {
                was_draft: true,
                was_forked_worktree: false,
                use_worktree: true,
                worktree_base_ref: Some("main".to_owned()),
                link_pr: None,
                restore_title: None,
                draft: crate::client::MessageDraft {
                    composer: crate::client::ComposerKind::Main,
                    text: "Please rebase again".to_owned(),
                    attachments: Vec::new(),
                    context_threads: Vec::new(),
                    fresh_context: false,
                },
            },
        );
        let mut stale_idle = s.thread_by_id("thr-rebase-3906").unwrap().clone();
        stale_idle.status = "idle".to_owned();
        stale_idle.activity_run_status = None;
        stale_idle.pull_requests.clear();
        s.apply_event(ClientEvent::ThreadUpdated(Box::new(stale_idle)));
    });
    rt.frame(3.0 / 60.0);
    let thr_in_flight = rt.state.thread_by_id("thr-rebase-3906").unwrap();
    assert!(
        thr_in_flight.is_busy(),
        "in-flight LaunchThread must stay `starting` across pre-turn idle ThreadUpdated"
    );
    assert!(
        !thr_in_flight.pull_requests.is_empty(),
        "in-flight LaunchThread must preserve local PR links until server link arrives"
    );
}

#[test]
fn markdown_thread_links_parse_relabel_and_open_like_electron() {
    use crate::protocol::{ParsedThreadLink, parse_thread_link_href, relabel_thread_autolinks};

    // 1. Parser supports v1, v2, hosted app.t3.codes, and connected server app-origin routes.
    assert_eq!(
        parse_thread_link_href("t3-thread://v1/thread:abc%3A1", &[]),
        Some(ParsedThreadLink {
            environment_id: None,
            thread_id: "thread:abc%3A1".to_owned(),
            hosted: false,
        })
    );
    assert_eq!(
        parse_thread_link_href("t3-thread://v1/thread:abc%3A1", &[])
            .unwrap()
            .candidates(),
        vec!["thread:abc%3A1".to_owned(), "thread:abc:1".to_owned()]
    );
    assert_eq!(
        parse_thread_link_href("t3-thread://v2/env-studio/thr-pipeline", &[]),
        Some(ParsedThreadLink {
            environment_id: Some("env-studio".to_owned()),
            thread_id: "thr-pipeline".to_owned(),
            hosted: false,
        })
    );
    assert_eq!(
        parse_thread_link_href("https://app.t3.codes/threads/env%201/thr%3A42", &[]),
        Some(ParsedThreadLink {
            environment_id: Some("env 1".to_owned()),
            thread_id: "thr:42".to_owned(),
            hosted: true,
        })
    );
    assert_eq!(
        parse_thread_link_href(
            "https://studio.local:3773/env-studio/thr-pipeline",
            &["https://studio.local:3773".to_owned()]
        ),
        Some(ParsedThreadLink {
            environment_id: Some("env-studio".to_owned()),
            thread_id: "thr-pipeline".to_owned(),
            hosted: true,
        })
    );
    assert!(
        parse_thread_link_href(
            "https://studio.local:3773/settings/general",
            &["https://studio.local:3773".to_owned()]
        )
        .is_none(),
        "non-thread app routes must not parse as thread links"
    );

    // Autolinks outside code spans rewrite to labeled links; code spans stay verbatim.
    let relabeled = relabel_thread_autolinks(
        "See <t3-thread://v2/env-studio/thr-pipeline> and `<t3-thread://v2/env-studio/thr-pipeline>`.",
        |_| Some("Optimize Pipeline [5s -> <500ms]".to_owned()),
    );
    assert_eq!(
        relabeled,
        "See [Optimize Pipeline \\[5s -> <500ms\\]](t3-thread://v2/env-studio/thr-pipeline) and `<t3-thread://v2/env-studio/thr-pipeline>`."
    );

    // 2. Clicking a markdown thread link inside an assistant message opens the target thread!
    let mut state = AppState::new_with_fixtures();
    state.environment.environment_id = "env-studio".to_owned();
    let project_id = state.projects[0].id.clone();
    let origin_tid = state.selected_thread.clone().expect("initial thread");
    let target_tid = "thr-pipeline-500ms".to_owned();
    let side_tid = "thr-side-check".to_owned();
    state.threads.push(test_thread(&target_tid, &project_id, "Optimize Pipeline & indexer batch ingestion (5s -> <500ms)"));
    state.threads.push(ThreadShell {
        lineage: Some(Box::new(test_lineage(&origin_tid, "side-chat"))),
        ..test_thread(&side_tid, &project_id, "Side check")
    });
    state.timelines.entry(origin_tid.clone()).or_default().push(
        assistant_msg("msg-thread-link", &format!(
                "Launched the worktree thread:\n\n- [Optimize Pipeline & indexer batch ingestion (5s -> <500ms)](t3-thread://v2/env-studio/{target_tid})\n- <t3-thread://v1/{target_tid}>"
            )),
    );

    let mut rt = mount_sized(state, 1400.0, 900.0);

    // Clicking the v2 thread link switches directly to `thr-pipeline-500ms` and pushes nav history.
    rt.update(|s, tx| {
        s.handle_markdown_link_tx("t3-thread://v2/env-studio/thr-pipeline-500ms", tx);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(target_tid.as_str()),
        "clicking t3-thread://v2 link must open the referenced thread"
    );
    assert!(
        rt.state.can_navigate_back(),
        "opening a thread via link must push Back navigation history"
    );

    // Clicking Back returns to the parent thread; clicking a side-chat thread link opens it in
    // the right panel beside its parent (matching Electron's ThreadContextChip).
    rt.click("nav-back");
    rt.frame(2.0 / 60.0);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(origin_tid.as_str()));

    rt.update(|s, tx| {
        s.handle_markdown_link_tx("https://app.t3.codes/threads/env-studio/thr-side-check", tx);
    });
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some(origin_tid.as_str()),
        "normal click on a side-chat thread link must keep parent thread open"
    );
    assert_eq!(
        rt.state.active_right_panel_side_chat_id(),
        Some(side_tid.as_str()),
        "normal click on a side-chat thread link must open it in the right panel"
    );

    // Clicking a thread link belonging to another saved environment queues `pending_open_thread`.
    rt.update(|s, tx| {
        s.persisted.saved_environments.push(crate::storage::SavedEnvironment {
            id: "env-vps".to_owned(),
            label: "VPS".to_owned(),
            base_url: "https://vps.example.com".to_owned(),
            bearer_token: "tok".to_owned(),
            paired_over_https: true,
            managed_local: false,
        });
        s.handle_markdown_link_tx("t3-thread://v2/env-vps/thr-remote-9", tx);
    });
    assert_eq!(
        rt.state.pending_open_thread.as_ref().map(|p| p.thread_id.as_str()),
        Some("thr-remote-9"),
        "cross-environment thread link must queue target thread for open after connecting"
    );
}

#[test]
fn pr_detail_loaded_overlays_stale_conflicts_and_flips_rebase_to_address_feedback() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();

    // Start with a STALE PR list entry claiming `conflicting` + `rebase_required = true`.
    let stale_pr = PullRequestEntry {
        mergeability: "conflicting".to_owned(),
        rebase_required: Some(true),
        review_decision: Some("changes-requested".to_owned()),
        head_branch: "t3/cache-quality-6-stale-entries".to_owned(),
        base_branch: "main".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "octocat".to_owned(),
            name: None,
        })),
        ..test_pr(&project_id, "acme/orders-core-rs", 1260, "feat(cache-quality): Phase 1 stale-entry detection [6/7]")
    };
    state.pull_requests.push(stale_pr.clone());
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
    state.open_pull_request_entry(&stale_pr);

    let mut rt = mount_sized(state, 1400.0, 900.0);
    let before_texts: Vec<String> = visible_texts(&rt);
    assert!(
        before_texts.iter().any(|t| t == "Rebase & fix"),
        "before fresh detail arrives, stale conflicting entry shows Rebase & fix"
    );

    // Fresh `PullRequestDetailLoaded` arrives: conflicts are resolved (`mergeable`,
    // `rebase_required: Some(false)`), only `changes-requested` remains!
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PullRequestDetailLoaded {
            key: "acme/orders-core-rs#1260".to_owned(),
            detail: Box::new(PullRequestDetail {
                project_id: project_id.clone(),
                author: stale_pr.author.as_deref().cloned(),
                mergeability: "mergeable".to_owned(),
                rebase_required: Some(false),
                review_decision: Some("changes-requested".to_owned()),
                head_branch: stale_pr.head_branch.clone(),
                base_branch: stale_pr.base_branch.clone(),
                additions: 11165,
                deletions: 286,
                ..test_pr_detail("acme/orders-core-rs", 1260, &stale_pr.title)
            }),
        });
    });
    rt.frame(1.0);
    rt.frame(2.0);

    // Both `s.pull_requests` AND the rendered PR detail header must immediately flip from
    // `Conflicts` + `Rebase & fix` to `Address feedback` (no stale `Conflicts` badge!).
    let synced = rt
        .state
        .pull_requests
        .iter()
        .find(|p| p.number == 1260)
        .unwrap();
    assert_eq!(synced.mergeability, "mergeable");
    assert_eq!(synced.rebase_required, Some(false));
    assert!(
        rt.find("pr-view-resolve-conflicts").is_none(),
        "conflict action button must be removed once fresh detail is mergeable"
    );

    let after_texts: Vec<String> = visible_texts(&rt);
    assert!(
        after_texts.iter().any(|t| t == "Address feedback"),
        "fresh non-conflicting changes-requested PR must switch from Rebase & fix to Address feedback, got: {after_texts:?}"
    );
    assert!(
        !after_texts.iter().any(|t| t == "Rebase & fix" || t == "Conflicts"),
        "fresh mergeable PR must clear stale Conflicts badge and Rebase & fix button, got: {after_texts:?}"
    );
}

#[test]
fn stacked_pr_merge_uses_stack_heads_filters_merge_methods_and_blocks_draft_layers() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();

    let pr1 = PullRequestEntry {
        head_branch: "stack/1".to_owned(),
        base_branch: "main".to_owned(),
        mergeability: "mergeable".to_owned(),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        ..test_pr(&project_id, "acme/core", 101, "feat: stack layer 1")
    };
    let pr2 = PullRequestEntry {
        head_branch: "stack/2".to_owned(),
        base_branch: "stack/1".to_owned(),
        mergeability: "mergeable".to_owned(),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        ..test_pr(&project_id, "acme/core", 102, "feat: stack layer 2")
    };
    state.pull_requests = vec![pr1, pr2.clone()].into();

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1400.0, 860.0), env);
    rt.frame(0.0);

    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::PullRequests);
        s.select_page_pr(crate::ui::prs_issues_view::make_resolved_pr_link(&pr2), 0.0);
        // Simulate detail loaded with native stack support AND mergeCapabilities that disallow squash.
        s.apply_event(ClientEvent::PullRequestDetailLoaded {
            key: "acme/core#102".to_owned(),
            detail: Box::new(PullRequestDetail {
                provider: "github".to_owned(),
                capabilities: Some(crate::protocol::PullRequestCapabilities {
                    actions: vec!["merge".to_owned()],
                    merge_methods: vec!["squash".to_owned(), "merge".to_owned(), "rebase".to_owned()],
                    review: None,
                    stacks: Some(true),
                    stack_actions: Some(true),
                    stack_auto_merge: Some(true),
                }),
                merge_capabilities: Some(crate::protocol::PullRequestMergeCapabilities {
                    merge: true,
                    squash: false,
                    rebase: true,
                    fast_forward: None,
                }),
                viewer_permissions: Some(crate::protocol::PullRequestViewerPermissions {
                    actions: vec!["merge".to_owned()],
                    ..Default::default()
                }),
                project_id: project_id.clone(),
                mergeability: "mergeable".to_owned(),
                head_branch: "stack/2".to_owned(),
                head_sha: Some("sha-102".to_owned()),
                base_branch: "stack/1".to_owned(),
                review_decision: Some("approved".to_owned()),
                ..test_pr_detail("acme/core", 102, &pr2.title)
            }),
        });
    });
    rt.frame(1.0 / 60.0);

    // On a live connection, before `PullRequestStackLoaded` returns, plain single-PR merge is blocked.
    {
        let view = rt.state.active_pr_view.as_ref().unwrap();
        assert_eq!(view.allowed_merge_methods(), vec!["merge", "rebase"]);
        assert_eq!(view.effective_merge_method().as_deref(), Some("merge"));
        assert!(
            view.stack_merge_payload(true).is_err(),
            "live stack-capable PR must block single-PR merge until stack membership is checked"
        );
    }

    // Deliver a 3-layer stack where layer 1 is draft -> stack merge must refuse with a clear reason.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PullRequestStackLoaded {
            key: "acme/core#102".to_owned(),
            stack: Some(crate::protocol::PullRequestStack {
                id: "stk-1".to_owned(),
                number: 7,
                url: "https://github.com/acme/core/stack/7".to_owned(),
                base: "main".to_owned(),
                layers: vec![
                    crate::protocol::PullRequestStackLayer {
                        number: 101,
                        title: Some("feat: stack layer 1".to_owned()),
                        is_draft: Some(true),
                        head_sha: Some("sha-101".to_owned()),
                        head_branch: "stack/1".to_owned(),
                        state: "open".to_owned(),
                    },
                    crate::protocol::PullRequestStackLayer {
                        number: 102,
                        title: Some("feat: stack layer 2".to_owned()),
                        is_draft: Some(false),
                        head_sha: Some("sha-102".to_owned()),
                        head_branch: "stack/2".to_owned(),
                        state: "open".to_owned(),
                    },
                    crate::protocol::PullRequestStackLayer {
                        number: 103,
                        title: Some("feat: stack layer 3".to_owned()),
                        is_draft: Some(false),
                        head_sha: Some("sha-103".to_owned()),
                        head_branch: "stack/3".to_owned(),
                        state: "open".to_owned(),
                    },
                ],
            }),
        });
    });
    rt.frame(2.0 / 60.0);
    assert!(
        rt.state
            .active_pr_view
            .as_ref()
            .unwrap()
            .stack_merge_payload(true)
            .is_err(),
        "stack merge must refuse when a lower layer is still a draft"
    );

    // Mark layer 1 ready -> stack merge payload pins ONLY layers 101 & 102 (not layer 103 above),
    // and UI displays `Stack 2/3` and `Merge stack (2)`.
    rt.update(|s, _| {
        if let Some(st) = s.active_pr_view.as_mut().and_then(|v| v.stack.as_mut()) {
            st.layers[0].is_draft = Some(false);
        }
    });
    rt.frame(3.0 / 60.0);

    let (stack_num, heads) = rt
        .state
        .active_pr_view
        .as_ref()
        .unwrap()
        .stack_merge_payload(true)
        .expect("ready stack should be mergeable")
        .expect("stack merge payload must be populated");
    assert_eq!(stack_num, 7);
    assert_eq!(
        heads,
        vec![
            crate::protocol::PullRequestStackHead {
                number: 101,
                head_sha: "sha-101".to_owned(),
            },
            crate::protocol::PullRequestStackHead {
                number: 102,
                head_sha: "sha-102".to_owned(),
            },
        ]
    );

    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts.iter().any(|t| t == "Stack 2/3"),
        "PR header must show Stack 2/3 badge, got: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Merge stack (2)"),
        "PR merge button must show Merge stack (2), got: {texts:?}"
    );

    // Confirming stack merge (offline demo mode) marks BOTH layers 101 and 102 merged.
    rt.click("pr-page-merge");
    rt.frame(4.0 / 60.0);
    rt.click("pr-page-merge");
    rt.frame(5.0 / 60.0);
    assert_eq!(
        rt.state.pull_requests.iter().find(|p| p.number == 101).unwrap().state,
        "merged"
    );
    assert_eq!(
        rt.state.pull_requests.iter().find(|p| p.number == 102).unwrap().state,
        "merged"
    );
}

#[test]
fn multiline_thread_titles_collapse_to_single_line_in_toolbar_and_sidebar() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.threads[0].id.clone();
    state.threads[0].title = "2 ideas i have:\n- daily update after r3 went to sleep".to_owned();
    state.selected_thread = Some(tid);

    let env = Env {
        system_dark: true,
        scale: 2.0,
    };
    let mut rt = Runtime::new(state, view, (1320.0, 820.0), env);
    rt.frame(0.0);

    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts
            .iter()
            .any(|t| t == "2 ideas i have: - daily update after r3 went to sleep"),
        "multiline thread titles must collapse newlines into spaces"
    );
    assert!(
        !texts.iter().any(|t| t.contains("2 ideas i have:\n")),
        "raw newline thread title must never render in toolbar or sidebar"
    );
}

#[test]
fn files_viewer_previews_workspace_images_and_opens_lightbox() {
    let mut state = AppState::new_with_fixtures();
    let cwd = state.active_workspace_cwd().expect("active workspace cwd");
    let rel_path = "target/recap-previews/weekly-recap.png";
    let cache_key = AppState::workspace_file_image_key(
        &state.environment.environment_id,
        &cwd,
        rel_path,
    );

    let (w, h) = (120u32, 80u32);
    let rgba = vec![96u8; (w * h * 4) as usize];
    let png = rune_codecs::png::encode_rgba8(w, h, &rgba).expect("encode test png");

    state.open_right_panel_files();
    state.open_workspace_file(rel_path.to_owned());
    assert_eq!(state.selected_file_image_key.as_deref(), Some(cache_key.as_str()));
    assert!(state.selected_file_read_only);

    state.apply_event(ClientEvent::AssetImageLoaded {
        cache_key: cache_key.clone(),
        bytes: png,
    });
    if let Some(img) = state.attachment_previews.get(&cache_key) {
        let _ = img.wait();
    }

    let mut rt = mount(state);

    assert!(rt.find("file-code-error").is_none());
    assert!(
        rt.find("file-image-preview").is_some(),
        "image files in Files viewer must render native GPU image preview"
    );
    assert!(rt.find("file-image-zoom").is_some());
    assert!(rt.find("file-edit").is_none());

    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts.iter().any(|t| t.contains("120 × 80")),
        "image header should show pixel dimensions, got: {texts:?}"
    );

    rt.click("file-image-frame");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.image_lightbox.as_ref().map(|lb| lb.cache_key.as_str()),
        Some(cache_key.as_str()),
        "clicking a workspace image preview must open the zoomable lightbox"
    );
}

#[test]
fn pr_merge_queue_renders_in_header_and_status_card_and_refresh_button_spins_and_stops() {
    use crate::protocol::{
        PullRequestCapabilities, PullRequestDetail, PullRequestEntry, PullRequestMergeQueueEntry,
        PullRequestViewerPermissions,
    };

    // 1. Wire deserialization of mergeQueue + autoMergeEnabled on PullRequestDetail & Entry.
    let detail_json = serde_json::json!({
        "provider": "github",
        "projectId": "proj-acme",
        "projectTitle": "orders",
        "repository": "acme/orders",
        "number": 707,
        "title": "feat: stack tip [7/7]",
        "body": "Queued via GitHub merge queue.",
        "url": "https://github.com/acme/orders/pull/707",
        "state": "open",
        "isDraft": false,
        "mergeability": "mergeable",
        "headBranch": "feat/stack-7",
        "baseBranch": "main",
        "autoMergeEnabled": true,
        "autoMergeMethod": "squash",
        "mergeQueue": { "state": "awaiting-checks", "position": 1 },
        "capabilities": {
            "actions": ["merge", "enable-auto-merge", "disable-auto-merge"],
            "mergeMethods": ["squash"]
        },
        "viewerPermissions": {
            "actions": ["merge", "disable-auto-merge"],
            "verdicts": []
        }
    });
    let detail: PullRequestDetail =
        serde_json::from_value(detail_json).expect("deserialize queued PR detail");
    assert_eq!(detail.auto_merge_enabled, Some(true));
    assert_eq!(
        detail.merge_queue,
        Some(PullRequestMergeQueueEntry {
            state: "awaiting-checks".to_owned(),
            position: 1,
        })
    );

    // 2. Render queued PR on the Pull Requests page: must show Queued badge instead of Merge,
    //    plus status card row + remove-from-queue button.
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::PullRequests);
    let pr_707 = PullRequestEntry {
        provider: "github".to_owned(),
        project_title: "orders".to_owned(),
        mergeability: "mergeable".to_owned(),
        checks_state: Some("passing".to_owned()),
        review_decision: Some("approved".to_owned()),
        head_branch: "feat/stack-7".to_owned(),
        base_branch: "main".to_owned(),
        auto_merge_enabled: Some(true),
        auto_merge_method: Some("squash".to_owned()),
        merge_queue: Some(Box::new(PullRequestMergeQueueEntry {
            state: "awaiting-checks".to_owned(),
            position: 1,
        })),
        ..test_pr("proj-acme", "acme/orders", 707, "feat: stack tip [7/7]")
    };
    state.pull_requests.insert(0, pr_707.clone());
    state.open_pull_request_entry(&pr_707);
    state.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_707.key(),
        detail: Box::new(detail),
    });

    let mut rt = mount(state);

    assert!(
        rt.find("pr-page-merge-queued").is_some(),
        "queued PR header must show the merge-queue status pill"
    );
    assert!(
        rt.find("pr-page-merge").is_none(),
        "queued PR header must not show the Squash and merge button"
    );
    assert!(
        rt.find("pr-page-cancel-auto-merge").is_some(),
        "queued PR header should offer Remove from merge queue when permitted"
    );
    assert!(
        rt.find("pr-page-dequeue").is_some(),
        "queued PR status card should show Remove from queue action"
    );
    let texts: Vec<String> = visible_texts(&rt);
    assert!(
        texts.iter().any(|t| t == "Queued (#1, awaiting checks)"),
        "header pill should show queue position & state, got: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "In merge queue (#1, awaiting checks)"),
        "status card should explain merge queue status, got: {texts:?}"
    );

    // 3. Clicking Remove from queue clears the queued state in demo mode and restores Merge.
    rt.click("pr-page-dequeue");
    rt.frame(0.02);
    assert!(rt.find("pr-page-merge-queued").is_none());
    assert!(rt.find("pr-page-merge").is_some());

    // 4. Live merge action returning an open summary with `mergeQueue` must NOT mark the PR merged!
    rt.update(|s, _| {
        if let Some(v) = s.active_pr_view.as_mut() {
            v.action_busy = Some("merge".to_owned());
        }
        s.apply_event(ClientEvent::PullRequestActionDone {
            key: pr_707.key(),
            message: "Merged PR #707".to_owned(),
            summary: Some(Box::new(PullRequestEntry {
                auto_merge_enabled: Some(true),
                merge_queue: Some(Box::new(PullRequestMergeQueueEntry {
                    state: "queued".to_owned(),
                    position: 2,
                })),
                ..test_pr("", "acme/orders", 707, "")
            })),
            merge: None,
        });
    });
    rt.frame(0.04);
    assert_eq!(
        rt.state
            .active_pr_view
            .as_ref()
            .and_then(|v| v.detail.as_ref())
            .map(|d| d.state.as_str()),
        Some("open"),
        "enqueued merge response must keep PR state open"
    );
    assert!(rt.find("pr-page-merge-queued").is_some());
    assert!(
        rt.state
            .notice_banner
            .as_deref()
            .is_some_and(|m| m.contains("merge queue (#2)")),
        "toast should confirm PR was added to merge queue, got: {:?}",
        rt.state.notice_banner
    );

    // 5. Right-panel PR drawer also displays queued pill when opened in Chat view.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        let link = crate::ui::prs_issues_view::make_resolved_pr_link(&pr_707);
        s.open_thread_pr(s.selected_thread.clone(), link);
        if let Some(v) = s.active_pr_view.as_mut()
            && let Some(d) = v.detail.as_mut()
        {
            d.capabilities = Some(PullRequestCapabilities {
                actions: vec!["merge".to_owned(), "disable-auto-merge".to_owned()],
                merge_methods: vec!["squash".to_owned()],
                ..Default::default()
            });
            d.viewer_permissions = Some(PullRequestViewerPermissions {
                actions: vec!["merge".to_owned(), "disable-auto-merge".to_owned()],
                ..Default::default()
            });
        }
    });
    rt.frame(0.06);
    assert!(rt.find("pr-view-merge-queued").is_some());
    assert!(rt.find("pr-view-merge").is_none());

    // 6. Refresh button on Pull Requests page starts rotating immediately on press and stops cleanly.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::PullRequests);
    });
    rt.frame(1.0);
    assert!(!rt.state.is_pr_page_refreshing());
    rt.click("pr-page/refresh");
    rt.frame(1.01);
    assert!(
        rt.state.is_pr_page_refreshing(),
        "clicking PR page refresh must immediately enter spinning state"
    );
    rt.update(|s, tx| {
        assert!(s.poll_pr_page(1.02, tx));
    });
    assert!(
        rt.state.is_pr_page_refreshing(),
        "refresh icon must stay spinning during the minimum rotation window"
    );
    rt.update(|s, tx| {
        assert!(s.poll_pr_page(1.80, tx));
    });
    assert!(
        !rt.state.is_pr_page_refreshing(),
        "refresh icon must stop cleanly once spin window & batches complete"
    );
}

#[test]
fn unified_refresh_spins_and_gpu_loading_indicators_animate_and_stop_cleanly() {
    let mut rt = mount_sized(AppState::new_with_fixtures(), 1440.0, 900.0);

    // 1. Opening Diff starts its initial refresh spin; once settled, clicking `diff-refresh`
    //    restarts the GPU spin immediately and stops cleanly after the minimum rotation window.
    rt.update(|s, tx| {
        s.open_right_panel_diff();
        assert!(s.is_refresh_spinning(RefreshTarget::Diff));
        assert!(s.poll_refresh_spins(0.01, tx));
        assert!(s.poll_refresh_spins(0.80, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Diff));
    });
    rt.frame(1.0);
    assert!(!rt.state.is_refresh_spinning(RefreshTarget::Diff));
    rt.click("diff-refresh");
    rt.frame(1.01);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Diff));
    rt.update(|s, tx| {
        assert!(s.poll_refresh_spins(1.02, tx));
        assert!(s.is_refresh_spinning(RefreshTarget::Diff));
        assert!(s.poll_refresh_spins(1.75, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Diff));
    });

    // Files panel refresh + root loading indicator.
    rt.update(|s, _| {
        s.open_right_panel_files();
        s.files_tree_open = Some(true);
    });
    rt.frame(2.0);
    rt.click("files-refresh");
    rt.frame(2.01);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Files));
    rt.update(|s, tx| {
        assert!(s.poll_refresh_spins(2.02, tx));
        assert!(s.poll_refresh_spins(2.80, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Files));
    });

    // Inspector Git status refresh.
    rt.update(|s, _| {
        s.open_right_panel_details();
    });
    rt.frame(3.0);
    rt.click("git-refresh");
    rt.frame(3.01);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Vcs));
    rt.update(|s, tx| {
        assert!(s.poll_refresh_spins(3.02, tx));
        assert!(s.poll_refresh_spins(3.80, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Vcs));
    });

    // Usage tab: loading empty state + refresh icon button.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Usage);
        std::sync::Arc::make_mut(&mut s.usage_summary).buckets.clear();
        s.usage_loading = true;
    });
    rt.frame(4.0);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Usage));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::Error("temporary usage timeout".to_owned()));
    });
    assert!(
        !rt.state.usage_loading,
        "ClientEvent::Error must clear stuck usage_loading"
    );
    rt.click("usage-refresh");
    rt.frame(4.01);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Usage));
    rt.update(|s, tx| {
        assert!(s.poll_refresh_spins(4.02, tx));
        assert!(s.poll_refresh_spins(4.80, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Usage));
    });

    // Automations tab refresh.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Automations);
    });
    rt.frame(5.0);
    rt.click("automations-refresh");
    rt.frame(5.01);
    assert!(rt.state.is_refresh_spinning(RefreshTarget::Automations));
    rt.update(|s, tx| {
        assert!(s.poll_refresh_spins(5.02, tx));
        assert!(s.poll_refresh_spins(5.80, tx));
        assert!(!s.is_refresh_spinning(RefreshTarget::Automations));
    });

    // 2. Tracked in-flight refresh stays spinning beyond 650 ms until its completion event arrives,
    //    and recovers automatically at the 15 s failsafe or on disconnect.
    rt.update(|s, tx| {
        s.start_refresh_spin(RefreshTarget::Providers, true);
        assert!(s.poll_refresh_spins(10.0, tx));
        assert!(s.poll_refresh_spins(10.8, tx));
        assert!(
            s.is_refresh_spinning(RefreshTarget::Providers),
            "in-flight refresh must keep spinning after min visual turn until completion"
        );
        s.finish_refresh_spin(RefreshTarget::Providers);
        assert!(
            !s.is_refresh_spinning(RefreshTarget::Providers),
            "refresh must stop immediately once completion arrives after min visual turn"
        );

        // Failsafe cap at 15 s prevents infinite spin if server never responds.
        s.start_refresh_spin(RefreshTarget::Vcs, true);
        assert!(s.poll_refresh_spins(20.0, tx));
        assert!(s.poll_refresh_spins(20.8, tx));
        assert!(s.is_refresh_spinning(RefreshTarget::Vcs));
        assert!(s.poll_refresh_spins(35.1, tx));
        assert!(
            !s.is_refresh_spinning(RefreshTarget::Vcs),
            "15 s failsafe must end hung in-flight refresh spins"
        );

        // Disconnection clears in-flight spins immediately.
        s.start_refresh_spin(RefreshTarget::Automations, true);
        assert!(s.poll_refresh_spins(40.0, tx));
        assert!(s.poll_refresh_spins(40.8, tx));
        assert!(s.is_refresh_spinning(RefreshTarget::Automations));
        s.apply_event(ClientEvent::Disconnected);
        assert!(!s.is_refresh_spinning(RefreshTarget::Automations));
    });

    // 3. Render memo sanity for timeline connecting / offline / loading states + sidebar search pending.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        s.search = TextEdit::new("needle");
        s.thread_search_pending = true;
        s.connection = ConnectionState::Offline {
            label: "Mac Studio".to_owned(),
            detail: "network down".to_owned(),
        };
    });
    rt.frame(41.0);
    assert!(rt.find("banner-offline").is_some());
    assert!(rt.find("sidebar-search-pending").is_some());
    rt.update(|s, _| {
        s.thread_search_pending = false;
    });
    rt.frame(41.1);
}

#[test]
fn icon_tooltip_clears_on_press_and_same_frame_unmount_without_orphaned_anchor() {
    let mut state = AppState::new_with_fixtures();
    state.thread_workspace_card_open = true;
    let parent_tid = state.selected_thread.clone().expect("selected thread");
    if let Some(thr) = state.threads.iter_mut().find(|t| t.id == parent_tid) {
        thr.pull_requests.insert(
            0,
            crate::protocol::ThreadPullRequestLink {
                snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                    state: Some("open".to_owned()),
                    title: Some("Open PR #3820".to_owned()),
                    ..Default::default()
                })),
                ..test_pr_link("acme/orders-core-rs", 3820)
            },
        );
    }
    let mut rt = mount_sized(state, 1440.0, 900.0);

    // 1. Clicking a PR chip inside the workspace card (`card-pr/...`) dismisses its tooltip on press
    //    and unmounts cleanly without leaving an orphaned tooltip overlay.
    let card_pr_key = "card-pr/acme/orders-core-rs/3820";
    assert!(
        rt.find(card_pr_key).is_some(),
        "workspace card PR chip must be mounted"
    );
    rt.update(|s, _| {
        s.show_tooltip(
            card_pr_key,
            "Open PR #3820",
            None,
            rune_kit::Placement::Bottom,
        );
    });
    rt.frame(0.1);
    assert!(rt.find("icon-tooltip-body").is_some());
    rt.click(card_pr_key);
    rt.frame(0.2);
    assert!(
        rt.state.active_tooltip.is_none(),
        "clicking a card PR chip must clear its active tooltip"
    );
    assert!(rt.find("icon-tooltip-body").is_none());

    // 2. Clicking a right-panel tab close button (`rp-tab-close/...`) clears its tooltip even when
    //    the tab immediately unmounts.
    let close_key = "rp-tab-close/pr:acme/orders-core-rs#3820";
    assert!(
        rt.find(close_key).is_some(),
        "right-panel PR tab close button must be mounted"
    );
    rt.update(|s, _| {
        s.show_tooltip(
            close_key,
            "Close tab",
            None,
            rune_kit::Placement::Bottom,
        );
    });
    rt.frame(0.3);
    assert!(rt.find("icon-tooltip-body").is_some());
    rt.click(close_key);
    rt.frame(0.4);
    assert!(
        rt.state.active_tooltip.is_none(),
        "closing a right-panel tab must clear its active tooltip"
    );
    assert!(rt.find("icon-tooltip-body").is_none());

    // 3. Even WITHOUT a click or pointer-leave (e.g. a background server update removing
    //    `pr-page/agent` while the user stays on the PR page), `on_unmount` clears `active_tooltip`
    //    synchronously in the same frame before paint!
    rt.update(|s, _| {
        let pr = PullRequestEntry {
            review_decision: Some("changes-requested".to_owned()),
            mergeability: "conflicting".to_owned(),
            head_branch: "fix/retry-backoff".to_owned(),
            base_branch: "main".to_owned(),
            ..test_pr("proj-t3code", "acme/orders-core-rs", 991, "Fix retry backoff")
        };
        s.pull_requests.insert(0, pr.clone());
        s.switch_tab(WorkspaceTab::PullRequests);
        s.open_pull_request_entry(&pr);
    });
    rt.frame(0.5);
    assert!(
        rt.find("pr-page/agent").is_some(),
        "pr-page/agent must be mounted for changes-requested PR"
    );
    rt.update(|s, _| {
        s.show_tooltip(
            "pr-page/agent",
            "PR agent action",
            None,
            rune_kit::Placement::Bottom,
        );
    });
    rt.frame(0.6);
    assert!(rt.find("icon-tooltip-body").is_some());
    // Asynchronously remove the open PR view so `pr-page/agent` unmounts without any pointer event.
    rt.update(|s, _| {
        s.active_pr_view = None;
    });
    rt.frame(0.7);
    assert!(
        rt.state.active_tooltip.is_none(),
        "unmounting pr-page/agent must clear active_tooltip in the same frame before paint"
    );
    assert!(rt.find("icon-tooltip-body").is_none());
}

#[test]
fn queued_pr_stays_in_waiting_lane_across_list_refreshes_stale_details_and_behind_status() {
    use crate::protocol::{PullRequestDetail, PullRequestMergeQueueEntry};
    use crate::ui::prs_issues_view::{PrLane, classify_pr_lane};

    let mut s = AppState::new_with_fixtures();
    s.pull_requests.clear();
    let pr_base = PullRequestEntry {
        provider: "github".to_owned(),
        project_title: "orders".to_owned(),
        mergeability: "mergeable".to_owned(),
        checks_state: Some("passing".to_owned()),
        review_decision: Some("approved".to_owned()),
        head_branch: "feat/queued".to_owned(),
        base_branch: "main".to_owned(),
        updated_at: "2026-12-22T05:00:00Z".to_owned(),
        ..test_pr("proj-acme", "acme/orders", 808, "feat: queued merge stability")
    };
    s.pull_requests.push(pr_base.clone());
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::ReadyToMerge);

    // 1. Detail / enqueue reports the PR is now in GitHub's merge queue -> moves once to Waiting.
    s.open_pull_request_entry(&pr_base);
    s.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_base.key(),
        detail: Box::new(PullRequestDetail {
            mergeability: "mergeable".to_owned(),
            review_decision: Some("approved".to_owned()),
            head_branch: pr_base.head_branch.clone(),
            base_branch: pr_base.base_branch.clone(),
            updated_at: "2026-12-22T05:05:00Z".to_owned(),
            auto_merge_enabled: Some(true),
            auto_merge_method: Some("squash".to_owned()),
            merge_queue: Some(PullRequestMergeQueueEntry {
                state: "awaiting-checks".to_owned(),
                position: 1,
            }),
            ..test_pr_detail(&pr_base.repository, pr_base.number, &pr_base.title)
        }),
    });
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::Waiting);
    assert!(s.pull_requests[0].merge_queue.is_some());

    // 2. Subsequent `pullRequests.list` refresh (GitHub listings never include mergeQueue, and
    //    its Search Index may even lag behind `detail.updated_at` or report transient `behind`)
    //    must NOT wipe `merge_queue` or bounce the PR back to `ReadyToMerge` / `FixAndShip`.
    for (merge, refresh_epoch, updated_at, mergeability) in [
        (true, 1u64, "2026-12-22T05:00:00Z", "mergeable"), // lagging search index
        (true, 2u64, "2026-12-22T05:06:00Z", "mergeable"), // newer list tick without mergeQueue
        (true, 3u64, "2026-12-22T05:07:00Z", "behind"),    // main moved ahead while queued
        (false, 0u64, "2026-12-22T05:08:00Z", "unknown"),  // full reload with UNKNOWN mergeable
    ] {
        let mut incoming = pr_base.clone();
        incoming.updated_at = updated_at.to_owned();
        incoming.mergeability = mergeability.to_owned();
        incoming.merge_queue = None;
        incoming.auto_merge_enabled = None;
        incoming.auto_merge_method = None;
        if refresh_epoch > 0 {
            s.pr_refresh_epoch = refresh_epoch;
            s.pr_refresh_expected_batches = 1;
            s.pr_refresh_received_batches = 0;
            s.pr_refresh_seen_keys.clear();
        }
        s.apply_event(ClientEvent::PullRequestsLoaded {
            result: crate::protocol::PullRequestListResult {
                entries: vec![incoming],
                ..Default::default()
            },
            merge,
            refresh_epoch,
            next_page: None,
        });
        assert!(
            s.pull_requests[0].merge_queue.is_some(),
            "list refresh ({updated_at}, {mergeability}) must preserve merge_queue"
        );
        assert_eq!(
            classify_pr_lane(&s, &s.pull_requests[0]),
            PrLane::Waiting,
            "queued PR must stay pinned in Waiting lane across list refresh ({updated_at}, {mergeability})"
        );
    }

    // 3. Stale pre-enqueue `PullRequestDetailLoaded` arriving late must NOT wipe `merge_queue`.
    s.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_base.key(),
        detail: Box::new(PullRequestDetail {
            mergeability: "mergeable".to_owned(),
            review_decision: Some("approved".to_owned()),
            updated_at: "2026-12-22T05:00:00Z".to_owned(),
            auto_merge_enabled: Some(false),
            ..test_pr_detail(&pr_base.repository, pr_base.number, "")
        }),
    });
    assert!(s.pull_requests[0].merge_queue.is_some());
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::Waiting);

    // 4. Fresh `detail` showing it was actually dequeued clears `merge_queue` cleanly.
    s.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_base.key(),
        detail: Box::new(PullRequestDetail {
            mergeability: "mergeable".to_owned(),
            review_decision: Some("approved".to_owned()),
            updated_at: "2026-12-22T05:10:00Z".to_owned(),
            auto_merge_enabled: Some(false),
            ..test_pr_detail(&pr_base.repository, pr_base.number, "")
        }),
    });
    assert!(s.pull_requests[0].merge_queue.is_none());
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::ReadyToMerge);

    // 5. Once merged, a lagging `open` list refresh must never regress it back to open.
    s.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_base.key(),
        detail: Box::new(PullRequestDetail {
            state: "merged".to_owned(),
            updated_at: "2026-12-22T05:12:00Z".to_owned(),
            ..test_pr_detail(&pr_base.repository, pr_base.number, "")
        }),
    });
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::Merged);
    let mut lagging_open = pr_base;
    lagging_open.updated_at = "2026-12-22T05:11:00Z".to_owned();
    s.apply_event(ClientEvent::PullRequestsLoaded {
        result: crate::protocol::PullRequestListResult {
            entries: vec![lagging_open],
            ..Default::default()
        },
        merge: false,
        refresh_epoch: 0,
        next_page: None,
    });
    assert_eq!(classify_pr_lane(&s, &s.pull_requests[0]), PrLane::Merged);
}

#[test]
fn pr_status_card_thread_rows_align_open_thread_and_order_working_above_waiting() {
    let mut state = AppState::new_with_fixtures();
    let pr = PullRequestEntry {
        provider: "github".to_owned(),
        project_title: "orders-core-rs".to_owned(),
        mergeability: "conflicting".to_owned(),
        head_branch: "feat/batch-query-index".to_owned(),
        base_branch: "main".to_owned(),
        ..test_pr("proj-acme", "acme/orders-core-rs", 104, "feat(index): batch query index")
    };
    let link = test_pr_link(&pr.repository, pr.number);
    state.threads.push(ThreadShell {
        status: "running".to_owned(),
        activity_run_started_at: Some("2026-12-22T06:00:00Z".into()),
        updated_at: "2026-12-22T06:02:00Z".to_owned(),
        pull_requests: vec![link.clone()],
        ..test_thread("thr-pr-working", "proj-acme", "Resolve conflicts")
    });
    state.threads.push(ThreadShell {
        status: "running".to_owned(),
        blocked_on_thread_wait: Some(true),
        updated_at: "2026-12-22T06:01:00Z".to_owned(),
        pull_requests: vec![link],
        ..test_thread("thr-pr-waiting", "proj-acme", "Simplify batch worker without regressions")
    });
    state.pull_requests.insert(0, pr.clone());
    state.switch_tab(WorkspaceTab::PullRequests);
    state.open_pull_request_entry(&pr);

    let rt = mount_sized(state, 1440.0, 900.0);

    // Every linked thread row consistently shows `Open thread` (aligned in the right column).
    let (open_work_x, work_y) = rt
        .find("pr-page-open-thread/thr-pr-working")
        .expect("working thread row must also render Open thread");
    let (open_wait_x, wait_y) = rt
        .find("pr-page-open-thread/thr-pr-waiting")
        .expect("waiting thread row must render Open thread");
    assert!(
        (open_work_x - open_wait_x).abs() < 1.0,
        "Open thread buttons must align in the same column ({open_work_x} vs {open_wait_x})"
    );
    assert!(
        work_y < wait_y,
        "actively working thread ({work_y}) must stay ordered above waiting thread ({wait_y})"
    );
}

#[test]
fn wrapped_code_block_breaks_long_unbroken_paths_inside_its_bounds() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().expect("selected thread");
    let long_path = "/Users/demo/.t3/userdata/providers/antigravity/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/antigravity-acp/brain/00000000-0000-4000-8000-000000000001/scratch/sample_12h_latest";
    let body = format!("```text\n{long_path}\n```");
    state.timelines.insert(
        tid,
        vec![assistant_msg("msg-long-code", &body)],
    );

    let mut rt = mount_sized(state, 1100.0, 800.0);

    let wrap_key = "cb-wrap/msg-long-code:f0";
    let block_key = "codeblock/msg-long-code:f0";
    assert!(rt.find(wrap_key).is_some(), "wrap button must mount");
    assert!(rt.state.is_code_block_wrapped("msg-long-code:f0"));
    let (_, _, w_wrapped, h_wrapped) =
        rect_of(&rt, block_key).expect("wrapped codeblock mounted");

    // Toggle wrap OFF -> single horizontal scrollable line, shorter than wrapped multi-line height.
    rt.click(wrap_key);
    rt.frame(0.1);
    assert!(!rt.state.is_code_block_wrapped("msg-long-code:f0"));
    let (_, _, _, h_unwrapped) =
        rect_of(&rt, block_key).expect("unwrapped codeblock mounted");
    assert!(
        h_wrapped > h_unwrapped + 12.0,
        "wrapped code block must break long unbroken paths onto multiple lines (wrapped={h_wrapped}, unwrapped={h_unwrapped})"
    );
    assert!(
        w_wrapped <= 860.0,
        "wrapped code block must stay constrained to chat column width, got {w_wrapped}"
    );
}

#[test]
fn window_chrome_enables_drag_regions_and_titlebar_areas_drag_cleanly() {
    // Both windows use explicit `.window_drag()` regions across their custom titlebars, so
    // `drag_regions` must be `true` on macOS to prevent AppKit's native `mouseDownCanMoveWindow`
    // titlebar drag from colliding with `performWindowDragWithEvent:`.
    const {
        assert!(MAIN_WINDOW_CHROME.full_size_content);
        assert!(MAIN_WINDOW_CHROME.drag_regions);
        assert!(POPOUT_WINDOW_CHROME.full_size_content);
        assert!(POPOUT_WINDOW_CHROME.drag_regions);
    }

    let state = AppState::new_with_fixtures();
    let mut rt = mount(state);

    // Rail top & spacer drag regions span the full rail width with no dead side margins.
    for key in ["rail-top-drag", "rail-spacer-drag"] {
        let (x, y, w, h) = rect_of(&rt, key).unwrap_or_else(|| panic!("missing {key}"));
        assert!((w - crate::ui::rail::RAIL_W).abs() < 0.5, "{key} width {w} != RAIL_W");
        rt.pointer_move(x + 2.0, y + h * 0.5);
        rt.pointer_down(x + 2.0, y + h * 0.5);
        assert_eq!(
            rt.take_titlebar_action(),
            Some(rune::TitlebarAction::Drag),
            "pressing edge of {key} must start window drag"
        );
        rt.pointer_up(x + 2.0, y + h * 0.5);
    }

    // Bare toolbar spacer and sidebar titlebar start a window drag.
    for key in ["spacer", "sidebar-titlebar"] {
        let (x, y, w, h) = rect_of(&rt, key).unwrap_or_else(|| panic!("missing {key}"));
        let px = x + w * 0.5;
        let py = y + h * 0.5;
        rt.pointer_move(px, py);
        rt.pointer_down(px, py);
        assert_eq!(
            rt.take_titlebar_action(),
            Some(rune::TitlebarAction::Drag),
            "pressing {key} must start window drag"
        );
        rt.pointer_up(px, py);
    }

    // Interactive buttons inside the toolbar must NOT trigger a window drag.
    let (px, py) = rt.find("palette-toggle").expect("palette-toggle mounted");
    rt.pointer_move(px, py);
    rt.pointer_down(px, py);
    assert_eq!(
        rt.take_titlebar_action(),
        None,
        "pressing toolbar command palette button must not start window drag"
    );
    rt.pointer_up(px, py);
}

#[test]
fn sticky_prompt_bar_appears_when_prompt_scrolls_past_top_and_jumps_back() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    let long_reply = (0..60)
        .map(|i| {
            format!(
                "Paragraph {i}: verifying sticky prompt behavior while scrolling deep into a long assistant response."
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    state.timelines.insert(
        tid.clone(),
        vec![
            user_msg("u-sticky-1", "don't release first. but can you do another run on main?"),
            assistant_msg("a-sticky-1", &long_reply),
        ],
    );

    let mut rt = Runtime::new(state, view, (1280.0, 680.0), Env::new(true, 1.0));
    for i in 0..8 {
        rt.frame(i as f64 / 60.0);
    }

    let bar_rect = rect_of(&rt, "timeline-sticky-prompt")
        .expect("scrolled-past user prompt must stick cleanly at the top of the timeline");
    let stage_rect = rect_of(&rt, "timeline-stage").expect("timeline-stage rect");
    assert!(
        bar_rect.2 >= 400.0 && bar_rect.3 >= 36.0 && bar_rect.3 <= 50.0,
        "single-line sticky prompt card must span the chat column with airy padding: {bar_rect:?}"
    );
    assert!(
        bar_rect.1 - stage_rect.1 >= 10.0 && bar_rect.1 - stage_rect.1 <= 16.0,
        "sticky prompt card must have breathing room below the top chrome ({bar_rect:?} vs {stage_rect:?})"
    );
    let prompt_text_el = rt
        .elements()
        .into_iter()
        .find(|e| {
            e.text
                .as_deref()
                .is_some_and(|t| t.contains("don't release first. but can you do another run on main?"))
        })
        .expect("sticky prompt bar must display the scrolled-past prompt text");
    assert!(
        prompt_text_el.rect[2] >= 200.0,
        "sticky prompt text must have readable width, not collapse to 0px: {:?}",
        prompt_text_el.rect
    );

    // Clicking the sticky prompt scrolls back to the turn so the real bubble returns and the bar hides.
    rt.click("timeline-sticky-prompt");
    for i in 8..45 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(
        rt.state.visible_user_prompts.contains("u-sticky-1"),
        "clicking sticky prompt must bring the full prompt bubble back into view"
    );
    assert!(
        rt.find("timeline-sticky-prompt").is_none(),
        "sticky prompt bar must hide once the prompt bubble is visible again"
    );
}

#[test]
fn sticky_prompt_preserves_bullet_lines_and_toggles_inline_expand() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    let prompt = [
        "- implement the fix above as a PR",
        "- if a swap has no token mint, add a fallback",
        "- add regression unit tests for both cases",
        "- verify release build and clippy",
    ]
    .join("\n");
    let long_reply = (0..60)
        .map(|i| format!("Paragraph {i}: long response pushing the user prompt off-screen."))
        .collect::<Vec<_>>()
        .join("\n\n");
    state.timelines.insert(
        tid.clone(),
        vec![user_msg("u-sticky-bullets", &prompt), assistant_msg("a-sticky-bullets", &long_reply)],
    );

    let mut rt = Runtime::new(state, view, (1280.0, 680.0), Env::new(true, 1.0));
    rt.on_key = Some(handle_key);
    for i in 0..8 {
        rt.frame(i as f64 / 60.0);
    }

    // Collapsed shows lines 1 & 2 preserved separately + "+2 lines" expand chip + jump button.
    let collapsed_rect = rect_of(&rt, "timeline-sticky-prompt").expect("sticky prompt visible");
    assert!(rt.find("timeline-sticky-prompt-expand").is_some());
    assert!(rt.find("timeline-sticky-prompt-jump").is_some());
    assert!(rt.find("timeline-sticky-prompt-expanded").is_none());
    let texts_in_rect = |rt: &Runtime<AppState>, box_r: (f32, f32, f32, f32)| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| {
                e.rect[0] >= box_r.0 - 1.0
                    && e.rect[1] >= box_r.1 - 1.0
                    && e.rect[0] + e.rect[2] <= box_r.0 + box_r.2 + 1.0
                    && e.rect[1] + e.rect[3] <= box_r.1 + box_r.3 + 1.0
            })
            .filter_map(|e| e.text)
            .collect()
    };
    let shown_texts = texts_in_rect(&rt, collapsed_rect);
    assert!(shown_texts.iter().any(|t| t == "- implement the fix above as a PR"));
    assert!(shown_texts.iter().any(|t| t == "- if a swap has no token mint, add a fallback"));
    assert!(shown_texts.iter().any(|t| t == "+2 lines"));
    assert!(
        !shown_texts.iter().any(|t| t.contains("verify release build")),
        "lines 3-4 stay collapsed inside sticky prompt until expanded: {shown_texts:?}"
    );

    // Clicking "+2 lines" expands inline without scrolling away from the current response.
    rt.click("timeline-sticky-prompt-expand");
    for i in 8..14 {
        rt.frame(i as f64 / 60.0);
    }
    let expanded_rect = rect_of(&rt, "timeline-sticky-prompt").expect("sticky prompt stays visible");
    assert!(rt.find("timeline-sticky-prompt-expanded").is_some());
    assert!(
        expanded_rect.3 > collapsed_rect.3 + 20.0,
        "expanding must reveal all lines inline ({expanded_rect:?} vs {collapsed_rect:?})"
    );
    let expanded_texts = texts_in_rect(&rt, expanded_rect);
    assert!(expanded_texts.iter().any(|t| t.contains("add regression unit tests")));
    assert!(expanded_texts.iter().any(|t| t.contains("verify release build")));
    assert!(expanded_texts.iter().any(|t| t == "Less"));

    // Escape collapses back without jumping away.
    rt.key(KeyEvent::from(Key::Escape));
    for i in 14..18 {
        rt.frame(i as f64 / 60.0);
    }
    assert_eq!(rt.state.sticky_prompt_expanded_turn, None);
    assert!(rt.find("timeline-sticky-prompt").is_some());

    // Clicking the jump button scrolls back to the turn and hides the sticky prompt.
    rt.click("timeline-sticky-prompt-jump");
    for i in 18..55 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(rt.state.visible_user_prompts.contains("u-sticky-bullets"));
    assert!(rt.find("timeline-sticky-prompt").is_none());
}

#[test]
fn pending_user_input_suppresses_duplicate_timeline_form_and_deduplicates_option_descriptions() {
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    let repeated = "Grouped stack (6 PRs: core-log, parser-v2, codegen-core)";
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request",
            "id": "ui-dup",
            "requestId": "req-dup",
            "status": "waiting",
            "responseMode": "message",
            "questions": [
                {
                    "id": "q1",
                    "header": "Question 1",
                    "question": "How granular should the PR breakdown be?",
                    "options": [
                        { "label": repeated, "description": repeated },
                        { "label": "Single PR", "description": "Combine everything into one PR" }
                    ]
                }
            ]
        }),
        &[],
    )
    .expect("parse user_input_request");
    state.timelines.insert(tid, vec![item]);

    let mut rt = mount_sized(state, 1280.0, 820.0);

    assert!(
        rt.find("composer-user-input-panel").is_some(),
        "composer question panel must own pending user_input_request"
    );
    assert!(
        rt.find("qopt/req-dup/q1/0").is_none() && rt.find("submit-answers/req-dup").is_none(),
        "timeline must not duplicate interactive question options/submit while composer panel owns the request"
    );
    let label_hits = rt
        .elements()
        .iter()
        .filter(|e| e.text.as_deref() == Some(repeated))
        .count();
    assert_eq!(
        label_hits, 1,
        "identical option description must be suppressed so option text renders only once"
    );

    // Collapsing the composer drawer reveals an expand button on the compact timeline card.
    rt.click("composer-ui-toggle");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("open-composer-question/req-dup").is_some(),
        "collapsing composer panel must expose quick restore button on timeline card"
    );
    rt.click("open-composer-question/req-dup");
    rt.frame(2.0 / 60.0);
    assert!(rt.find("composer-qopt/q1/0").is_some());
}

#[test]
fn completed_user_input_wraps_long_answer_and_collapses_duplicate_steer_echo_message() {
    let q1 = "How granular should the PR breakdown be?";
    let a1 = "Grouped stack (6 PRs: core-log, parser-v2+framework+lexer-v2, codegen-core, cache-lru+index, metrics+tracing, cli+docs+examples)";
    let q2 = "How should the PRs be created and stacked?";
    let a2 = "(Recommended) Open as Draft PRs on GitHub (linear stack, with core-log independent on main)";
    let echo_text = format!("{q1}\n{a1}\n\n{q2}\n{a2}");

    let projection: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "thread": { "id": "thr-echo", "title": "PR Breakdown" },
        "turnItems": [
            {
                "id": "u-origin",
                "type": "user_message",
                "messageId": "m-origin",
                "text": "Plan the PR stack for all modules"
            },
            {
                "id": "ui-1",
                "type": "user_input_request",
                "requestId": "req-echo",
                "status": "completed",
                "responseMode": "message",
                "questions": [
                    { "id": "q1", "header": "Question 1", "question": q1, "options": [{ "label": a1 }] },
                    { "id": "q2", "header": "Question 2", "question": q2, "options": [{ "label": a2 }] }
                ],
                "questionAnswer": {
                    "answers": { "q1": a1, "q2": a2 }
                }
            },
            {
                "id": "u-echo",
                "type": "user_message",
                "messageId": "m-echo",
                "inputIntent": "steer",
                "text": echo_text
            },
            {
                "id": "a-after",
                "type": "assistant_message",
                "messageId": "ma-after",
                "text": "I'll split the work into 6 draft PRs."
            }
        ]
    }))
    .expect("deserialize projection");

    let (items, _) = crate::protocol::extract_timeline_with_runs(&projection);
    assert_eq!(
        items
            .iter()
            .filter(|it| matches!(it, TimelineItem::UserMessage { .. }))
            .count(),
        1,
        "synthetic message-mode Q&A echo user_message must be collapsed into the completed question card"
    );
    assert!(
        items
            .iter()
            .any(|it| matches!(it, TimelineItem::UserInputRequest { answered_map, .. } if answered_map.get("q1").map(String::as_str) == Some(a1))),
        "completed question card must preserve recorded answers"
    );

    // Also verify live WS ordering where echo arrives before RuntimeRequestUpdated fills answers.
    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    let pending_q = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "id": "ui-live",
            "type": "user_input_request",
            "requestId": "req-live",
            "status": "waiting",
            "responseMode": "message",
            "questions": [
                { "id": "q1", "header": "Question 1", "question": q1, "options": [{ "label": a1 }] },
                { "id": "q2", "header": "Question 2", "question": q2, "options": [{ "label": a2 }] }
            ]
        }),
        &[],
    )
    .unwrap();
    state.timelines.insert(tid.clone(), vec![pending_q]);
    state.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: tid.clone(),
        item: Box::new(TimelineItem::UserMessage {
            id: "u-live-echo".to_owned(),
            message_id: "m-live-echo".to_owned(),
            text: echo_text,
            attachments: Vec::new(),
            timestamp: "2026-12-23T07:55:00Z".to_owned(),
            automation: None,
        }),
        run_id: None,
    });
    let live_items = state.timelines.get(&tid).unwrap();
    assert_eq!(live_items.len(), 1, "live WS Q&A echo must collapse immediately");
    match &live_items[0] {
        TimelineItem::UserInputRequest {
            status,
            answered_map,
            ..
        } => {
            assert_eq!(status, "completed");
            assert_eq!(answered_map.get("q1").map(String::as_str), Some(a1));
            assert_eq!(answered_map.get("q2").map(String::as_str), Some(a2));
        }
        other => panic!("expected UserInputRequest, got {other:?}"),
    }

    // Verify long answer text wraps cleanly inside the completed card bounds (never overflows right edge).
    let rt = mount_sized(state, 920.0, 720.0);
    let card_rect = rect_of(&rt, "item/ui-live").expect("completed question card rect");
    let ans_el = rt
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref() == Some(a1))
        .expect("rendered answer element");
    assert!(
        ans_el.rect[0] + ans_el.rect[2] <= card_rect.0 + card_rect.2 + 1.0,
        "completed answer text ({:?}) must wrap within card right edge ({:?})",
        ans_el.rect,
        card_rect
    );
}

#[test]
fn thread_context_menu_add_to_group_shows_all_groups_and_surfaces_newly_created_group() {
    let mut state = AppState::new_with_fixtures();
    let proj_id = state.projects[0].id.clone();
    let group_names = [
        "Adapter Cleanup",
        "Audit Logs",
        "Codebase Refactoring",
        "Improve Performance",
        "Investigate Latency",
        "Investigate Memory",
        "Investigate Spikes",
        "Orders Core Audit",
        "Reduce Latency",
        "Simplify Scheduler",
    ];
    for (idx, name) in group_names.iter().enumerate() {
        let mut t = state.threads[0].clone();
        t.id = format!("thr-grp-{idx}");
        t.project_id = proj_id.clone();
        t.title = format!("Thread {idx}");
        t.pinned_at = None;
        t.settled_at = None;
        t.archived_at = None;
        t.snoozed_until = None;
        t.status = "idle".to_owned();
        t.group = Some(Box::new(crate::protocol::ThreadGroup {
            id: format!("grp-{idx}"),
            name: (*name).to_owned(),
        }));
        state.threads.push(t);
    }

    // Add two ungrouped threads: one to host a newly created group, one whose context menu we open.
    let mut t_seed = state.threads[0].clone();
    t_seed.id = "thr-new-grp-seed".to_owned();
    t_seed.project_id = proj_id.clone();
    t_seed.title = "Zeta fresh group".to_owned();
    t_seed.pinned_at = None;
    t_seed.settled_at = None;
    t_seed.archived_at = None;
    t_seed.snoozed_until = None;
    t_seed.status = "idle".to_owned();
    t_seed.group = None;
    state.threads.push(t_seed);

    let mut t_free = state.threads[0].clone();
    t_free.id = "thr-ungrouped-target".to_owned();
    t_free.project_id = proj_id;
    t_free.title = "Ungrouped thread".to_owned();
    t_free.pinned_at = None;
    t_free.settled_at = None;
    t_free.archived_at = None;
    t_free.snoozed_until = None;
    t_free.status = "idle".to_owned();
    t_free.group = None;
    state.threads.push(t_free);

    // Create a brand new group whose name is alphabetically last ("Zeta fresh group").
    state.create_new_group_for_thread("thr-new-grp-seed");
    let new_gid = state
        .thread_by_id("thr-new-grp-seed")
        .and_then(|t| t.group.as_ref())
        .expect("newly created group")
        .id
        .clone();

    let groups = state.existing_thread_groups();
    assert_eq!(groups.first().map(|g| g.id.as_str()), Some(new_gid.as_str()));
    assert!(
        groups.iter().any(|g| g.name == "Reduce Latency")
            && groups.iter().any(|g| g.name == "Simplify Scheduler"),
        "all groups beyond the first 8 alphabetically must be returned"
    );

    let mut rt = mount_sized(state, 1280.0, 820.0);
    let (rx, ry) = rt
        .find("thread/thr-ungrouped-target")
        .expect("ungrouped target thread row");
    rt.secondary_down(rx, ry);
    rt.secondary_up(rx, ry);
    rt.frame(1.0 / 60.0);

    let ctx_menu = rt.popup_menu().expect("native thread context menu");
    let group_sub = harness::popup_submenu(ctx_menu, "Add to group")
        .expect("Add to group cascading submenu");
    let direct_ids = harness::popup_direct_item_ids(group_sub);
    assert_eq!(
        direct_ids.first().copied(),
        Some(format!("group:{new_gid}").as_str()),
        "newly created group must appear first inside Add to group submenu"
    );
    assert!(
        direct_ids.contains(&"group:grp-8") && direct_ids.contains(&"group:grp-9"),
        "groups past index 8 (Reduce Latency, Simplify Scheduler) must not be truncated: {direct_ids:?}"
    );
    assert!(
        direct_ids.contains(&"group:new"),
        "Add to group submenu must include New group…"
    );

    // Picking the newly created group assigns the thread to it.
    rt.resolve_popup(Some(&format!("group:{new_gid}"))).unwrap();
    rt.frame(2.0 / 60.0);
    assert_eq!(
        rt.state
            .thread_by_id("thr-ungrouped-target")
            .and_then(|t| t.group.as_ref())
            .map(|g| g.id.as_str()),
        Some(new_gid.as_str())
    );
}

#[test]
fn sidebar_drag_and_drop_moves_thread_into_and_out_of_groups() {
    let mut state = AppState::new_with_fixtures();
    let proj_id = state.projects[0].id.clone();
    state.threads.clear();

    let make_thread = |id: &str, title: &str, updated: &str, group: Option<crate::protocol::ThreadGroup>| {
        ThreadShell {
            updated_at: updated.to_owned(),
            group: group.map(Box::new),
            ..test_thread(id, &proj_id, title)
        }
    };
    let alpha = crate::protocol::ThreadGroup {
        id: "grp-alpha".to_owned(),
        name: "Alpha Work".to_owned(),
    };
    state.threads.push(make_thread(
        "thr-a1",
        "Alpha Member",
        "2026-12-23T07:50:00Z",
        Some(alpha.clone()),
    ));
    state.threads.push(make_thread(
        "thr-free",
        "Standalone Task",
        "2026-12-23T07:45:00Z",
        None,
    ));
    state.collapsed_groups.insert("active:grp-alpha".to_owned());
    state.select_thread("thr-free".to_owned());

    let mut rt = mount_sized(state, 1280.0, 820.0);

    // 1. Drag ungrouped thread onto the collapsed group header -> moves into group & expands it!
    let (fx, fy) = rt.find("thread/thr-free").expect("standalone thread card");
    let (gx, gy) = rt
        .find("group/active:grp-alpha")
        .expect("group header row");
    rt.pointer_move(fx, fy);
    rt.pointer_down(fx, fy);
    rt.pointer_move(fx, fy - 12.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(gx, gy);
    rt.frame(2.0 / 60.0);
    assert_eq!(
        rt.state.sidebar_drag_target,
        Some(crate::app::SidebarDropTarget::Group("grp-alpha".to_owned())),
        "dragging over a target group must highlight that group"
    );
    rt.pointer_up(gx, gy);
    rt.frame(3.0 / 60.0);
    assert_eq!(
        rt.state
            .thread_by_id("thr-free")
            .and_then(|t| t.group.as_ref())
            .map(|g| g.id.as_str()),
        Some("grp-alpha"),
        "dropping onto group header must add thread to group"
    );
    assert!(
        !rt.state.collapsed_groups.contains("active:grp-alpha"),
        "dropping into a collapsed group must expand it so the dropped thread is visible"
    );

    // 2. Drag the now-grouped thread onto the ungroup drop zone -> removes it from the group!
    let (mx, my) = rt.find("thread/thr-free").expect("grouped member card");
    rt.pointer_move(mx, my);
    rt.pointer_down(mx, my);
    rt.pointer_move(mx, my - 12.0);
    rt.frame(4.0 / 60.0);
    let drop_zone_rect = rect_of(&rt, "sidebar-ungroup-drop-zone")
        .expect("ungroup drop zone must appear while dragging a grouped thread");
    assert!(
        drop_zone_rect.2 >= 160.0 && drop_zone_rect.3 <= 44.0,
        "ungroup drop zone must span horizontally across the bottom of the sidebar: {drop_zone_rect:?}"
    );
    let (ux, uy) = (
        drop_zone_rect.0 + drop_zone_rect.2 * 0.5,
        drop_zone_rect.1 + drop_zone_rect.3 * 0.5,
    );
    rt.pointer_move(ux, uy);
    rt.frame(5.0 / 60.0);
    assert_eq!(
        rt.state.sidebar_drag_target,
        Some(crate::app::SidebarDropTarget::Ungroup)
    );
    rt.pointer_up(ux, uy);
    rt.frame(6.0 / 60.0);
    assert!(
        rt.state
            .thread_by_id("thr-free")
            .and_then(|t| t.group.as_ref())
            .is_none(),
        "dropping grouped thread onto ungroup zone must remove it from its group"
    );

    // 3. Dragging a grouped thread slightly over its own group header is a safe no-op.
    let (ax, ay) = rt.find("thread/thr-a1").expect("alpha member card");
    let (gx2, gy2) = rt.find("group/active:grp-alpha").expect("group header");
    rt.pointer_move(ax, ay);
    rt.pointer_down(ax, ay);
    rt.pointer_move(ax, ay - 12.0);
    rt.frame(7.0 / 60.0);
    rt.pointer_move(gx2, gy2);
    rt.frame(8.0 / 60.0);
    rt.pointer_up(gx2, gy2);
    rt.frame(9.0 / 60.0);
    assert_eq!(
        rt.state
            .thread_by_id("thr-a1")
            .and_then(|t| t.group.as_ref())
            .map(|g| g.id.as_str()),
        Some("grp-alpha"),
        "releasing a thread over its own group must keep it in that group"
    );
}

#[test]
fn pr_project_filter_dropdown_has_unique_backdrop_key() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::PullRequests);
    state.toggle_pr_project_menu();
    let rt = mount_sized(state, 1280.0, 820.0);

    let backdrops: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("pr-proj-dropdown-backdrop"))
        })
        .collect();
    assert_eq!(
        backdrops.len(),
        1,
        "PR project filter dropdown must emit exactly one pr-proj-dropdown-backdrop key, got: {:?}",
        backdrops.iter().map(|e| &e.key).collect::<Vec<_>>()
    );
    assert_eq!(backdrops[0].key.as_deref(), Some("pr-proj-dropdown-backdrop"));
}

#[test]
fn compaction_command_and_compaction_items_render_like_electron_without_user_bubble() {
    let projection: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "thread": { "id": "thr-compact", "title": "Compaction test" },
        "turnItems": [
            {
                "id": "u-1",
                "type": "user_message",
                "messageId": "m-1",
                "runId": "run-1",
                "text": "Investigate #3886"
            },
            {
                "id": "a-1",
                "type": "assistant_message",
                "messageId": "ma-1",
                "runId": "run-1",
                "text": "Should I fix #3886 now?"
            },
            {
                "id": "u-compact-1",
                "type": "user_message",
                "messageId": "m-compact-1",
                "runId": "run-compact-1",
                "text": "/compact"
            },
            {
                "id": "cmp-1",
                "type": "compaction",
                "runId": "run-compact-1",
                "status": "completed",
                "beforeTokenCount": 180000,
                "afterTokenCount": 42000
            },
            {
                "id": "u-compact-2",
                "type": "user_message",
                "messageId": "m-compact-2",
                "runId": "run-compact-2",
                "text": "  /COMPACT  "
            },
            {
                "id": "u-2",
                "type": "user_message",
                "messageId": "m-2",
                "runId": "run-2",
                "text": "yes fix #3886 and rerun the benchmark"
            }
        ]
    }))
    .expect("deserialize compaction projection");

    let (items, _) = crate::protocol::extract_timeline_with_runs(&projection);
    let user_texts: Vec<&str> = items
        .iter()
        .filter_map(|it| match it {
            TimelineItem::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        user_texts,
        vec!["Investigate #3886", "yes fix #3886 and rerun the benchmark"],
        "bare /compact commands must never render as user message bubbles"
    );

    let compactions: Vec<&TimelineItem> = items
        .iter()
        .filter(|it| matches!(it, TimelineItem::Compaction { .. }))
        .collect();
    assert_eq!(
        compactions.len(),
        2,
        "run-compact-1 merges into its compaction item and standalone /compact becomes a quiet compaction row"
    );

    let mut state = AppState::new_with_fixtures();
    let tid = "thr-ws-backpressure".to_owned();
    state.select_thread(tid.clone());
    state.timelines.insert(tid, items);
    let rt = mount_sized(state, 1280.0, 820.0);

    assert!(
        shows_text(&rt, "Context compacted"),
        "compaction row must display Electron's quiet `Context compacted` label"
    );
    assert!(
        shows_text(&rt, "(180k → 42k tokens)"),
        "compaction row with token counts must display the before -> after token delta"
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.trim().eq_ignore_ascii_case("/compact"))),
        "raw /compact text must not appear in the timeline"
    );
}

#[test]
fn sidebar_group_drag_supports_cmd_z_undo_redo_and_preserves_composer_undo() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();
    state.threads.clear();

    let alpha = crate::protocol::ThreadGroup {
        id: "grp-alpha".to_owned(),
        name: "Alpha group".to_owned(),
    };
    let beta = crate::protocol::ThreadGroup {
        id: "grp-beta".to_owned(),
        name: "Beta group".to_owned(),
    };
    let make_thread = |id: &str, title: &str, group: Option<crate::protocol::ThreadGroup>| {
        ThreadShell {
            group: group.map(Box::new),
            updated_at: "2026-12-23T12:00:00Z".to_owned(),
            ..test_thread(id, &project_id, title)
        }
    };
    state.threads.push(make_thread("thr-a1", "Alpha one", Some(alpha.clone())));
    state.threads.push(make_thread("thr-a2", "Alpha two", Some(alpha.clone())));
    state.threads.push(make_thread("thr-b1", "Beta one", Some(beta.clone())));
    state.threads.push(make_thread("thr-free", "Standalone thread", None));
    state.select_thread("thr-free".to_owned());

    let mut rt = mount_sized(state, 1280.0, 820.0);
    rt.on_key = Some(handle_key);

    // Put an active draft in the focused composer before dragging a sidebar thread.
    rt.update(|s, tx| {
        s.composer = rune::TextEdit::new("keep my draft");
        s.composer.focused = true;
        tx.focus("composer-input", false);
    });
    rt.frame(1.0 / 60.0);

    // 1. Drag thr-free into grp-alpha -> drops into group, shows Undo button, blurs composer.
    let (fx, fy) = rt.find("thread/thr-free").expect("standalone thread card");
    let (gx, gy) = rt.find("group/active:grp-alpha").expect("alpha group header");
    rt.pointer_move(fx, fy);
    rt.pointer_down(fx, fy);
    rt.pointer_move(fx, fy - 12.0);
    rt.frame(2.0 / 60.0);
    rt.pointer_move(gx, gy);
    rt.frame(3.0 / 60.0);
    rt.pointer_up(gx, gy);
    rt.frame(4.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-free").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-alpha")
    );
    assert!(
        rt.find("banner-notice-undo").is_some(),
        "dropping a thread into a group must show an inline Undo action in the toast"
    );
    assert!(!rt.state.composer.focused, "dropping a sidebar thread must blur the composer");

    let cmd_z = |shift: bool| key_ev(Key::Command('z'), true, shift, false);

    // 2. Press ⌘Z -> undoes the drag and keeps the composer draft untouched!
    rt.key(cmd_z(false));
    rt.frame(5.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-free").and_then(|t| t.group.as_ref()),
        None,
        "⌘Z immediately after drag-and-drop must restore thread to ungrouped"
    );
    assert_eq!(
        rt.state.composer.text, "keep my draft",
        "sidebar ⌘Z must never alter the composer draft"
    );

    // 3. Press ⇧⌘Z -> redoes the drag back into grp-alpha!
    rt.key(cmd_z(true));
    rt.frame(6.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-free").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-alpha"),
        "⇧⌘Z must redo the undone sidebar group move"
    );

    // 4. Click the toast Undo button -> undoes back to ungrouped!
    rt.click("banner-notice-undo");
    rt.frame(7.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-free").and_then(|t| t.group.as_ref()),
        None,
        "clicking Undo on the toast must revert the group change"
    );

    // 5. Move thr-a1 -> grp-beta, then select another thread (auto-focusing untouched empty composer):
    //    ⌘Z still undoes the group move!
    rt.update(|s, _| {
        s.drop_thread_into_group("thr-a1", beta.clone(), None);
        s.composer = rune::TextEdit::new("");
        s.select_thread("thr-b1".to_owned());
    });
    rt.frame(8.0 / 60.0);
    assert!(rt.state.composer.focused && rt.state.composer.text.is_empty());
    rt.key(cmd_z(false));
    rt.frame(9.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-a1").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-alpha"),
        "⌘Z in an untouched empty composer must still undo the recent sidebar group move"
    );

    // 6. Now move thr-a1 -> grp-beta, focus composer and type text, then press ⌘Z twice:
    //    composer undoes its own text and spamming ⌘Z past empty must NEVER touch sidebar groups!
    rt.update(|s, tx| {
        s.drop_thread_into_group("thr-a1", beta.clone(), None);
        s.composer = rune::TextEdit::new("");
        s.composer.focused = true;
        tx.focus("composer-input", false);
    });
    rt.frame(10.0 / 60.0);
    rt.key(KeyEvent::from(Key::Text("x".into())));
    rt.frame(11.0 / 60.0);
    assert_eq!(rt.state.composer.text, "x");
    rt.key(cmd_z(false));
    rt.frame(12.0 / 60.0);
    assert_eq!(rt.state.composer.text, "", "first ⌘Z must undo typed text");
    rt.key(cmd_z(false));
    rt.frame(13.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-a1").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-beta"),
        "spamming ⌘Z inside an edited composer must never undo sidebar group moves"
    );

    // 7. Ungrouping an entire group is undone atomically with a single ⌘Z.
    rt.update(|s, tx| {
        s.ungroup_threads("grp-beta");
        s.blur_for_sidebar_action(tx);
    });
    rt.frame(14.0 / 60.0);
    assert_eq!(rt.state.thread_by_id("thr-a1").and_then(|t| t.group.as_ref()), None);
    assert_eq!(rt.state.thread_by_id("thr-b1").and_then(|t| t.group.as_ref()), None);
    rt.key(cmd_z(false));
    rt.frame(15.0 / 60.0);
    assert_eq!(
        rt.state.thread_by_id("thr-a1").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-beta")
    );
    assert_eq!(
        rt.state.thread_by_id("thr-b1").and_then(|t| t.group.as_ref()).map(|g| g.id.as_str()),
        Some("grp-beta")
    );
}

#[test]
fn pr_page_cmd_enter_starts_an_agent_and_enter_only_writes_its_prompt() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();
    let make_pr = |number: u64, title: &str| PullRequestEntry {
        provider: "github".to_owned(),
        head_branch: format!("fix/pr-{number}"),
        base_branch: "main".to_owned(),
        project_title: "shop".to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "dev".to_owned(),
            name: None,
        })),
        updated_at: "2026-12-23T12:00:00Z".to_owned(),
        mergeability: "conflicting".to_owned(),
        ..test_pr(&project_id, "acme/shop", number, title)
    };
    let pr1 = make_pr(901, "Fix conflicts with Enter");
    let pr2 = make_pr(902, "Fix conflicts with Cmd+Enter");
    state.pull_requests = vec![pr1.clone(), pr2.clone()].into();
    state.switch_tab(WorkspaceTab::PullRequests);
    state.open_pull_request_entry(&pr1);
    let initial_threads = state.threads.len();

    let mut rt = mount_sized(state, 1280.0, 820.0);
    rt.on_key = Some(handle_key);

    // Plain Enter must NOT trigger while pr-search-input is focused.
    rt.update(|s, tx| {
        s.pr_search_query.focused = true;
        tx.focus("pr-search-input", false);
    });
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(2.0 / 60.0);
    assert_eq!(
        rt.state.threads.len(),
        initial_threads,
        "Enter while PR search input is focused must not start a background agent"
    );

    // Plain Enter must NOT trigger while the PR filter dropdown is open.
    rt.update(|s, tx| {
        s.pr_search_query.focused = false;
        tx.blur();
        s.pr_project_menu_open = true;
    });
    rt.frame(3.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(4.0 / 60.0);
    assert_eq!(
        rt.state.threads.len(),
        initial_threads,
        "Enter while PR filter dropdown is open must not start a background agent"
    );

    // ⌘Enter, and Ctrl+Enter, start the agent in the background and stay on the page.
    rt.update(|s, _| s.pr_project_menu_open = false);
    rt.frame(5.0 / 60.0);
    rt.key(key_ev(Key::Enter, true, false, false));
    rt.frame(6.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert_eq!(
        rt.state.threads.len(),
        initial_threads + 1,
        "⌘+Enter on PR view must start a background agent thread for PR #901"
    );
    assert!(
        rt.state
            .remembered_thread_for_pr(&pr1)
            .is_some_and(ThreadShell::is_busy),
        "PR #901 background thread must be running"
    );

    // Plain Enter is what a press on the button is: the prompt is there to send, and nothing runs.
    rt.update(|s, _| s.open_pull_request_entry(&pr2));
    rt.frame(7.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(8.0 / 60.0);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    let draft = rt.state.selected_thread.clone().expect("a thread to send it in");
    assert!(rt.state.composer.text.contains("902"), "{}", rt.state.composer.text);
    assert!(rt.state.timelines.get(&draft).is_none_or(|v| v.is_empty()), "nothing was sent");
    assert!(
        rt.state.thread_by_id(&draft).is_some_and(|t| !t.is_busy()),
        "no agent may run before the user sends the prompt"
    );
}

#[test]
fn side_chat_text_selection_matches_main_thread_anchored_cite_and_citation_chips() {
    let mut state = AppState::new_with_fixtures();
    state.start_side_chat(None);
    let side_tid = state
        .active_right_panel_side_chat_id()
        .expect("active side chat")
        .to_owned();
    state.timelines.insert(
        side_tid.clone(),
        vec![
            user_msg("sc-u-1", "Is the build still running?"),
            assistant_msg("sc-a-1", "Yes, but slowly. The machine is busy with four other sessions building right now."),
        ],
    );

    let mut rt = mount(state);
    rt.on_key = Some(handle_key);

    // 1. Real pointer drag across side-chat assistant prose anchors the SAME `Cite` toolbar right
    //    above the selection (not a bottom-pinned `Quote` pill) without a redundant `Side chat` button.
    let asst_rect = rt
        .elements()
        .into_iter()
        .find(|el| el.text.as_deref().is_some_and(|t| t.contains("The machine is busy")))
        .expect("side chat assistant markdown element")
        .rect;
    let drag_y = asst_rect[1] + 8.0;
    let drag_x0 = asst_rect[0] + 10.0;
    let drag_x1 = asst_rect[0] + (asst_rect[2] * 0.65).max(100.0);
    rt.pointer_down(drag_x0, drag_y);
    rt.pointer_move(drag_x1, drag_y);
    rt.pointer_up(drag_x1, drag_y);
    rt.frame(1.0 / 60.0);
    rt.frame(2.0 / 60.0);

    let selected = rt
        .state
        .selected_assistant_quote
        .as_ref()
        .expect("pointer drag in side chat must populate selected_assistant_quote");
    assert_eq!(selected.thread_id, side_tid);
    assert!(!selected.marks.is_empty());

    let toolbar_rect = rect_of(&rt, "selection-quote-toolbar")
        .expect("anchored selection toolbar must appear in side chat");
    assert!(
        (toolbar_rect.1 - asst_rect[1]).abs() < 100.0,
        "side chat selection toolbar must anchor right above selection, not bottom fallback: {toolbar_rect:?} vs {asst_rect:?}"
    );
    assert!(
        shows_text(&rt, "Cite"),
        "side chat selection toolbar must show `Cite` like the main thread"
    );
    assert!(
        !shows_text(&rt, "Quote"),
        "side chat selection toolbar must not show the legacy `Quote` label"
    );
    assert!(
        rt.find("selection-quote-side-chat").is_none(),
        "side chat selection toolbar should not offer nested `Side chat`"
    );

    // 2. Clicking `Cite` opens the exact same inline citation comment popover targeted to the side chat.
    rt.click("selection-quote-reply");
    rt.frame(3.0 / 60.0);
    let ed = rt
        .state
        .citation_editor
        .as_ref()
        .expect("clicking Cite in side chat must open inline citation comment editor");
    assert_eq!(ed.target, crate::app::CitationTarget::SideChat(side_tid.clone()));
    assert!(!ed.marks.is_empty());
    assert!(rt.find("citation-comment-popover").is_some());

    // 3. Typing a comment and pressing Enter saves a structured citation chip into the side chat
    //    composer without touching the main thread composer.
    rt.update(|s, _| {
        s.citation_comment_input = TextEdit::new("pause the others");
        s.citation_comment_input.focused = true;
    });
    rt.frame(4.0 / 60.0);
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(5.0 / 60.0);
    assert!(rt.state.citation_editor.is_none());
    assert!(rt.state.composer_citations.is_empty(), "main composer citations must stay untouched");
    let sc_cits = rt
        .state
        .side_chat_citations
        .get(&side_tid)
        .expect("side chat citation chip must be saved");
    assert_eq!(sc_cits.len(), 1);
    assert_eq!(sc_cits[0].comment.as_deref(), Some("pause the others"));
    assert!(
        rt.find(&format!("side-chat-citation/{side_tid}/0")).is_some(),
        "saved citation chip must render inside the side chat composer"
    );

    // 4. Sending from the side chat (even with empty text box) serializes the citation and clears the chip.
    rt.click(&format!("side-chat-send/{side_tid}"));
    rt.frame(6.0 / 60.0);
    assert!(
        rt.state.side_chat_citations.get(&side_tid).is_none_or(Vec::is_empty),
        "sending side chat message must clear attached citations"
    );
    let sent_user_text = rt
        .state
        .timelines
        .get(&side_tid)
        .and_then(|items| {
            items.iter().rev().find_map(|it| match it {
                TimelineItem::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
        })
        .expect("sent user message in side chat timeline");
    let parsed_cits: Vec<_> = crate::protocol::split_message_with_citations(sent_user_text)
        .into_iter()
        .filter_map(|seg| match seg {
            crate::protocol::UserMessageSegment::Citation(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(
        parsed_cits.len(),
        1,
        "sent side chat message must contain structured assistant citation markup: {sent_user_text}"
    );
    assert_eq!(
        parsed_cits[0].comment.as_deref(),
        Some("pause the others"),
        "sent side chat citation must preserve the comment cleanly"
    );
}

#[test]
fn toggling_right_panel_hides_thread_details_even_on_wide_window() {
    let mut state = AppState::new(false);
    state.load_preview_fixtures();
    // Wide window where stage_w stays > 990px even when the right panel is docked.
    let mut rt = mount_sized(state, 2200.0, 900.0);

    assert!(rt.state.thread_workspace_card_open);
    assert!(rt.find("thread-workspace-card").is_some());

    // Toggling the right panel open hides Thread Details immediately, even on an ultrawide screen.
    rt.update(|s, _| s.toggle_right_panel());
    for i in 1..15 {
        rt.frame(i as f64 / 60.0);
    }
    assert!(rt.state.is_right_panel_open());
    assert!(!rt.state.thread_workspace_card_open);
    assert!(
        rt.find("thread-workspace-card").is_none(),
        "thread details card must disappear when the right panel opens via toggle_right_panel"
    );
    assert!(
        !rt.state.thread_card_fits.get(),
        "thread details must stay out of inline mode while right panel is open"
    );

    // Switching back to a thread whose right panel is open also keeps inline Thread Details hidden.
    let tid_a = rt.state.selected_thread.clone().expect("thread A");
    let tid_b = rt
        .state
        .threads
        .iter()
        .find(|t| t.id != tid_a && t.is_listed())
        .expect("thread B")
        .id
        .clone();
    rt.update(|s, _| {
        s.select_thread(tid_b.clone());
        s.thread_workspace_card_open = true;
    });
    rt.frame(16.0 / 60.0);
    assert!(rt.find("thread-workspace-card").is_some());

    rt.update(|s, _| s.select_thread(tid_a.clone()));
    rt.frame(17.0 / 60.0);
    assert!(rt.state.is_right_panel_open());
    assert!(
        rt.find("thread-workspace-card").is_none(),
        "switching to a thread with an open right panel must hide inline thread details"
    );
}

#[test]
fn sidebar_drag_reorders_threads_group_members_whole_groups_and_pins_with_undo() {
    let mut state = AppState::new_with_fixtures();
    let proj_id = state.projects[0].id.clone();
    let grp_alpha = crate::protocol::ThreadGroup {
        id: "grp-alpha".to_owned(),
        name: "Alpha".to_owned(),
    };
    let make_thread = |id: &str,
                       title: &str,
                       updated_at: &str,
                       group: Option<crate::protocol::ThreadGroup>,
                       pinned_at: Option<&str>,
                       settled: bool| {
        ThreadShell {
            created_at: updated_at.to_owned(),
            updated_at: updated_at.to_owned(),
            latest_run_completed_at: Some(updated_at.into()),
            group: group.map(Box::new),
            pinned_at: pinned_at.map(Box::<str>::from),
            settled_override: settled.then(|| "settled".into()),
            ..test_thread(id, &proj_id, title)
        }
    };
    state.threads = vec![
        make_thread("p1", "Pinned One", "2026-12-23T09:50:00Z", None, Some("2026-12-23T09:50:00Z"), false),
        make_thread("p2", "Pinned Two", "2026-12-23T09:40:00Z", None, Some("2026-12-23T09:40:00Z"), false),
        // Settled member with a very recent timestamp to verify dragging the group down still sticks.
        make_thread("a-settled", "Alpha Settled", "2026-12-23T09:59:00Z", Some(grp_alpha.clone()), None, true),
        make_thread("a1", "Alpha One", "2026-12-23T09:30:00Z", Some(grp_alpha.clone()), None, false),
        make_thread("a2", "Alpha Two", "2026-12-23T09:20:00Z", Some(grp_alpha.clone()), None, false),
        make_thread("a3", "Alpha Three", "2026-12-23T09:10:00Z", Some(grp_alpha.clone()), None, false),
        make_thread("s1", "Standalone One", "2026-12-23T09:05:00Z", None, None, false),
        make_thread("s2", "Standalone Two", "2026-12-23T09:00:00Z", None, None, false),
    ]
    .into();
    state.selected_thread = Some("a1".to_owned());

    let mut rt = Runtime::new(state, view, (1280.0, 900.0), Env::new(true, 1.0));
    let mut t = 0.0;
    rt.frame(t);

    let drag_between = |rt: &mut Runtime<AppState>, t: &mut f64, from: (f32, f32), to: (f32, f32)| {
        rt.pointer_move(from.0, from.1);
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(from.0, from.1 - 12.0);
        *t += 1.0 / 60.0;
        rt.frame(*t);
        rt.pointer_move(to.0, to.1);
        *t += 1.0 / 60.0;
        rt.frame(*t);
        rt.pointer_up(to.0, to.1);
        for _ in 0..45 {
            *t += 1.0 / 60.0;
            rt.frame(*t);
        }
    };

    let active_ids = |rt: &Runtime<AppState>| -> Vec<String> {
        rt.state
            .partition_lab_threads()
            .active
            .into_iter()
            .map(|t| t.id.clone())
            .collect()
    };
    let pinned_ids = |rt: &Runtime<AppState>| -> Vec<String> {
        rt.state
            .partition_lab_threads()
            .pinned
            .into_iter()
            .map(|t| t.id.clone())
            .collect()
    };

    assert_eq!(pinned_ids(&rt), vec!["p1", "p2"]);
    assert_eq!(active_ids(&rt), vec!["a1", "a2", "a3", "s1", "s2"]);

    // 1. Reorder inside group: drag `a3` onto the top quarter of `a1` -> `[a3, a1, a2, s1, s2]`.
    let from = rt.find("thread/a3").expect("a3 card");
    let a1_rect = rect_of(&rt, "group-member/a1").expect("a1 member row");
    drag_between(&mut rt, &mut t, from, (a1_rect.0 + a1_rect.2 * 0.5, a1_rect.1 + a1_rect.3 * 0.2));
    assert_eq!(
        active_ids(&rt),
        vec!["a3", "a1", "a2", "s1", "s2"],
        "dragging a3 above a1 inside group must reorder within the group without moving it"
    );

    // 2. Heir rule: drag `a3` (now first member) below `a1` -> `[a1, a3, a2, s1, s2]` (group stays above s1/s2).
    let from = rt.find("thread/a3").expect("a3 card");
    let a1_rect = rect_of(&rt, "group-member/a1").expect("a1 member row");
    drag_between(&mut rt, &mut t, from, (a1_rect.0 + a1_rect.2 * 0.5, a1_rect.1 + a1_rect.3 * 0.8));
    assert_eq!(
        active_ids(&rt),
        vec!["a1", "a3", "a2", "s1", "s2"],
        "moving the first group member down must hand its anchor to the heir"
    );

    // 3. Reorder entire group: drag `grp-alpha` header below `s2` -> `[s1, s2, a1, a3, a2]`.
    let grp_pos = rt.find("group/active:grp-alpha").expect("grp-alpha header");
    let s2_rect = rect_of(&rt, "thread/s2").expect("s2 card");
    drag_between(&mut rt, &mut t, grp_pos, (s2_rect.0 + s2_rect.2 * 0.5, s2_rect.1 + s2_rect.3 * 0.85));
    assert_eq!(
        active_ids(&rt),
        vec!["s1", "s2", "a1", "a3", "a2"],
        "dragging group header below s2 must move the whole group past s2 even with a newer settled member"
    );

    // 4. Cmd+Z undo restores the group's previous position.
    rt.update(|s, _| {
        assert!(s.undo_sidebar_group_change());
    });
    for _ in 0..45 {
        t += 1.0 / 60.0;
        rt.frame(t);
    }
    assert_eq!(
        active_ids(&rt),
        vec!["a1", "a3", "a2", "s1", "s2"],
        "Cmd+Z must undo group reorder cleanly"
    );

    // 5. Reorder standalone threads: drag `s2` above `s1`.
    let from = rt.find("thread/s2").expect("s2 card");
    let s1_rect = rect_of(&rt, "thread/s1").expect("s1 card");
    drag_between(&mut rt, &mut t, from, (s1_rect.0 + s1_rect.2 * 0.5, s1_rect.1 + s1_rect.3 * 0.2));
    assert_eq!(
        active_ids(&rt),
        vec!["a1", "a3", "a2", "s2", "s1"],
        "dragging s2 above s1 must reorder standalone threads"
    );

    // 6. Reorder Pinned threads: drag `p2` above `p1`.
    let from = rt.find("thread/p2").expect("p2 card");
    let p1_rect = rect_of(&rt, "thread/p1").expect("p1 card");
    drag_between(&mut rt, &mut t, from, (p1_rect.0 + p1_rect.2 * 0.5, p1_rect.1 + p1_rect.3 * 0.2));
    assert_eq!(
        pinned_ids(&rt),
        vec!["p2", "p1"],
        "dragging p2 above p1 must reorder Pinned threads"
    );

    // 7. Cross-section drag: drag `s1` onto `pinned-section-header` -> pins `s1` at top of Pinned!
    let from = rt.find("thread/s1").expect("s1 card");
    let pin_hdr = rt.find("pinned-section-header").expect("pinned header");
    drag_between(&mut rt, &mut t, from, pin_hdr);
    assert_eq!(
        pinned_ids(&rt),
        vec!["s1", "p2", "p1"],
        "dragging an Active thread onto Pinned header must pin it at the top of Pinned"
    );

    // 8. Cross-section unpin: drag `s1` below `s2` in Active -> unpins `s1` after `s2`!
    let from = rt.find("thread/s1").expect("s1 card in pinned");
    let s2_rect = rect_of(&rt, "thread/s2").expect("s2 card");
    drag_between(&mut rt, &mut t, from, (s2_rect.0 + s2_rect.2 * 0.5, s2_rect.1 + s2_rect.3 * 0.85));
    assert_eq!(pinned_ids(&rt), vec!["p2", "p1"]);
    assert_eq!(
        active_ids(&rt),
        vec!["a1", "a3", "a2", "s2", "s1"],
        "dragging a Pinned thread below s2 in Active must unpin and place it after s2"
    );
}

#[test]
fn remote_saved_environment_is_not_overwritten_by_another_origin_with_same_id() {
    let mut state = AppState::new(false);
    state.persisted.saved_environments.push(crate::storage::SavedEnvironment {
        id: "env-shared".to_owned(),
        label: "Real Prod".to_owned(),
        base_url: "https://real.example".to_owned(),
        bearer_token: "real-prod-token".to_owned(),
        managed_local: false,
        paired_over_https: true,
    });

    state.apply_event(ClientEvent::Connected {
        base_url: "https://impostor.example".to_owned(),
        bearer_token: "impostor-token".to_owned(),
        descriptor: Box::new(crate::protocol::EnvironmentDescriptor {
            environment_id: "env-shared".to_owned(),
            label: "Impostor".to_owned(),
            ..Default::default()
        }),
        ws_live: true,
        paired_over_https: true,
        via_t3_connect: false,
    });

    assert_eq!(state.persisted.saved_environments.len(), 2);
    let real = state
        .persisted
        .saved_environments
        .iter()
        .find(|e| e.base_url == "https://real.example")
        .expect("original saved HTTPS environment must survive");
    assert_eq!(real.bearer_token, "real-prod-token");
    assert_eq!(real.label, "Real Prod");
}

#[test]
fn server_switch_clears_sensitive_caches_drops_stale_snapshots_and_enforces_revocation() {
    let mut state = AppState::new_with_fixtures();
    state.connection = ConnectionState::Connected {
        base_url: "https://a.example".to_owned(),
        ws_live: true,
    };
    state.environment.environment_id = "env-a".to_owned();
    state.last_connected_server_key = Some("env-a@direct:https://a.example".to_owned());
    state.record_prompt_history("secret prompt on server A");
    state.attachment_raw_bytes.insert("att-1".to_owned(), std::sync::Arc::from(vec![1, 2, 3]));
    state.attachment_raw_order.push_back("att-1".to_owned());

    // 1. Stale IdleThreadSnapshotCached from a different environment_id must be dropped.
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: "env-stale".to_owned(),
        thread_id: "thr-stale-leak".to_owned(),
        page: std::sync::Arc::new(crate::protocol::CachedThreadPage {
            snapshot_sequence: 1,
            ..Default::default()
        }),
    });
    assert!(
        !state.cached_thread_pages.contains_key("thr-stale-leak"),
        "stale IdleThreadSnapshotCached for another environment must be ignored"
    );

    // 2. Switching to a different server clears prompt history and attachment caches.
    state.apply_event(ClientEvent::Connected {
        base_url: "https://b.example".to_owned(),
        bearer_token: "tok-b".to_owned(),
        descriptor: Box::new(crate::protocol::EnvironmentDescriptor {
            environment_id: "env-b".to_owned(),
            label: "Server B".to_owned(),
            ..Default::default()
        }),
        ws_live: true,
        paired_over_https: true,
        via_t3_connect: false,
    });
    assert!(state.prompt_history.is_empty(), "prompt history must clear on server switch");
    assert!(state.attachment_raw_bytes.is_empty(), "attachment raw bytes must clear on server switch");

    // 3. Unknown auth session (failed /api/auth/session on authenticated connection) fails closed.
    state.auth_session = crate::protocol::AuthSessionState::unknown();
    assert!(!state.can("orchestration:read"));
    assert!(!state.can("orchestration:operate"));

    // 4. SessionRevoked clears matching saved SSH target bearer tokens too.
    state.persisted.saved_ssh_targets.push(crate::storage::SavedSshTarget {
        host: "gpu.example".to_owned(),
        user: Some("ops".to_owned()),
        ssh_port: Some(22),
        remote_port: 3773,
        label: Some("GPU".to_owned()),
        environment_id: Some("env-b".to_owned()),
        bearer_token: "ssh-tok-to-revoke".to_owned(),
    });
    state.apply_event(ClientEvent::SessionRevoked("Revoked Bearer tok-b".to_owned()));
    assert!(
        state.persisted.saved_ssh_targets[0].bearer_token.is_empty(),
        "SessionRevoked must clear saved SSH target bearer token"
    );
    assert!(
        state.connect_error.as_deref().is_some_and(|e| !e.contains("tok-b")),
        "SessionRevoked reason must be redacted"
    );

    // 5. Clearing cloud auth state rotates the DPoP keypair.
    let before_key = crate::t3_connect::DpopKeyPair::generate().unwrap();
    let before_thumb = before_key.thumbprint().to_owned();
    state.dpop_key = Some(Arc::new(before_key));
    state.clear_cloud_auth_state();
    let after_thumb = state.dpop_key.as_ref().expect("rotated key").thumbprint().to_owned();
    assert_ne!(before_thumb, after_thumb, "cloud sign-out must rotate DPoP keypair");
}

#[test]
fn connect_modal_warns_for_explicit_remote_http_and_not_schemeless_https_default() {
    let mut state = AppState::new(false);
    state.active_modal = ActiveModal::Connect;
    state.connect_tab = ConnectModalTab::Direct;
    state.server_url = TextEdit::new("http://127.example.com:3773");
    let rt = mount_sized(state, 1280.0, 820.0);
    assert!(
        rt.find("plain-http-warning").is_some(),
        "explicit remote http://127.example.com must show cleartext warning"
    );

    let mut state2 = AppState::new(false);
    state2.active_modal = ActiveModal::Connect;
    state2.connect_tab = ConnectModalTab::Direct;
    state2.server_url = TextEdit::new("192.168.1.5:3773");
    let rt2 = mount_sized(state2, 1280.0, 820.0);
    assert!(
        rt2.find("plain-http-warning").is_none(),
        "scheme-less remote host now defaults to https:// so no HTTP warning is shown"
    );
}

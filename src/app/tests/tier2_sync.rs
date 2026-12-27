#![forbid(unsafe_code)]

//! Headless UI and AppState coverage for all five Tier 2 upstream sync pillars:
//! 1. Server-side Find in Thread + Older Settled Threads paging
//! 2. Thread Handoff between connected machines
//! 3. Core Server Settings, Provider auth/update, Server self-update, Storage cleanup/DB reclaim, MCP toggles
//! 4. PR review completeness (filesViewed/setFilesViewed, comment, reviewGuide, artifacts)
//! 5. Issue actions (comment, setState, linkedThreads, thread.issue.link/unlink)

use rune::TextEdit;
use serde_json::json;

use super::harness::{
    click, commands, live, mount, settle, shows_text, test_pr_detail, test_thread,
};
use crate::app::{
    ActiveModal, PrViewTab, RightPanelSurface, RightPanelSurfaceKind, SettingsTab, WorkspaceTab,
    issue_detail::issue_key,
};
use crate::client::{ClientCommand, ClientEvent};
use crate::protocol::{
    AgentToolsList, AgentToolsMcpServer, IssueCapabilities, IssueDetail, IssueEntry,
    IssueLinkedThread, IssueState, IssueViewerPermissions, OlderSettledCount, OlderSettledSummary,
    ProviderAuthState, PullRequestArtifactItem, PullRequestArtifacts, PullRequestCapabilities,
    PullRequestDiffResult, PullRequestFileViewed, PullRequestFilesViewedResult,
    PullRequestReviewGuide, PullRequestReviewGuideAttention, PullRequestReviewGuideFile,
    PullRequestReviewGuideResult, PullRequestReviewGuideStop, PullRequestViewerPermissions,
    ServerNpmRelease, ServerProvider, ServerProviderAuth, ServerProviderSetup,
    ServerProviderVersionAdvisory, StorageCleanupCounts, StorageCleanupReport, ThreadHandoff,
    ThreadHandoffOption, ThreadHandoffOptionsResult, ThreadHandoffProjectChoice, ThreadLinkOrigin,
    ThreadSearchInThreadResult, ThreadServerFindMatch, TimelineItem,
};

#[test]
fn tier2_older_settled_paging_loads_and_updates_shelf_headlessly() {
    let (mut state, sent) = live();
    state.threads.clear();
    let mut local_settled = test_thread("thr-settled-1", "proj-1", "Recent settled");
    local_settled.settled_at = Some("2026-12-20T10:00:00Z".into());
    state.threads.push(local_settled);
    state.older_settled = Some(OlderSettledSummary {
        before: "2026-12-19T00:00:00Z".to_owned(),
        as_of_sequence: 10,
        counts: vec![OlderSettledCount {
            project_id: "proj-1".to_owned(),
            count: 2,
        }],
    });
    state.settled_shelf_open = true;

    let mut rt = mount(state);
    assert_eq!(rt.state.unloaded_older_settled_count(), 2);
    assert!(rt.find("settled-show-more").is_some());

    click(&mut rt, "settled-show-more");
    let cmds = commands(&sent);
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadOlderSettledThreads { before_settled_at, .. }
                if before_settled_at == "2026-12-19T00:00:00Z"
        )),
        "clicking settled-show-more should request LoadOlderSettledThreads: {cmds:?}"
    );

    let mut older_1 = test_thread("thr-settled-old-1", "proj-1", "Older settled 1");
    older_1.settled_at = Some("2026-12-10T10:00:00Z".into());
    let mut older_2 = test_thread("thr-settled-old-2", "proj-1", "Older settled 2");
    older_2.settled_at = Some("2026-12-09T10:00:00Z".into());
    rt.state.apply_event(ClientEvent::OlderSettledThreadsLoaded {
        threads: vec![older_1, older_2],
        exhausted: true,
    });
    settle(&mut rt);

    assert_eq!(rt.state.unloaded_older_settled_count(), 0);
    assert!(rt.state.older_settled_exhausted);
    assert!(rt.state.thread_by_id("thr-settled-old-1").is_some());
    assert!(rt.state.thread_by_id("thr-settled-old-2").is_some());
}

#[test]
fn tier2_server_thread_find_pages_history_and_falls_back_on_error() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.thread_history.insert(
        tid.clone(),
        crate::app::ThreadHistoryState {
            cursor: Some("cur-1".to_owned()),
            has_more: true,
            ..Default::default()
        },
    );
    let mut rt = mount(state);

    rt.state.open_thread_find();
    rt.state.thread_find_query = TextEdit::new("needle");
    rt.state.thread_find_on_query_change();
    settle(&mut rt);

    let cmds = commands(&sent);
    let req_id = cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::SearchThread {
                request_id,
                thread_id,
                query,
                ..
            } if thread_id == &tid && query == "needle" => Some(*request_id),
            _ => None,
        })
        .expect("should dispatch SearchThread when thread has unloaded history");

    // Server returns a match whose entryId isn't loaded yet -> auto-pages history.
    rt.state.apply_event(ClientEvent::ThreadInFindResult {
        request_id: req_id,
        thread_id: tid.clone(),
        query: "needle".to_owned(),
        result: Ok(ThreadSearchInThreadResult {
            complete: Some(true),
            snapshot_sequence: 12,
            total_matches: 3,
            active_index: 0,
            r#match: Some(ThreadServerFindMatch {
                entry_id: "entry-far-back".to_owned(),
                run_id: None,
                occurrence: 0,
            }),
        }),
    });
    settle(&mut rt);
    assert_eq!(rt.state.thread_find_server_total, Some(3));
    assert!(shows_text(&rt, "1 / 3"));
    let page_cmds = commands(&sent);
    assert!(
        page_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadThreadHistoryPage { thread_id, cursor }
                if thread_id == &tid && cursor == "cur-1"
        )),
        "off-window match should trigger LoadThreadHistoryPage: {page_cmds:?}"
    );

    // Server error silently clears server match state so local find still works.
    rt.state.apply_event(ClientEvent::ThreadInFindResult {
        request_id: req_id,
        thread_id: tid,
        query: "needle".to_owned(),
        result: Err("unsupported".to_owned()),
    });
    assert_eq!(rt.state.thread_find_server_total, None);
    assert!(!rt.state.thread_find_server_loading);
}

#[test]
fn tier2_thread_handoff_modal_banners_and_request_accept_headlessly() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.peer_links.push(crate::protocol::PeerLinkSummary {
        environment_id: "env-remote".to_owned(),
        label: "Build Box".to_owned(),
        access: "full".to_owned(),
        status: "reachable".to_owned(),
        ..Default::default()
    });
    if let Some(items) = state.timelines.get_mut(&tid) {
        items.push(TimelineItem::HandoffRequest {
            id: "req-ho-1".to_owned(),
            label: Some("Build Box".to_owned()),
            continuation_prompt: Some("Needs Linux GPU".to_owned()),
            status: "pending".to_owned(),
        });
    }
    let mut rt = mount(state);

    // Clicking "Move thread…" on the HandoffRequest card opens the modal and fetches options.
    assert!(rt.find("handoff-accept/req-ho-1").is_some());
    click(&mut rt, "handoff-accept/req-ho-1");
    assert!(rt.state.thread_handoff_dialog.is_some());
    let cmds = commands(&sent);
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadThreadHandoffOptions { thread_id } if thread_id == &tid
    )));

    // Receive an option requiring explicit project selection.
    rt.state.apply_event(ClientEvent::ThreadHandoffOptionsLoaded {
        thread_id: tid.clone(),
        result: Ok(ThreadHandoffOptionsResult {
            options: vec![ThreadHandoffOption {
                environment_id: "env-remote".to_owned(),
                label: "Build Box".to_owned(),
                project_id: None,
                reason: None,
                project_selection_required: Some(true),
                project_choices: vec![ThreadHandoffProjectChoice {
                    id: "proj-remote-1".to_owned(),
                    title: "r3-remote".to_owned(),
                    workspace_root: "/srv/r3".to_owned(),
                }],
            }],
            scratch: Some(false),
        }),
    });
    settle(&mut rt);
    assert!(rt.find("handoff-project/proj-remote-1").is_some());
    assert!(rt.find("handoff-dialog-confirm").is_some());

    // Confirm without selecting a project does not start.
    rt.state.confirm_thread_handoff();
    assert!(commands(&sent).is_empty());

    // Select project and confirm -> dispatches StartThreadHandoff carrying turn_item_id.
    click(&mut rt, "handoff-project/proj-remote-1");
    click(&mut rt, "handoff-dialog-confirm");
    let start_cmds = commands(&sent);
    assert!(
        start_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::StartThreadHandoff {
                thread_id,
                environment_id,
                project_id,
                turn_item_id,
            } if thread_id == &tid
                && environment_id == "env-remote"
                && project_id.as_deref() == Some("proj-remote-1")
                && turn_item_id.as_deref() == Some("req-ho-1")
        )),
        "expected StartThreadHandoff with project and turn_item_id: {start_cmds:?}"
    );

    // Pending handoff shows banner + Cancel button.
    rt.state.apply_event(ClientEvent::ThreadHandoffStarted {
        thread_id: tid.clone(),
        result: Ok(ThreadHandoff {
            state: Some("pending".to_owned()),
            handoff_id: Some("ho-42".to_owned()),
            environment_id: Some("env-remote".to_owned()),
            label: Some("Build Box".to_owned()),
            project_id: Some("proj-remote-1".to_owned()),
            thread_id: None,
            last_error: None,
        }),
    });
    settle(&mut rt);
    assert!(rt.find(&format!("handoff-cancel/{tid}")).is_some());
    click(&mut rt, &format!("handoff-cancel/{tid}"));
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::CancelThreadHandoff { thread_id, handoff_id }
            if thread_id == &tid && handoff_id.as_deref() == Some("ho-42")
    )));

    // Fenced incoming imported thread shows Adopt banner.
    let mut imported = test_thread("thread:import:ho-99", "proj-1", "Imported from Laptop");
    imported.link_origin = Some(Box::new(ThreadLinkOrigin {
        session_id: "sess-1".to_owned(),
        label: "Laptop".to_owned(),
        access: Some("limited".to_owned()),
        adopted: Some(false),
    }));
    rt.state.threads.push(imported);
    rt.state.selected_thread = Some("thread:import:ho-99".to_owned());
    settle(&mut rt);
    assert!(rt.find("handoff-adopt/thread:import:ho-99").is_some());
    click(&mut rt, "handoff-adopt/thread:import:ho-99");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::AdoptThreadHandoff { thread_id } if thread_id == "thread:import:ho-99"
    )));
}

#[test]
fn tier2_server_settings_provider_auth_update_storage_and_mcp_headlessly() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.environment.server_version = "0.2.0".to_owned();
    state.environment.capabilities.server_self_update = Some("npm".to_owned());
    state.apply_server_settings_json(&json!({
        "fastWorktreeCheckout": false,
        "keepAwakeWhileAgentsWork": true,
        "enableAgentBrowserAccess": true,
        "guestSharingEnabled": false,
        "reviewGuidesEnabled": false,
        "autoUpdateProviders": false,
        "mcpServers": {
            "linear": {
                "enabled": true,
                "transport": { "type": "http", "url": "https://mcp.linear.app/sse" }
            }
        }
    }));
    state.providers = vec![ServerProvider {
        instance_id: "codex".to_owned(),
        driver: "codex".to_owned(),
        display_name: Some("Codex".to_owned()),
        status: Some("warning".to_owned()),
        enabled: Some(true),
        installed: Some(true),
        version: Some("1.0.0".to_owned()),
        setup: Some(ServerProviderSetup {
            can_authenticate: true,
            can_install: false,
            documentation_url: None,
        }),
        version_advisory: Some(ServerProviderVersionAdvisory {
            status: "behind_latest".to_owned(),
            current_version: Some("1.0.0".to_owned()),
            latest_version: Some("1.1.0".to_owned()),
            update_command: None,
            can_update: true,
            message: None,
        }),
        auth: Some(ServerProviderAuth {
            status: "unauthenticated".to_owned(),
            kind: None,
        }),
        ..Default::default()
    }]
    .into();
    state.active_modal = ActiveModal::Settings;
    state.settings_tab = SettingsTab::Connections;

    let mut rt = mount(state);
    // Connections tab: scroll Host settings & Storage into view, then click toggles & buttons.
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("settings-content-scroll", "settings-host-fast-worktree");
    });
    settle(&mut rt);
    click(&mut rt, "settings-host-fast-worktree");
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("settings-content-scroll", "settings-host-storage-cleanup");
    });
    settle(&mut rt);
    click(&mut rt, "settings-host-storage-cleanup");
    click(&mut rt, "settings-host-db-reclaim");
    let conn_cmds = commands(&sent);
    assert!(conn_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UpdateServerSettings { patch, .. } if patch["fastWorktreeCheckout"] == json!(true)
    )));
    assert!(conn_cmds.iter().any(|c| matches!(c, ClientCommand::RunStorageCleanup)));
    assert!(conn_cmds.iter().any(|c| matches!(c, ClientCommand::ReclaimDatabaseSpace)));

    rt.state
        .apply_event(ClientEvent::StorageCleanupFinished(Ok(Box::new(
            StorageCleanupReport {
                trigger: "manual".to_owned(),
                started_at: String::new(),
                finished_at: String::new(),
                counts: StorageCleanupCounts {
                    removed: 4,
                    kept: 2,
                    failed: 0,
                },
                bytes_freed: 2048,
            },
        ))));
    rt.state
        .apply_event(ClientEvent::DatabaseSpaceReclaimed(Ok(())));

    // Providers tab: CLI update, Sign in, and global MCP toggle.
    rt.state.settings_tab = SettingsTab::Providers;
    settle(&mut rt);
    assert!(rt.find("settings-provider-update/codex").is_some());
    assert!(rt.find("settings-provider-signin/codex").is_some());
    assert!(rt.find("settings-mcp/linear").is_some());

    click(&mut rt, "settings-provider-update/codex");
    click(&mut rt, "settings-provider-signin/codex");
    click(&mut rt, "settings-mcp/linear");
    let prov_cmds = commands(&sent);
    assert!(prov_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UpdateProvider { instance_id, target_version, .. }
            if instance_id == "codex" && target_version.as_deref() == Some("1.1.0")
    )));
    assert!(prov_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::ProviderAuthStart { instance_id } if instance_id == "codex"
    )));
    assert!(prov_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UpdateServerSettings { patch, .. }
            if patch["mcpServers"]["linear"]["enabled"] == json!(false)
    )));

    rt.state.apply_event(ClientEvent::ProviderAuthStateLoaded {
        instance_id: "codex".to_owned(),
        result: Ok(Box::new(ProviderAuthState {
            instance_id: "codex".to_owned(),
            phase: "waiting".to_owned(),
            flow_id: Some("flow-1".to_owned()),
            authorization_url: None,
            expires_at: None,
            message: Some("Complete sign-in".to_owned()),
        })),
    });

    // About tab: Check for update -> Update to new version.
    rt.state.settings_tab = SettingsTab::About;
    settle(&mut rt);
    click(&mut rt, "settings-server-check-update");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::CheckServerRelease { spec } if spec == "latest"
    )));
    rt.state.apply_event(ClientEvent::ServerReleaseChecked {
        spec: "latest".to_owned(),
        result: Ok(Some(ServerNpmRelease {
            version: "0.3.0".to_owned(),
            database_migration: Some(42),
        })),
    });
    settle(&mut rt);
    assert!(rt.find("settings-server-update").is_some());
    click(&mut rt, "settings-server-update");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::UpdateServer { target_version, target_database_migration }
            if target_version == "0.3.0" && *target_database_migration == Some(42)
    )));

    // Inspector: Tools & MCP per-thread toggle.
    rt.state.active_modal = ActiveModal::None;
    rt.state.right_panel_open_surface(RightPanelSurface {
        id: "details".to_owned(),
        kind: RightPanelSurfaceKind::Details,
    });
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadAgentTools { thread_id } if thread_id == &tid
    )));
    rt.state.apply_event(ClientEvent::AgentToolsLoaded {
        thread_id: tid.clone(),
        result: Ok(Box::new(AgentToolsList {
            mcp_servers: vec![AgentToolsMcpServer {
                name: "linear".to_owned(),
                summary: "https://mcp.linear.app/sse".to_owned(),
                defined_by: "settings".to_owned(),
                settings_enabled: true,
                enabled: true,
            }],
            skills: Vec::new(),
        })),
    });
    settle(&mut rt);
    assert!(rt.find("inspector-mcp/linear").is_some());
    click(&mut rt, "inspector-mcp/linear");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SetThreadToolOverrides { thread_id, mcp_servers, .. }
            if thread_id == &tid && mcp_servers.get("linear") == Some(&false)
    )));
}

#[test]
fn tier2_pr_review_completeness_viewed_comment_guide_and_artifacts_headlessly() {
    let (mut state, sent) = live();
    state.server_settings.review_guides_enabled = true;
    let pr = crate::protocol::ResolvedThreadPr {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 42,
        url: "https://github.com/acme/r3/pull/42".to_owned(),
        state: Some("open".to_owned()),
        is_draft: false,
        title: Some("Tier 2 PR".to_owned()),
        head_branch: Some("feat/tier2".to_owned()),
        base_branch: Some("main".to_owned()),
        checks_state: None,
        review_decision: None,
        additions: None,
        deletions: None,
    };
    let pr_key = pr.key();
    state.open_thread_pr(None, pr);
    let mut detail = test_pr_detail("acme/r3", 42, "Tier 2 PR");
    detail.head_sha = Some("abc1234".to_owned());
    detail.capabilities = Some(PullRequestCapabilities::default());
    detail.viewer_permissions = Some(PullRequestViewerPermissions {
        comment: Some(true),
        ..Default::default()
    });
    state.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: pr_key.clone(),
        detail: Box::new(detail),
    });

    // Detail load triggers Review Guide fetch when enabled.
    let initial_cmds = commands(&sent);
    assert!(initial_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestReviewGuide { number: 42, .. }
    )));

    // Complete initial review-guide check (no guide yet) so Generate button becomes enabled.
    state.apply_event(ClientEvent::PullRequestReviewGuideLoaded {
        key: pr_key.clone(),
        result: Ok(Box::new(PullRequestReviewGuideResult {
            guide: None,
            run: None,
            current_head_sha: Some("abc1234".to_owned()),
        })),
    });

    let mut rt = mount(state);

    // Generate Review Guide & render stops.
    assert!(rt.find("pr-review-guide-generate").is_some());
    click(&mut rt, "pr-review-guide-generate");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::GeneratePullRequestReviewGuide { number: 42, .. }
    )));
    rt.state
        .apply_event(ClientEvent::PullRequestReviewGuideLoaded {
            key: pr_key.clone(),
            result: Ok(Box::new(PullRequestReviewGuideResult {
                guide: Some(PullRequestReviewGuide {
                    head_sha: "abc1234".to_owned(),
                    generated_at: "2026-12-27T12:00:00Z".to_owned(),
                    stops: vec![PullRequestReviewGuideStop {
                        title: "Protocol contract".to_owned(),
                        summary: "Adds new RPCs.".to_owned(),
                        attention: Some(PullRequestReviewGuideAttention {
                            kind: "contract".to_owned(),
                            note: "Check backward compatibility.".to_owned(),
                        }),
                        files: vec![PullRequestReviewGuideFile {
                            path: "src/protocol/mod.rs".to_owned(),
                            note: None,
                        }],
                        questions: vec!["Is legacy fallback safe?".to_owned()],
                    }],
                }),
                run: None,
                current_head_sha: Some("abc1234".to_owned()),
            })),
        });
    settle(&mut rt);
    assert!(shows_text(&rt, "1. Protocol contract"));

    // Top-level PR comment box -> CommentOnPullRequest.
    rt.state.pr_comment = TextEdit::new("Looks great overall!");
    settle(&mut rt);
    click(&mut rt, "pr-comment-send");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::CommentOnPullRequest { number: 42, body, .. }
            if body == "Looks great overall!"
    )));
    rt.state.apply_event(ClientEvent::PullRequestActionDone {
        key: pr_key.clone(),
        message: "Comment posted".to_owned(),
        summary: None,
        merge: None,
    });
    assert!(rt.state.pr_comment.text.is_empty());

    // Files tab -> LoadPullRequestFilesViewed & SetPullRequestFilesViewed on toggle.
    rt.state.set_pr_view_tab(PrViewTab::Files);
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestFilesViewed { number: 42, .. }
    )));
    rt.state.apply_event(ClientEvent::PullRequestDiffLoaded {
        key: pr_key.clone(),
        diff: PullRequestDiffResult {
            patch: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".to_owned(),
            truncated: false,
            next_cursor: None,
        },
    });
    rt.state
        .apply_event(ClientEvent::PullRequestFilesViewedLoaded {
            key: pr_key.clone(),
            result: Ok(Box::new(PullRequestFilesViewedResult {
                files: vec![PullRequestFileViewed {
                    path: "src/lib.rs".to_owned(),
                    state: "viewed".to_owned(),
                }],
                truncated: false,
            })),
        });
    settle(&mut rt);
    assert!(rt.state.active_pr_view.as_ref().unwrap().is_file_viewed(0));
    click(&mut rt, "pr-file-viewed/0");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SetPullRequestFilesViewed { number: 42, files, .. }
            if files == &vec![("src/lib.rs".to_owned(), false)]
    )));

    // Checks tab -> LoadPullRequestArtifacts & render artifacts.
    rt.state.set_pr_view_tab(PrViewTab::Checks);
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestArtifacts { number: 42, page: 1, .. }
    )));
    rt.state
        .apply_event(ClientEvent::PullRequestArtifactsLoaded {
            key: pr_key,
            page: 1,
            result: Ok(Box::new(PullRequestArtifacts {
                items: vec![PullRequestArtifactItem {
                    number: 1,
                    name: "coverage-report".to_owned(),
                    author: Some("ci-bot".to_owned()),
                    commit_sha: Some("abc1234567".to_owned()),
                    markdown: Some("98% line coverage".to_owned()),
                    html_updated_at: None,
                }],
                has_next_page: true,
                html: None,
            })),
        });
    settle(&mut rt);
    assert!(shows_text(&rt, "coverage-report"));
    click(&mut rt, "pr-artifacts-more");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestArtifacts { number: 42, page: 2, .. }
    )));
}

#[test]
fn tier2_issue_actions_comment_state_and_linked_threads_headlessly() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.environment.capabilities.issue_linked_threads = Some(true);
    let entry = IssueEntry {
        project_id: "proj-1".to_owned(),
        project_title: "r3".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        key: "77".to_owned(),
        display_key: "#77".to_owned(),
        title: "Support Tier 2 issue actions".to_owned(),
        url: "https://github.com/acme/r3/issues/77".to_owned(),
        state: IssueState {
            category: "open".to_owned(),
            name: "open".to_owned(),
        },
        ..Default::default()
    };
    let ikey = issue_key(&entry);
    state.issues = vec![entry.clone()].into();
    state.active_tab = WorkspaceTab::PullRequests;
    state.pr_issues_subtab = 1;
    state.open_issue(&entry);

    // Opening issue fetches detail AND linkedThreads when capability is advertised.
    let open_cmds = commands(&sent);
    assert!(open_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadIssueLinkedThreads { key, issue_key, .. }
            if key == &ikey && issue_key == "77"
    )));

    let detail = IssueDetail {
        summary: entry,
        writable: Some(true),
        capabilities: Some(IssueCapabilities {
            create: true,
            edit: true,
            comment: true,
            labels: true,
            assignees: true,
        }),
        viewer_permissions: Some(IssueViewerPermissions {
            set_state: true,
            comment: true,
            edit: true,
            labels: true,
            assignees: true,
        }),
        states: vec![
            IssueState {
                category: "open".to_owned(),
                name: "open".to_owned(),
            },
            IssueState {
                category: "closed".to_owned(),
                name: "closed".to_owned(),
            },
        ],
        body: "Issue description".to_owned(),
        ..Default::default()
    };
    state.apply_event(ClientEvent::IssueDetailLoaded {
        key: ikey.clone(),
        generation: 0,
        detail: Box::new(detail),
    });
    state.apply_event(ClientEvent::IssueLinkedThreadsLoaded {
        key: ikey.clone(),
        result: Ok(vec![IssueLinkedThread {
            id: "thr-existing".to_owned(),
            project_id: "proj-1".to_owned(),
            title: "Existing investigation".to_owned(),
            archived_at: None,
            settled: false,
        }]),
    });

    let mut rt = mount(state);
    assert!(rt.find("issue-linked-thread/thr-existing").is_some());
    assert!(rt.find("issue-link-active-thread").is_some());
    assert!(rt.find("issue-toggle-state").is_some());
    assert!(rt.find("issue-comment-input").is_some());

    // Link active thread & unlink existing thread.
    click(&mut rt, "issue-link-active-thread");
    click(&mut rt, "issue-unlink-thread/thr-existing");
    let link_cmds = commands(&sent);
    assert!(link_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LinkThreadIssue(cmd) if cmd.thread_id == tid && cmd.issue_key == "77"
    )));
    assert!(link_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UnlinkThreadIssue { thread_id, issue_key, .. }
            if thread_id == "thr-existing" && issue_key == "77"
    )));

    // Close issue via SetIssueState.
    click(&mut rt, "issue-toggle-state");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SetIssueState(cmd) if cmd.issue_key == "77" && cmd.state == "closed"
    )));
    rt.state.apply_event(ClientEvent::IssueActionDone {
        key: ikey.clone(),
        notice: "Updated issue state to closed".to_owned(),
    });

    // Post issue comment via CommentOnIssue.
    rt.state.issue_comment = TextEdit::new("Fixing this now");
    settle(&mut rt);
    click(&mut rt, "issue-comment-send");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::CommentOnIssue(cmd) if cmd.issue_key == "77" && cmd.body == "Fixing this now"
    )));
    rt.state.apply_event(ClientEvent::IssueActionDone {
        key: ikey,
        notice: "Comment posted".to_owned(),
    });
    assert!(rt.state.issue_comment.text.is_empty());
}

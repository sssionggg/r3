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
    state.sidebar.set_open(true);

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
    // Reclaiming restarts the server and must ask for explicit confirmation first.
    let pre_confirm_cmds = commands(&sent);
    assert!(pre_confirm_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UpdateServerSettings { patch, .. } if patch["fastWorktreeCheckout"] == json!(true)
    )));
    assert!(pre_confirm_cmds.iter().any(|c| matches!(c, ClientCommand::RunStorageCleanup)));
    assert!(!pre_confirm_cmds.iter().any(|c| matches!(c, ClientCommand::ReclaimDatabaseSpace)));
    assert!(rt.find("settings-host-db-reclaim-confirm").is_some());
    click(&mut rt, "settings-host-db-reclaim-confirm");
    let conn_cmds = commands(&sent);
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
            interaction: None,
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
        mergeability: None,
        rebase_required: None,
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
        head_generation: 0,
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
            head_generation: 0,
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
            head_generation: 0,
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
            head_generation: 0,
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

#[test]
fn tier2_server_find_resolves_message_id_steps_with_wrapped_index_and_handles_close_and_exhaustion() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.timelines.insert(
        tid.clone(),
        vec![
            TimelineItem::UserMessage {
                id: "item-u1".to_owned(),
                message_id: "msg-u1".to_owned(),
                text: "First needle".to_owned(),
                attachments: Vec::new(),
                timestamp: "10:00".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "item-a1".to_owned(),
                message_id: "msg-a1".to_owned(),
                text: "Second needle".to_owned(),
                streaming: false,
                timestamp: "10:01".to_owned(),
                meta: None,
            },
        ],
    );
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
    let req_0 = commands(&sent)
        .iter()
        .find_map(|c| match c {
            ClientCommand::SearchThread { request_id, index: Some(0), offset: None, .. } => {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("initial server SearchThread with index=0, offset=None");

    // Upstream returns `messageId` ("msg-a1") as `entryId`; r3 must resolve against `message_id`
    // and store canonical timeline `item.id()` ("item-a1") with zero redundant history hops.
    rt.state.apply_event(ClientEvent::ThreadInFindResult {
        request_id: req_0,
        thread_id: tid.clone(),
        query: "needle".to_owned(),
        result: Ok(ThreadSearchInThreadResult {
            total_matches: 3,
            active_index: 0,
            complete: Some(true),
            snapshot_sequence: 1,
            r#match: Some(ThreadServerFindMatch {
                entry_id: "msg-a1".to_owned(),
                occurrence: 0,
                run_id: None,
            }),
        }),
    });
    assert_eq!(rt.state.thread_find_active_item.as_deref(), Some("item-a1"));
    assert!(rt.state.thread_find_pending_entry_id.is_none());
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadThreadHistoryPage { .. })),
        "loaded message matched by message_id must not trigger history paging"
    );

    // Stepping Next (+1) and Previous (-1) sends wrapped absolute `index` with `offset: None`.
    rt.state.thread_find_step(1);
    let step_next = commands(&sent);
    assert!(step_next.iter().any(|c| matches!(
        c,
        ClientCommand::SearchThread { index: Some(1), offset: None, .. }
    )));
    rt.state.thread_find_server_active_idx = 0;
    rt.state.thread_find_step(-1);
    let step_prev = commands(&sent);
    let req_wrap = step_prev
        .iter()
        .find_map(|c| match c {
            ClientCommand::SearchThread { request_id, index: Some(2), offset: None, .. } => {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("stepping backward from 0 wraps to index=2 with offset=None");

    // Closing Find invalidates outstanding replies even though the query text is kept.
    rt.state.close_thread_find();
    rt.state.thread_find_active_item = None;
    rt.state.apply_event(ClientEvent::ThreadInFindResult {
        request_id: req_wrap,
        thread_id: tid.clone(),
        query: "needle".to_owned(),
        result: Ok(ThreadSearchInThreadResult {
            total_matches: 3,
            active_index: 2,
            complete: Some(true),
            snapshot_sequence: 1,
            r#match: Some(ThreadServerFindMatch {
                entry_id: "missing-older".to_owned(),
                occurrence: 0,
                run_id: None,
            }),
        }),
    });
    assert!(rt.state.thread_find_pending_entry_id.is_none());
    assert!(commands(&sent).is_empty(), "late reply after close must not page history");

    // Over-200-char query skips server RPC cleanly.
    rt.state.open_thread_find();
    let _ = commands(&sent);
    rt.state.thread_find_query = TextEdit::new("a".repeat(201));
    rt.state.thread_find_on_query_change();
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::SearchThread { .. })),
        ">200 char query must skip SearchThread RPC"
    );

    // Once history exhausts (`has_more = false`), thread_find_step falls through to local stepping
    // instead of swallowing the keypress.
    rt.state.thread_find_query = TextEdit::new("needle");
    rt.state.thread_find_on_query_change();
    let req_again = commands(&sent)
        .iter()
        .find_map(|c| match c {
            ClientCommand::SearchThread { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .unwrap();
    rt.state.apply_event(ClientEvent::ThreadInFindResult {
        request_id: req_again,
        thread_id: tid.clone(),
        query: "needle".to_owned(),
        result: Ok(ThreadSearchInThreadResult {
            total_matches: 2,
            active_index: 0,
            complete: Some(true),
            snapshot_sequence: 1,
            r#match: Some(ThreadServerFindMatch {
                entry_id: "msg-u1".to_owned(),
                occurrence: 0,
                run_id: None,
            }),
        }),
    });
    rt.state.thread_history.get_mut(&tid).unwrap().has_more = false;
    rt.state.thread_find_active_idx = 0;
    rt.state.thread_find_step(1);
    assert_eq!(rt.state.thread_find_active_idx, 1);
    assert_eq!(rt.state.thread_find_active_item.as_deref(), Some("item-a1"));
}

#[test]
fn tier2_older_settled_frontier_ignores_ancient_exceptions_scopes_project_and_passes_search_cutoff() {
    let (mut state, sent) = live();
    state.threads.clear();
    // Ancient pinned/auto-settled/delegated rows retained in shell snapshot must NOT poison
    // the initial cursor (`summary.before`) or inflate `already_loaded`.
    let mut ancient_pinned = test_thread("thr-pinned", "proj-1", "Ancient pinned");
    ancient_pinned.settled_at = Some("2026-01-05T00:00:00Z".into());
    ancient_pinned.settled_override = Some("settled".into());
    ancient_pinned.pinned_at = Some("2026-01-05T00:00:00Z".into());
    let mut ancient_delegated = test_thread("thr-del", "proj-1", "Ancient subagent");
    ancient_delegated.settled_at = Some("2026-01-02T00:00:00Z".into());
    ancient_delegated.settled_override = Some("settled".into());
    ancient_delegated.delegated_from = true;
    state.threads = vec![ancient_pinned, ancient_delegated].into();
    state.older_settled = Some(OlderSettledSummary {
        before: "2026-12-01T00:00:00Z".to_owned(),
        as_of_sequence: 10,
        counts: vec![
            OlderSettledCount {
                project_id: "proj-1".to_owned(),
                count: 5,
            },
            OlderSettledCount {
                project_id: "proj-2".to_owned(),
                count: 3,
            },
        ],
    });
    state.scoped_project_id = Some("proj-1".to_owned());

    // First page must start at `summary.before` (2026-12-01) with `before_thread_id: None`
    // and scoped `project_ids: Some(["proj-1"])`.
    state.load_older_settled_threads();
    let first_cmds = commands(&sent);
    assert!(first_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadOlderSettledThreads {
            before_settled_at,
            before_thread_id,
            project_ids,
            ..
        } if before_settled_at == "2026-12-01T00:00:00Z"
            && before_thread_id.is_none()
            && project_ids.as_deref() == Some(&["proj-1".to_owned()][..])
    )));

    // Returning a page advances the explicit frontier to `threads.last()`.
    let mut page1_row = test_thread("thr-old-1", "proj-1", "Older 1");
    page1_row.settled_at = Some("2026-11-15T00:00:00Z".into());
    page1_row.settled_override = Some("settled".into());
    state.apply_event(ClientEvent::OlderSettledThreadsLoaded {
        threads: vec![page1_row],
        exhausted: false,
    });
    state.load_older_settled_threads();
    let second_cmds = commands(&sent);
    assert!(second_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadOlderSettledThreads {
            before_settled_at,
            before_thread_id,
            ..
        } if before_settled_at == "2026-11-15T00:00:00Z"
            && before_thread_id.as_deref() == Some("thr-old-1")
    )));

    // Sidebar thread search passes `older_settled_before` so omitted settled threads match by title.
    state.search = TextEdit::new("Older title");
    assert!(state.retry_sidebar_search());
    let search_cmds = commands(&sent);
    assert!(search_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::SearchThreads { older_settled_before, .. }
            if older_settled_before.as_deref() == Some("2026-12-01T00:00:00Z")
    )));

    // Switching scope resets the frontier so proj-2 starts from `summary.before` again.
    state.older_settled_loading = false;
    state.scoped_project_id = Some("proj-2".to_owned());
    state.load_older_settled_threads();
    let scope_cmds = commands(&sent);
    assert!(scope_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadOlderSettledThreads {
            before_settled_at,
            before_thread_id,
            project_ids,
            ..
        } if before_settled_at == "2026-12-01T00:00:00Z"
            && before_thread_id.is_none()
            && project_ids.as_deref() == Some(&["proj-2".to_owned()][..])
    )));
}

#[test]
fn tier2_pr_review_guide_polls_running_state_head_generation_drops_stale_and_viewed_reconciles() {
    let (mut state, sent) = live();
    state.apply_server_settings_json(&json!({ "reviewGuidesEnabled": true }));
    let pr = crate::app::ResolvedThreadPr {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 42,
        url: "https://github.com/acme/r3/pull/42".to_owned(),
        state: Some("open".to_owned()),
        is_draft: false,
        title: Some("Fix race".to_owned()),
        head_branch: Some("feat/fix".to_owned()),
        base_branch: Some("main".to_owned()),
        checks_state: None,
        review_decision: None,
        mergeability: None,
        rebase_required: None,
        additions: None,
        deletions: None,
    };
    let key = pr.key();
    state.open_thread_pr(None, pr);
    let mut detail = test_pr_detail("acme/r3", 42, "Fix race");
    detail.head_sha = Some("abc1234".to_owned());
    detail.capabilities = Some(PullRequestCapabilities::default());
    state.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: key.clone(),
        detail: Box::new(detail.clone()),
    });
    state.apply_event(ClientEvent::PullRequestDiffLoaded {
        key: key.clone(),
        diff: PullRequestDiffResult {
            patch: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1,2 @@\n fn a() {}\n+fn b() {}\n".to_owned(),
            truncated: false,
            next_cursor: None,
        },
    });
    let _ = commands(&sent);
    let gen0 = state.active_pr_view.as_ref().unwrap().head_generation;

    // 1. Generating a review guide returns `Running`, which schedules polling.
    state.apply_event(ClientEvent::PullRequestReviewGuideLoaded {
        key: key.clone(),
        head_generation: gen0,
        result: Ok(Box::new(PullRequestReviewGuideResult {
            guide: None,
            run: Some(crate::protocol::PullRequestReviewGuideRun::Running {
                head_sha: "abc1234".to_owned(),
                started_at: "2026-12-28T00:00:00Z".to_owned(),
            }),
            current_head_sha: Some("abc1234".to_owned()),
        })),
    });
    assert!(state.active_pr_view.as_ref().unwrap().review_guide_next_poll.is_some());

    // Advancing past poll deadline triggers `LoadPullRequestReviewGuide`.
    state.active_pr_view.as_mut().unwrap().review_guide_next_poll =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    let mut rt = mount(state);
    rt.update(|s, tx| {
        s.poll_active_pr_review_guide(tx);
    });
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestReviewGuide { head_generation, .. } if *head_generation == gen0
    )));

    // 2. Optimistic filesViewed toggle survives a late initial read and re-fetches on save error.
    rt.state.toggle_active_pr_file_viewed(0);
    assert!(rt.state.active_pr_view.as_ref().unwrap().viewed_files.contains("src/lib.rs"));
    let _ = commands(&sent);
    rt.state.apply_event(ClientEvent::PullRequestFilesViewedLoaded {
        key: key.clone(),
        head_generation: gen0,
        result: Ok(Box::new(PullRequestFilesViewedResult {
            files: vec![PullRequestFileViewed {
                path: "src/lib.rs".to_owned(),
                state: "unviewed".to_owned(),
            }],
            truncated: false,
        })),
    });
    assert!(
        rt.state.active_pr_view.as_ref().unwrap().viewed_files.contains("src/lib.rs"),
        "pending optimistic viewed toggle must not be overwritten by a late read"
    );
    rt.state.apply_event(ClientEvent::PullRequestFilesViewedSaved {
        key: key.clone(),
        head_generation: gen0,
        files: vec![("src/lib.rs".to_owned(), true)],
        result: Err("server rejected".to_owned()),
    });
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestFilesViewed { .. }
    )));

    // 3. New head SHA bumps `head_generation`, invalidates guide/artifacts, and drops stale replies.
    let mut pushed = detail.clone();
    pushed.head_sha = Some("newhead999".to_owned());
    rt.state.apply_event(ClientEvent::PullRequestDetailLoaded {
        key: key.clone(),
        detail: Box::new(pushed),
    });
    let gen1 = rt.state.active_pr_view.as_ref().unwrap().head_generation;
    assert!(gen1 > gen0);
    assert!(rt.state.active_pr_view.as_ref().unwrap().review_guide_next_poll.is_none());

    // A stale review guide from gen0 is ignored.
    rt.state.apply_event(ClientEvent::PullRequestReviewGuideLoaded {
        key: key.clone(),
        head_generation: gen0,
        result: Ok(Box::new(PullRequestReviewGuideResult {
            guide: Some(PullRequestReviewGuide {
                head_sha: "abc1234".to_owned(),
                generated_at: "2026-12-28T00:00:00Z".to_owned(),
                stops: Vec::new(),
            }),
            run: None,
            current_head_sha: Some("abc1234".to_owned()),
        })),
    });
    assert!(rt.state.active_pr_view.as_ref().unwrap().review_guide.is_none());
}

#[test]
fn tier2_provider_auth_stream_settings_rollback_semver_overrides_and_permissions() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");

    // 1. Host settings rollback on ServerSettingsUpdated(Err(_)) + RefreshServerConfig.
    state.apply_server_settings_json(&json!({
        "fastWorktreeCheckout": false,
        "enableAgentBrowserAccess": true,
        "mcpServers": {
            "linear": { "enabled": true, "transport": { "type": "http", "url": "https://mcp.linear.app/sse" } }
        }
    }));
    state.update_server_setting_bool("enableAgentBrowserAccess", false, "Disabled");
    assert!(!state.server_settings.enable_agent_browser_access);
    let _ = commands(&sent);
    state.apply_event(ClientEvent::ServerSettingsUpdated {
        result: Err("forbidden".to_owned()),
    });
    assert!(
        state.server_settings.enable_agent_browser_access,
        "rejected optimistic host setting must immediately revert to confirmed value"
    );
    assert!(commands(&sent).iter().any(|c| matches!(c, ClientCommand::RefreshServerConfig)));

    // 2. Provider auth stays busy through `starting` -> `waiting` and clears + refreshes on `succeeded`.
    state.start_provider_auth("codex");
    assert!(state.provider_auth_busy.contains("codex"));
    state.apply_event(ClientEvent::ProviderAuthStateLoaded {
        instance_id: "codex".to_owned(),
        result: Ok(Box::new(ProviderAuthState {
            instance_id: "codex".to_owned(),
            phase: "starting".to_owned(),
            flow_id: Some("flow-7".to_owned()),
            authorization_url: None,
            expires_at: None,
            message: Some("Starting sign-in.".to_owned()),
            interaction: None,
        })),
    });
    assert!(state.provider_auth_busy.contains("codex"));
    let _ = commands(&sent);
    state.apply_event(ClientEvent::ProviderAuthStateLoaded {
        instance_id: "codex".to_owned(),
        result: Ok(Box::new(ProviderAuthState {
            instance_id: "codex".to_owned(),
            phase: "succeeded".to_owned(),
            flow_id: Some("flow-7".to_owned()),
            authorization_url: None,
            expires_at: None,
            message: Some("Signed in".to_owned()),
            interaction: None,
        })),
    });
    assert!(!state.provider_auth_busy.contains("codex"));
    let done_cmds = commands(&sent);
    assert!(done_cmds.iter().any(|c| matches!(c, ClientCommand::RefreshProviders)));
    assert!(done_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::ProviderAuthUnsubscribe { instance_id } if instance_id == "codex"
    )));

    // 3. Semver ordering rejects downgrades, and `desktop-managed` hosts hide self-update.
    assert!(crate::protocol::is_newer_semver("0.3.0", "0.2.9"));
    assert!(!crate::protocol::is_newer_semver("0.2.0", "0.2.1"));
    assert!(!crate::protocol::is_newer_semver("0.2.0", "0.2.0"));
    assert!(crate::protocol::is_newer_semver("1.0.0", "1.0.0-nightly.1"));
    state.environment.server_version = "0.3.0".to_owned();
    state.environment.capabilities.server_self_update = Some("desktop-managed".to_owned());
    state.latest_server_release = Some(ServerNpmRelease {
        version: "0.2.9".to_owned(),
        database_migration: None,
    });
    assert!(!state.can_self_update_server());
    assert!(state.newer_server_release().is_none());

    // 4. Thread MCP override toggle preserves unrelated explicit overrides on ThreadShell.
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        let mut mcp_servers = std::collections::BTreeMap::new();
        mcp_servers.insert("hidden-srv".to_owned(), false);
        let mut skills = std::collections::BTreeMap::new();
        skills.insert("keep-skill".to_owned(), true);
        t.tool_overrides = Some(Box::new(crate::protocol::ThreadToolOverrides {
            mcp_servers,
            skills,
        }));
    }
    state.thread_agent_tools.insert(
        tid.clone(),
        AgentToolsList {
            mcp_servers: vec![AgentToolsMcpServer {
                name: "linear".to_owned(),
                enabled: true,
                settings_enabled: true,
                ..Default::default()
            }],
            skills: Vec::new(),
        },
    );
    let _ = commands(&sent);
    state.toggle_thread_mcp_server(&tid, "linear");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SetThreadToolOverrides { mcp_servers, skills, .. }
            if mcp_servers.get("linear") == Some(&false)
                && mcp_servers.get("hidden-srv") == Some(&false)
                && skills.get("keep-skill") == Some(&true)
    )));

    // Overlapping LoadAgentTools queues a follow-up reload rather than dropping it.
    state.thread_agent_tools_loading.insert(tid.clone());
    state.load_thread_agent_tools(&tid);
    assert!(state.thread_agent_tools_reload_pending.contains(&tid));
    let _ = commands(&sent);
    state.apply_event(ClientEvent::AgentToolsLoaded {
        thread_id: tid.clone(),
        result: Ok(Box::new(AgentToolsList::default())),
    });
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::LoadAgentTools { thread_id } if thread_id == &tid
    )));

    // 5. Upstream permission scopes: orchestration:operate alone is denied for maintain/SC/workflow.
    state.auth_session.authenticated = true;
    state.auth_session.scopes = None;
    state.auth_session.permissions = Some(vec![
        "orchestration:read".to_owned(),
        "orchestration:operate".to_owned(),
        "settings:write".to_owned(),
    ]);
    state.environment.capabilities.server_self_update = Some("npm".to_owned());
    state.environment.capabilities.create_worktree_ahead = Some(true);
    state.fast_worktree_checkout = true;
    state.draft_threads.insert(tid.clone());
    assert!(!state.can_reclaim_database_space());
    assert!(!state.can_self_update_server());
    let _ = commands(&sent);
    state.request_reclaim_database_space();
    assert!(!state.confirming_db_reclaim);
    state.update_server_now();
    state.maybe_prepare_worktree_ahead();
    assert!(commands(&sent).is_empty(), "missing environment:maintain and source-control:write must block RPCs");
}

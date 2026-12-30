#![forbid(unsafe_code)]

pub mod scenes;

use std::collections::HashMap;

use serde_json::json;

use crate::protocol::{
    ApprovalRequestItem, AuthAccessSnapshot, AuthClientMetadata, AuthClientSession,
    AuthConnectDevice, AuthConnectDeviceRequest, AuthPairingLink, AuthSessionState,
    CommandExecutionItem, EnvironmentCapabilities, EnvironmentDescriptor, EnvironmentPlatform,
    IssueComment, IssueDetail, IssueEntry, IssueLinkedPullRequest, IssueState,
    LatestVisibleMessage, ModelCapabilities, ModelSelection, PeerLinkSummary,
    PendingRuntimeRequestSummary, ProjectEntry, ProjectScript, ProjectShell, ProviderOptionChoice,
    ProviderOptionDescriptor, PullRequestActor, PullRequestEntry, PullRequestLabel,
    ScheduledTaskSummary, SecretRequestItem, ServerProvider, ServerProviderModel,
    ServerProviderSkill, ServerProviderSlashCommand, ServerProviderSlashCommandInput,
    ServerProviderUsageLimits, ServerProviderUsageWindow, SubagentItem, ThreadShell, TimelineItem,
    TodoStep, UsageBucket, UsageCategoryCost, UsageSource, UsageSourceFingerprint, UsageSummary,
    UsageTokenTotals, UserInputOption, UserInputQuestion, VcsBranchChanges, VcsPrSummary, VcsRef,
    VcsStatus, VcsWorkingFile, VcsWorkingTree, WorkflowQuestion, WorkflowRun,
    WorkflowRunsSnapshot, WorkflowSummary, epoch_secs_now, iso8601_utc_from_epoch_secs,
};

pub struct DemoWorkspace {
    pub environment: EnvironmentDescriptor,
    pub auth_session: AuthSessionState,
    pub auth_access: AuthAccessSnapshot,
    pub peer_links: Vec<PeerLinkSummary>,
    pub providers: Vec<ServerProvider>,
    pub projects: Vec<ProjectShell>,
    pub threads: Vec<ThreadShell>,
    pub timelines: HashMap<String, Vec<TimelineItem>>,
    pub thread_diffs: HashMap<String, String>,
    pub vcs_status: VcsStatus,
    pub vcs_refs: Vec<VcsRef>,
    pub files: Vec<ProjectEntry>,
    pub file_contents: HashMap<String, String>,
    pub terminal_history: String,
    pub pull_requests: Vec<PullRequestEntry>,
    pub issues: Vec<IssueEntry>,
    pub issue_details: Vec<IssueDetail>,
    pub workflows: WorkflowRunsSnapshot,
    pub scheduled_tasks: Vec<ScheduledTaskSummary>,
    pub usage_summary: UsageSummary,
}

fn issue_details(issues: &[IssueEntry]) -> Vec<IssueDetail> {
    let actor = |login: &str| PullRequestActor { login: login.to_owned(), name: None };
    let comment = |id: &str, by: &str, at: &str, body: &str| IssueComment {
        id: id.to_owned(),
        author: Some(actor(by)),
        body: body.to_owned(),
        created_at: at.to_owned(),
        internal: false,
    };
    let linked = |number, title: &str, state: &str, closes_issue| IssueLinkedPullRequest {
        repository: "pingdotgg/t3code".to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/pingdotgg/t3code/pull/{number}"),
        state: state.to_owned(),
        is_draft: false,
        closes_issue,
    };
    vec![
        IssueDetail {
            summary: issues[0].clone(),
            assignees: vec![actor("alice"), actor("bob")],
            created_at: "2026-12-04T16:20:00Z".to_owned(),
            body: "The desktop app idles at **1.4 GB** with six threads open. Most of it is one \
                   Chromium renderer per window.\n\n\
                   ## What we want\n\n\
                   - Under 200 MB with the same six threads\n\
                   - No dropped frames while a long reply streams in\n\
                   - The same keyboard shortcuts as today\n\n\
                   ```sh\nvmmap --summary $(pgrep -f \"T3 Code\") | grep -i footprint\n```"
                .to_owned(),
            comments: vec![
                comment(
                    "ic-1",
                    "bob",
                    "2026-12-16T18:05:00Z",
                    "Reproduced on an M2 Air. Closing the diff panel gives back about 300 MB.",
                ),
                comment(
                    "ic-2",
                    "alice",
                    "2026-12-18T01:15:00Z",
                    "The Rune prototype sits at `96 MB` with the same threads. Let’s keep going.",
                ),
            ],
            comments_cursor: Some("older".to_owned()),
            linked_pull_requests: vec![
                linked(415, "fix(server): bound Effect RPC output window during bursty PTY output", "open", false),
                linked(402, "Measure renderer memory in CI", "merged", true),
            ],
            ..IssueDetail::default()
        },
        IssueDetail {
            summary: issues[1].clone(),
            created_at: "2026-12-11T09:40:00Z".to_owned(),
            body: "After the lid opens the socket looks alive for up to a minute, and nothing \
                   that was sent in that time arrives."
                .to_owned(),
            comments_unavailable: true,
            ..IssueDetail::default()
        },
    ]
}

/// Feed both native previews through the same activity calculations as live data.
pub fn load_activity(s: &mut crate::app::AppState, first: &str) {
    use crate::protocol::{Prompt, RunInterval};

    let activity = s
        .recent_activity
        .environments
        .entry(s.environment.environment_id.clone())
        .or_default()
        .entry("thr-rune-port".to_owned())
        .or_default();
    let start = format!("{first}T09:00:00Z")
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    for (day, prompts, mobile, words, human, agent) in [
        (0, 17, 1, 370, 65, 250),
        (2, 27, 3, 715, 110, 340),
        (3, 41, 6, 1104, 180, 585),
        (4, 29, 1, 781, 130, 430),
        (5, 31, 4, 823, 90, 635),
        (6, 38, 6, 1027, 175, 460),
    ] {
        let start_ms = start + day * 86_400_000;
        for i in 0..prompts {
            activity.prompts.insert(
                format!("{day}-{i}"),
                Prompt {
                    at_ms: start_ms + human * 60_000 * i as i64 / (prompts - 1) as i64,
                    words: words / prompts + usize::from(i < words % prompts),
                    mobile: Some(i < mobile),
                },
            );
        }
        activity.runs.insert(
            day.to_string(),
            RunInterval {
                start_ms,
                end_ms: start_ms + agent * 60_000,
            },
        );
    }
}

fn demo_slash_commands() -> Vec<ServerProviderSlashCommand> {
    [
        ("compact", "Compact conversation context to free up the window", Some("focus instructions")),
        ("review", "Review current branch changes for bugs and regressions", None),
        ("goal", "Run thoroughly until the goal is fully achieved", Some("goal description")),
        ("grill-me", "Align on design decisions through an interactive interview", None),
    ]
    .into_iter()
    .map(|(name, desc, hint)| ServerProviderSlashCommand {
        name: name.to_owned(),
        description: Some(desc.to_owned()),
        input: hint.map(|h| ServerProviderSlashCommandInput { hint: h.to_owned() }),
    })
    .collect()
}

fn demo_skills() -> Vec<ServerProviderSkill> {
    [
        (
            "test-t3-app",
            "Test T3 App",
            "Verify web and desktop UI in an isolated browser panel",
            "Test T3 Code web and desktop UI against isolated state",
        ),
        (
            "launch-video",
            "Launch Video",
            "Produce a 1920x1080 feature announcement clip",
            "Make a short launch video from the real app",
        ),
    ]
    .into_iter()
    .map(|(name, display, short_desc, desc)| ServerProviderSkill {
        name: name.to_owned(),
        display_name: Some(display.to_owned()),
        short_description: Some(short_desc.to_owned()),
        description: Some(desc.to_owned()),
        path: format!(".agents/skills/{name}/SKILL.md"),
        scope: Some("project".to_owned()),
        enabled: true,
        user_invocation_only: None,
        user_invocable: Some(true),
    })
    .collect()
}

pub fn build_demo_workspace() -> DemoWorkspace {
    let environment = EnvironmentDescriptor {
        environment_id: "demo-local".to_owned(),
        label: "Demo Workspace".to_owned(),
        platform: EnvironmentPlatform {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            machine: Some("mac-studio".to_owned()),
        },
        server_version: "0.1.16".to_owned(),
        orchestration_protocol_version: Some(2),
        capabilities: EnvironmentCapabilities {
            thread_stop: Some(true),
            thread_force_stop: Some(true),
            ..EnvironmentCapabilities::default()
        },
        ..EnvironmentDescriptor::default()
    };

    let effort_caps = Some(ModelCapabilities {
        option_descriptors: vec![
            ProviderOptionDescriptor {
                id: "reasoningEffort".to_owned(),
                label: "Reasoning".to_owned(),
                kind: "select".to_owned(),
                description: None,
                options: vec![
                    ProviderOptionChoice {
                        id: "low".to_owned(),
                        label: "Low".to_owned(),
                        description: Some("Fastest responses".to_owned()),
                        is_default: Some(false),
                    },
                    ProviderOptionChoice {
                        id: "medium".to_owned(),
                        label: "Medium".to_owned(),
                        description: Some("Balanced speed and depth".to_owned()),
                        is_default: Some(false),
                    },
                    ProviderOptionChoice {
                        id: "high".to_owned(),
                        label: "High".to_owned(),
                        description: Some("Deep reasoning for complex edits".to_owned()),
                        is_default: Some(true),
                    },
                    ProviderOptionChoice {
                        id: "xhigh".to_owned(),
                        label: "Extra High".to_owned(),
                        description: Some("Maximum reasoning budget".to_owned()),
                        is_default: Some(false),
                    },
                ],
                current_value: Some(json!("high")),
                role: Some("reasoning".to_owned()),
            },
            ProviderOptionDescriptor {
                id: "fastMode".to_owned(),
                label: "Fast".to_owned(),
                kind: "boolean".to_owned(),
                description: None,
                options: Vec::new(),
                current_value: Some(json!(false)),
                role: None,
            },
        ],
        option_profile_id: None,
    });

    let mk_model = |slug: &str,
                    name: &str,
                    short_name: &str,
                    is_default: bool,
                    is_legacy: bool,
                    badge: Option<&str>,
                    capabilities: Option<ModelCapabilities>| ServerProviderModel {
        slug: slug.to_owned(),
        name: name.to_owned(),
        short_name: Some(short_name.to_owned()),
        sub_provider: None,
        is_default: Some(is_default),
        is_legacy: Some(is_legacy),
        notice: None,
        badge: badge.map(str::to_owned),
        capabilities,
    };

    let mk_window = |id: &str,
                     kind: &str,
                     label: &str,
                     used_percent: f64,
                     reset_in_secs: i64,
                     duration_mins: u64| ServerProviderUsageWindow {
        id: id.to_owned(),
        kind: kind.to_owned(),
        label: label.to_owned(),
        used_percent,
        resets_at: Some(iso8601_utc_from_epoch_secs(epoch_secs_now() + reset_in_secs)),
        overage_allowed: None,
        window_duration_mins: Some(duration_mins),
    };

    let providers = vec![
        ServerProvider {
            instance_id: "claude-code".to_owned(),
            driver: "claudeAgent".to_owned(),
            display_name: Some("Claude Code".to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            auth: None,
            models: vec![
                mk_model("claude-sonnet-4-6", "Claude Sonnet 4.6", "Sonnet 4.6", true, false, Some("new"), effort_caps.clone()),
                mk_model("claude-opus-4-6", "Claude Opus 4.6", "Opus 4.6", false, false, None, effort_caps.clone()),
                mk_model("claude-haiku-4-5", "Claude Haiku 4.5", "Haiku 4.5", false, false, None, None),
                mk_model("claude-3-7-sonnet", "Claude 3.7 Sonnet", "Sonnet 3.7", false, true, None, None),
            ],
            slash_commands: demo_slash_commands(),
            skills: demo_skills(),
            workspace_snapshots: Vec::new(),
            workspace_rescanned_at: None,
            catalog_digest: None,
            usage_limits: Some(ServerProviderUsageLimits {
                checked_at: iso8601_utc_from_epoch_secs(epoch_secs_now()),
                windows: vec![
                    mk_window("claude-5h", "session", "5-hour session", 38.0, 9_400, 300),
                    mk_window("claude-weekly", "weekly", "Weekly limit", 54.0, 260_000, 10_080),
                ],
                zero_spend_cap: None,
                unavailable: None,
            }),
            ..Default::default()
        },
        ServerProvider {
            instance_id: "codex".to_owned(),
            driver: "codex".to_owned(),
            display_name: Some("Codex".to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            auth: None,
            models: vec![
                mk_model("gpt-5.4", "GPT-5.4", "GPT-5.4", true, false, Some("new"), effort_caps),
                mk_model("gpt-5.4-mini", "GPT-5.4 Mini", "GPT-5.4 Mini", false, false, None, None),
            ],
            slash_commands: demo_slash_commands(),
            skills: demo_skills(),
            workspace_snapshots: Vec::new(),
            workspace_rescanned_at: None,
            catalog_digest: None,
            usage_limits: Some(ServerProviderUsageLimits {
                checked_at: iso8601_utc_from_epoch_secs(epoch_secs_now()),
                windows: vec![
                    mk_window("codex-5h", "session", "5-hour session", 22.0, 12_800, 300),
                    mk_window("codex-weekly", "weekly", "Weekly limit", 31.0, 410_000, 10_080),
                ],
                zero_spend_cap: None,
                unavailable: None,
            }),
            ..Default::default()
        },
        ServerProvider {
            instance_id: "replay".to_owned(),
            driver: "acp".to_owned(),
            display_name: Some("Replay (dev)".to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            auth: None,
            slash_commands: Vec::new(),
            skills: Vec::new(),
            workspace_snapshots: Vec::new(),
            workspace_rescanned_at: None,
            catalog_digest: None,
            usage_limits: None,
            models: vec![mk_model("replay-default", "Replay Scripted", "Replay", true, false, None, None)],
            ..Default::default()
        },
    ];

    let mk_script = |id: &str, name: &str, command: &str, icon: &str| ProjectScript {
        id: id.to_owned(),
        name: name.to_owned(),
        command: command.to_owned(),
        icon: icon.to_owned(),
        ..ProjectScript::default()
    };
    let projects = vec![
        ProjectShell {
            id: "proj-t3code".to_owned(),
            title: "t3code".to_owned(),
            workspace_root: "~/src/t3code".to_owned(),
            repository_identity: None,
            default_model_selection: Some(Box::new(ModelSelection::new("claude-code", "claude-sonnet-4-6"))),
            pinned_at: Some("2026-12-17T10:00:00Z".to_owned()),
            archived_at: None,
            created_at: "2026-12-01T09:00:00Z".to_owned(),
            updated_at: "2026-12-18T03:04:00Z".to_owned(),
            scripts: vec![
                mk_script("dev", "Dev server", "vp run dev", "play"),
                mk_script("test", "Tests", "vp test run", "test"),
                mk_script("lint", "Lint", "vp check", "lint"),
            ]
            .into_boxed_slice(),
        },
        ProjectShell {
            id: "proj-connect".to_owned(),
            title: "t3-connect".to_owned(),
            workspace_root: "~/src/t3-connect".to_owned(),
            repository_identity: None,
            default_model_selection: Some(Box::new(ModelSelection::new("codex", "gpt-5.4"))),
            pinned_at: None,
            archived_at: None,
            created_at: "2026-12-05T14:20:00Z".to_owned(),
            updated_at: "2026-12-17T22:15:00Z".to_owned(),
            scripts: Box::default(),
        },
        ProjectShell {
            id: "proj-scratch".to_owned(),
            title: "Scratch".to_owned(),
            workspace_root: "~/scratch".to_owned(),
            ..ProjectShell::default()
        },
    ];

    let threads = vec![
        ThreadShell {
            id: "thr-rune-port".to_owned(),
            project_id: "proj-t3code".to_owned(),
            title: "Full native Rune desktop client".to_owned(),
            model_selection: Box::new(ModelSelection::new("claude-code", "claude-sonnet-4-6")),
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "default".to_owned(),
            branch: Some("feat/desktop-rune".into()),
            worktree_path: Some("~/.t3/worktrees/t3code/desktop-rune".into()),
            activity_run_started_at: Some("2026-12-18T02:58:10Z".into()),
            status: "running".to_owned(),
            latest_visible_message: Some(Box::new(LatestVisibleMessage {
                role: "assistant".to_owned(),
                text: "Ported chat, split DiffView, Files explorer, Git panel, PTY terminal, and command palette.".to_owned(),
                updated_at: "2026-12-18T03:35:00Z".to_owned(),
            })),
            item_count: 7,
            visible_item_count: Some(7),
            created_at: "2026-12-18T02:58:00Z".to_owned(),
            updated_at: "2026-12-18T03:35:00Z".to_owned(),
            pinned_at: Some("2026-12-18T02:59:00Z".into()),
            active_run_id: Some("run-101".into()),
            pull_requests: vec![crate::protocol::ThreadPullRequestLink {
                host: "github.com".to_owned(),
                repository: "t3tools/t3code".to_owned(),
                number: 3795,
                url: "https://github.com/t3tools/t3code/pull/3795".to_owned(),
                source: "created".to_owned(),
                linked_at: "2026-12-18T03:00:00Z".to_owned(),
                snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                    state: Some("open".to_owned()),
                    title: Some("Native Rune desktop client".to_owned()),
                    head_branch: Some("feat/desktop-rune".to_owned()),
                    base_branch: Some("main".to_owned()),
                    additions: Some(4120),
                    deletions: Some(12),
                    ..Default::default()
                })),
            }],
            ..ThreadShell::default()
        },
        ThreadShell {
            id: "thr-ws-backpressure".to_owned(),
            project_id: "proj-t3code".to_owned(),
            title: "Audit WebSocket Ack window backpressure".to_owned(),
            model_selection: Box::new(ModelSelection::new("codex", "gpt-5.4")),
            runtime_mode: "approval-required".to_owned(),
            interaction_mode: "default".to_owned(),
            branch: Some("fix/ws-ack-window".into()),
            status: "waiting".to_owned(),
            pending_runtime_request: Some(Box::new(PendingRuntimeRequestSummary {
                request_id: "req-42".to_owned(),
                request_kind: Some("command".to_owned()),
                created_at: None,
            })),
            latest_visible_message: Some(Box::new(LatestVisibleMessage {
                role: "assistant".to_owned(),
                text: "Waiting for approval to run benchmark against apps/server.".to_owned(),
                updated_at: "2026-12-18T02:41:00Z".to_owned(),
            })),
            item_count: 4,
            visible_item_count: Some(4),
            created_at: "2026-12-18T02:10:00Z".to_owned(),
            updated_at: "2026-12-18T02:41:00Z".to_owned(),
            ..ThreadShell::default()
        },
        ThreadShell {
            id: "thr-diff-virtualization".to_owned(),
            project_id: "proj-t3code".to_owned(),
            title: "Virtualize large checkpoint diffs".to_owned(),
            model_selection: Box::new(ModelSelection::new("claude-code", "claude-opus-4-6")),
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "plan".to_owned(),
            branch: Some("perf/checkpoint-diffs".into()),
            status: "idle".to_owned(),
            latest_visible_message: Some(Box::new(LatestVisibleMessage {
                role: "assistant".to_owned(),
                text: "Diff rows stay under 0.6ms p95 frame time at 10k lines.".to_owned(),
                updated_at: "2026-12-17T23:18:00Z".to_owned(),
            })),
            item_count: 3,
            visible_item_count: Some(3),
            created_at: "2026-12-17T21:00:00Z".to_owned(),
            updated_at: "2026-12-17T23:18:00Z".to_owned(),
            settled_at: Some("2026-12-17T23:20:00Z".into()),
            ..ThreadShell::default()
        },
        ThreadShell {
            id: "thr-relay-reconnect".to_owned(),
            project_id: "proj-connect".to_owned(),
            title: "Graceful QUIC tunnel reconnect after sleep".to_owned(),
            model_selection: Box::new(ModelSelection::new("codex", "gpt-5.4")),
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "default".to_owned(),
            branch: Some("fix/quic-wake".into()),
            status: "idle".to_owned(),
            latest_visible_message: Some(Box::new(LatestVisibleMessage {
                role: "assistant".to_owned(),
                text: "Added connection probe racing on wake before rotating the session.".to_owned(),
                updated_at: "2026-12-17T19:45:00Z".to_owned(),
            })),
            item_count: 2,
            visible_item_count: Some(2),
            created_at: "2026-12-17T18:10:00Z".to_owned(),
            updated_at: "2026-12-17T19:45:00Z".to_owned(),
            ..ThreadShell::default()
        },
    ];

    let mut timelines = HashMap::new();

    timelines.insert(
        "thr-rune-port".to_owned(),
        vec![
            TimelineItem::UserMessage {
                id: "it-1".to_owned(),
                message_id: "msg-1".to_owned(),
                text: "Port the T3 Code desktop experience to native Rune: chat, split DiffView, project file explorer, Git controls, PTY terminal drawer, command palette, and managed local server.".to_owned(),
                attachments: Vec::new(),
                timestamp: "02:58".to_owned(),
                automation: None,
            },
            TimelineItem::Reasoning {
                id: "it-2".to_owned(),
                text: "Audited packages/contracts/src/rpc.ts, orchestrationV2.ts, terminal.ts, git.ts, and project.ts. Every desktop workflow maps 1:1 to Effect RPC JSON methods over /ws plus HTTP snapshots.".to_owned(),
                streaming: false,
                started_at: Some("2026-12-18T02:58:10Z".to_owned()),
                updated_at: Some("2026-12-18T02:58:42Z".to_owned()),
            },
            TimelineItem::TodoList {
                id: "it-todo".to_owned(),
                explanation: Some("Full Rune desktop port milestones".to_owned()),
                steps: vec![
                    TodoStep { step: "HTTP + Effect RPC v2 WebSocket transport & local t3 serve supervisor".to_owned(), status: "completed".to_owned() },
                    TodoStep { step: "Chat timeline with approvals, plans, subagents, checkpoints & Markdown".to_owned(), status: "completed".to_owned() },
                    TodoStep { step: "Split/Unified DiffView, File Explorer + CodeView, Git & PTY Terminal drawer".to_owned(), status: "completed".to_owned() },
                    TodoStep { step: "Command Palette (⌘K), New Thread (⌘N), Settings & Multi-Environment persistence".to_owned(), status: "completed".to_owned() },
                ],
                started_at: Some("2026-12-18T02:58:45Z".to_owned()),
                updated_at: Some("2026-12-18T02:59:50Z".to_owned()),
            },
            TimelineItem::CommandExecution(Box::new(CommandExecutionItem {
                id: "it-3".to_owned(),
                title: Some("Running cargo test".to_owned()),
                command: "cargo test --manifest-path apps/desktop-rune/Cargo.toml".to_owned(),
                description: Some("Verify headless Rune UI, protocol codecs, and live HTTP/WS RPC client".to_owned()),
                output: Some(
                    "\x1b[32mrunning 8 tests\x1b[0m\ntest protocol::tests::decodes_shell_snapshot_and_applies_patch ... \x1b[32mok\x1b[0m\ntest client::tests::connects_over_http_and_streams_effect_rpc_over_websocket ... \x1b[32mok\x1b[0m\ntest app::tests::switches_workspace_tabs_and_terminal_drawer ... \x1b[32mok\x1b[0m\ntest result: \x1b[1;32mok\x1b[0m. 8 passed; 0 failed".to_owned(),
                ),
                output_from: None,
                exit_code: Some(0),
                running: false,
                started_at: Some("2026-12-18T02:59:00Z".to_owned()),
                updated_at: Some("2026-12-18T02:59:24Z".to_owned()),
            })),
            TimelineItem::Subagent(Box::new(SubagentItem {
                id: "it-sub".to_owned(),
                subagent_id: Some("sub-1".to_owned()),
                title: "Verify Effect RPC Ack backpressure & live server handshake".to_owned(),
                status: "completed".to_owned(),
                driver: Some("antigravity".to_owned()),
                provider_instance_id: Some("antigravity".to_owned()),
                origin: Some("provider_native".to_owned()),
                child_thread_id: Some("thr-ws-backpressure".to_owned()),
                progress: None,
                summary: Some("Confirmed Ack envelopes flow cleanly for shell, thread, and terminal.attach streams.".to_owned()),
                started_at: Some("2026-12-18T02:59:25Z".to_owned()),
                completed_at: Some("2026-12-18T03:00:12Z".to_owned()),
                updated_at: Some("2026-12-18T03:00:12Z".to_owned()),
            })),
            TimelineItem::Checkpoint {
                id: "it-chk".to_owned(),
                checkpoint_id: "chk-1".to_owned(),
                scope_id: "default".to_owned(),
                turn_count: 1,
                files_count: 3,
            },
            TimelineItem::AssistantMessage {
                id: "it-5".to_owned(),
                message_id: "msg-2".to_owned(),
                text: concat!(
                    "The native **T3 Code (Rune)** desktop client is ported end-to-end with zero Electron or Chromium runtime.\n\n",
                    "### Ported surfaces\n",
                    "- **Chat & Orchestration (`⌘1`):** Project-grouped sidebar (Active / Settled / Archived), inline thread controls (Pin, Settle, Fork, Rename, Archive, Delete), live model/provider & mode pickers, interactive approval & question cards, checkpoints, and streaming Markdown.\n",
                    "- **Diff Viewer (`⌘D` / `⌘5`):** Full virtualized **Unified / Split `DiffView`** backed by `orchestration.getFullThreadDiff`.\n",
                    "- **Workspace Files (`⌘6`):** Project directory tree, content search (`projects.searchContents`), and syntax-highlighted `CodeView`.\n",
                    "- **PTY Terminal (`⌘J`) & Right Panel (`⌥⌘B`):** Server-hosted terminal streaming via `terminal.attach` + `AnsiLogView`, live branch switcher, pull, and stacked Commit / Push / PR actions.\n",
                    "- **Managed Local Server & Multi-Env (`⇧⌘,`):** Start/stop a local `t3 serve` process directly from the UI, or switch between saved local, Tailscale, and T3 Connect environments.\n\n",
                    "```bash\n",
                    "cargo build --release --manifest-path apps/desktop-rune/Cargo.toml && ./apps/desktop-rune/target/release/t3-desktop-rune\n",
                    "```\n\n",
                    "Press **`⌘K`** for the Command Palette, **`⌘N`** to launch a new thread, or switch to **Diff** / **Files** in the toolbar."
                )
                .to_owned(),
                streaming: false,
                timestamp: "03:35".to_owned(),
                meta: None,
            },
        ],
    );

    timelines.insert(
        "thr-ws-backpressure".to_owned(),
        vec![
            TimelineItem::UserMessage {
                id: "w-1".to_owned(),
                message_id: "wm-1".to_owned(),
                text: "Verify that Effect RPC streaming subscriptions send Ack frames on every Chunk so withOutputWindow never stalls.".to_owned(),
                attachments: Vec::new(),
                timestamp: "02:10".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "w-2".to_owned(),
                message_id: "wm-2".to_owned(),
                text: "Confirmed: `orchestration.subscribeThread` and `terminal.attach` enforce an output window and wait for `{\"_tag\":\"Ack\",\"requestId\":...}` frames on each chunk.".to_owned(),
                streaming: false,
                timestamp: "02:39".to_owned(),
                meta: None,
            },
            TimelineItem::ApprovalRequest(Box::new(ApprovalRequestItem {
                id: "w-app".to_owned(),
                request_id: "req-42".to_owned(),
                request_kind: "command".to_owned(),
                options: None,
                prompt: "vp test run apps/server/src/terminal/OutputProtocol.test.ts".to_owned(),
                reason: Some("Verify server output-window release rate under bursty PTY output.".to_owned()),
                status: "pending".to_owned(),
            })),
            TimelineItem::UserInputRequest {
                id: "w-ask".to_owned(),
                request_id: "req-43".to_owned(),
                status: "pending".to_owned(),
                response_mode: None,
                answered_map: std::collections::BTreeMap::new(),
                questions: vec![UserInputQuestion {
                    id: "q-ack".to_owned(),
                    header: "Ack Window".to_owned(),
                    question: "Should the Rune client batch Ack frames or ack each chunk immediately?".to_owned(),
                    options: vec![
                        UserInputOption {
                            value: None,
                            label: "Ack each chunk immediately (Recommended)".to_owned(),
                            description: Some("Lowest streaming latency for token deltas and PTY output.".to_owned()),
                            preview: None,
                        },
                        UserInputOption {
                            value: None,
                            label: "Batch every 4 chunks".to_owned(),
                            description: Some("Slightly fewer outbound frames during bulk log dumps.".to_owned()),
                            preview: None,
                        },
                    ],
                    ..Default::default()
                }],
            },
            TimelineItem::SecretRequest(Box::new(SecretRequestItem {
                id: "w-secret".to_owned(),
                label: "Staging NPM Publish Token".to_owned(),
                reason: "Needed once for the publish dry run.".to_owned(),
                url: Some("https://www.npmjs.com/settings/tokens".to_owned()),
                placeholder: Some("npm_••••••••••••••••".to_owned()),
                delivery: Some("env".to_owned()),
                fields: Vec::new(),
                status: "pending".to_owned(),
            })),
        ],
    );

    timelines.insert(
        "thr-diff-virtualization".to_owned(),
        vec![
            TimelineItem::UserMessage {
                id: "d-1".to_owned(),
                message_id: "dm-1".to_owned(),
                text: "Draft a plan for virtualized multi-file checkpoint diffs in the Rune desktop client.".to_owned(),
                attachments: Vec::new(),
                timestamp: "21:00".to_owned(),
                automation: None,
            },
            TimelineItem::ProposedPlan {
                id: "d-plan".to_owned(),
                markdown: concat!(
                    "1. Fetch unified patch via `orchestration.getFullThreadDiff`.\n",
                    "2. Parse patch into `Vec<FileDiff>` using `rune_kit::diff::parse`.\n",
                    "3. Mount `DiffView` with `FoldRow::LineInfo`, sticky headers, and Unified/Split toggle."
                )
                .to_owned(),
                streaming: false,
            },
            TimelineItem::AssistantMessage {
                id: "d-2".to_owned(),
                message_id: "dm-2".to_owned(),
                text: "`rune_kit::diff::DiffView` virtualizes visible lines and folds unchanged context hunks automatically, keeping layout work proportional to the viewport.".to_owned(),
                streaming: false,
                timestamp: "23:18".to_owned(),
                meta: None,
            },
        ],
    );

    timelines.insert(
        "thr-relay-reconnect".to_owned(),
        vec![
            TimelineItem::UserMessage {
                id: "r-1".to_owned(),
                message_id: "rm-1".to_owned(),
                text: "Make sure remote environments don't drop live thread streams when a laptop wakes from sleep.".to_owned(),
                attachments: Vec::new(),
                timestamp: "18:10".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "r-2".to_owned(),
                message_id: "rm-2".to_owned(),
                text: "Implemented a fast probe on system wake that keeps healthy sockets alive and only opens a replacement session when the probe times out.".to_owned(),
                streaming: false,
                timestamp: "19:45".to_owned(),
                meta: None,
            },
        ],
    );

    let sample_patch = concat!(
        "diff --git a/apps/desktop-rune/src/client.rs b/apps/desktop-rune/src/client.rs\n",
        "--- a/apps/desktop-rune/src/client.rs\n",
        "+++ b/apps/desktop-rune/src/client.rs\n",
        "@@ -220,7 +220,16 @@ impl Session {\n",
        "     fn subscribe_shell(&mut self) -> Result<(), String> {\n",
        "-        // initial stub\n",
        "-        Ok(())\n",
        "+        if let Some(old_id) = self.shell_sub_id.take() {\n",
        "+            let _ = self.send_ws_json(&RpcInterruptEnvelope::new(old_id));\n",
        "+        }\n",
        "+        let req_id = self.next_id(\"shell\");\n",
        "+        let payload = json!({\n",
        "+            \"afterSequence\": self.shell_sequence,\n",
        "+            \"acceptShellDeltas\": true,\n",
        "+        });\n",
        "+        self.send_ws_json(&RpcRequestEnvelope::new(&req_id, \"orchestration.subscribeShell\", payload))?;\n",
        "+        self.shell_sub_id = Some(req_id);\n",
        "+        Ok(())\n",
        "     }\n",
        " }\n",
        "diff --git a/apps/desktop-rune/src/local_server.rs b/apps/desktop-rune/src/local_server.rs\n",
        "--- /dev/null\n",
        "+++ b/apps/desktop-rune/src/local_server.rs\n",
        "@@ -0,0 +1,10 @@\n",
        "+pub struct ManagedLocalServer {\n",
        "+    pub base_url: String,\n",
        "+    pub bearer_token: String,\n",
        "+    child: std::process::Child,\n",
        "+}\n",
        "+\n",
        "+impl Drop for ManagedLocalServer {\n",
        "+    fn drop(&mut self) {\n",
        "+        let _ = self.child.kill();\n",
        "+    }\n",
        "+}\n",
    );

    let mut thread_diffs = HashMap::new();
    thread_diffs.insert("thr-rune-port".to_owned(), sample_patch.to_owned());

    let vcs_status = VcsStatus {
        is_repo: true,
        ref_name: Some("feat/desktop-rune".to_owned()),
        has_working_tree_changes: true,
        working_tree: VcsWorkingTree {
            files: vec![
                VcsWorkingFile {
                    path: "apps/desktop-rune/src/client.rs".to_owned(),
                    insertions: 142,
                    deletions: 18,
                },
                VcsWorkingFile {
                    path: "apps/desktop-rune/src/local_server.rs".to_owned(),
                    insertions: 148,
                    deletions: 0,
                },
                VcsWorkingFile {
                    path: "apps/desktop-rune/src/ui/diff_view.rs".to_owned(),
                    insertions: 94,
                    deletions: 0,
                },
            ],
            insertions: 384,
            deletions: 18,
            ..Default::default()
        },
        branch_changes: Some(VcsBranchChanges {
            base_ref: Some("origin/main".to_owned()),
            insertions: 512,
            deletions: 48,
        }),
        ahead_count: 2,
        behind_count: 0,
        ahead_of_default_count: 4,
        pr: Some(VcsPrSummary {
            number: 418,
            title: "feat(desktop-rune): native GPU desktop client on Rune".to_owned(),
            url: "https://github.com/pingdotgg/t3code/pull/418".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    };

    let vcs_refs = vec![
        VcsRef {
            name: "feat/desktop-rune".to_owned(),
            current: true,
            is_default: false,
            is_remote: Some(false),
        },
        VcsRef {
            name: "main".to_owned(),
            current: false,
            is_default: true,
            is_remote: Some(false),
        },
        VcsRef {
            name: "fix/ws-ack-window".to_owned(),
            current: false,
            is_default: false,
            is_remote: Some(false),
        },
    ];

    let files = vec![
        ProjectEntry { path: "apps/desktop-rune/Cargo.toml".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/rune.toml".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/src/main.rs".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/src/client.rs".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/src/local_server.rs".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/src/protocol.rs".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
        ProjectEntry { path: "apps/desktop-rune/src/ui/mod.rs".to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: Some(false) },
    ];

    let mut file_contents = HashMap::new();
    file_contents.insert(
        "apps/desktop-rune/Cargo.toml".to_owned(),
        concat!(
            "[package]\n",
            "name = \"t3-desktop-rune\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n\n",
            "[dependencies]\n",
            "rune = { git = \"https://github.com/anomalyco/rune\", rev = \"b5f789a...\" }\n",
            "rune-kit = { git = \"https://github.com/anomalyco/rune\", features = [\"syntax\", \"markdown\", \"ansi-log\", \"code-editor\"] }\n"
        )
        .to_owned(),
    );
    file_contents.insert(
        "apps/desktop-rune/src/main.rs".to_owned(),
        concat!(
            "fn main() {\n",
            "    let chrome = Chrome {\n",
            "        full_size_content: true,\n",
            "        traffic_lights: Some((16.0, 25.0)),\n",
            "        drag_regions: true,\n",
            "    };\n",
            "    App::new(spec).chrome(chrome).run();\n",
            "}\n"
        )
        .to_owned(),
    );
    file_contents.insert(
        "apps/desktop-rune/src/local_server.rs".to_owned(),
        concat!(
            "/// Launches and supervises a local `t3 serve` process on a free loopback port.\n",
            "/// Keeps state isolated from `~/.t3/userdata` and stops cleanly on exit.\n",
            "pub struct ManagedLocalServer {\n",
            "    pub base_url: String,\n",
            "    pub bearer_token: String,\n",
            "}\n"
        )
        .to_owned(),
    );

    let terminal_history = concat!(
        "\x1b[36m~/src/t3code\x1b[0m \x1b[35m(feat/desktop-rune)\x1b[0m $ cargo test --manifest-path apps/desktop-rune/Cargo.toml\n",
        "\x1b[32m   Compiling\x1b[0m t3-desktop-rune v0.1.0\n",
        "\x1b[32m    Finished\x1b[0m `test` profile [unoptimized + debuginfo] target(s) in 0.92s\n",
        "\x1b[1mrunning 8 tests\x1b[0m\n",
        "test protocol::tests::decodes_shell_snapshot_and_applies_patch ... \x1b[32mok\x1b[0m\n",
        "test client::tests::connects_over_http_and_streams_effect_rpc_over_websocket ... \x1b[32mok\x1b[0m\n",
        "test app::tests::switches_workspace_tabs_and_terminal_drawer ... \x1b[32mok\x1b[0m\n",
        "test result: \x1b[1;32mok\x1b[0m. 8 passed; 0 failed; finished in 0.25s\n",
        "\x1b[36m~/src/t3code\x1b[0m \x1b[35m(feat/desktop-rune)\x1b[0m $ \n"
    )
    .to_owned();

    let auth_session = AuthSessionState {
        authenticated: true,
        session_id: Some("sess-rune-local".to_owned()),
        session_method: Some("bearer-access-token".to_owned()),
        scopes: Some(vec![
            "orchestration:read".to_owned(),
            "orchestration:operate".to_owned(),
            "terminal:operate".to_owned(),
            "access:read".to_owned(),
            "access:write".to_owned(),
        ]),
        permissions: Some(vec![
            "orchestration:read".to_owned(),
            "orchestration:operate".to_owned(),
            "settings:write".to_owned(),
            "providers:manage".to_owned(),
            "environment:maintain".to_owned(),
            "preview:operate".to_owned(),
            "diagnostics:read".to_owned(),
            "terminal:read".to_owned(),
            "terminal:operate".to_owned(),
            "source-control:write".to_owned(),
            "filesystem:read".to_owned(),
            "filesystem:write".to_owned(),
            "access:read".to_owned(),
            "access:write".to_owned(),
        ]),
        expires_at: Some("2027-01-18T00:00:00Z".to_owned()),
        unknown: false,
    };

    let auth_access = AuthAccessSnapshot {
        client_sessions: vec![
            AuthClientSession {
                session_id: "sess-rune-local".to_owned(),
                subject: "desktop-rune".to_owned(),
                method: "bearer-access-token".to_owned(),
                client: AuthClientMetadata {
                    label: Some("T3 Code (Rune)".to_owned()),
                    ip_address: Some("127.0.0.1".to_owned()),
                    device_type: "desktop".to_owned(),
                    os: Some("macOS".to_owned()),
                    browser: None,
                },
                issued_at: "2026-12-18T03:00:00Z".to_owned(),
                expires_at: "2027-01-18T03:00:00Z".to_owned(),
                connected: true,
                current: true,
                proof_key_thumbprint: None,
            },
            AuthClientSession {
                session_id: "sess-iphone-17".to_owned(),
                subject: "mobile-paired".to_owned(),
                method: "dpop-access-token".to_owned(),
                client: AuthClientMetadata {
                    label: Some("iPhone 17 Pro".to_owned()),
                    ip_address: Some("100.64.0.10".to_owned()),
                    device_type: "mobile".to_owned(),
                    os: Some("iOS 26".to_owned()),
                    browser: None,
                },
                issued_at: "2026-12-17T18:10:00Z".to_owned(),
                expires_at: "2027-01-17T18:10:00Z".to_owned(),
                connected: true,
                current: false,
                proof_key_thumbprint: None,
            },
        ],
        pairing_links: vec![AuthPairingLink {
            id: "pair-pending-1".to_owned(),
            subject: "connect-device".to_owned(),
            label: Some("iPad Pro via T3 Connect".to_owned()),
            scopes: vec!["orchestration:read".to_owned(), "orchestration:operate".to_owned()],
            created_at: "2026-12-18T03:30:00Z".to_owned(),
            expires_at: "2026-12-18T04:00:00Z".to_owned(),
            connect_device_request: Some(AuthConnectDeviceRequest {
                verification_code: "K7M4-X9P2".to_owned(),
                client: Some(AuthClientMetadata {
                    label: Some("iPad Pro".to_owned()),
                    ip_address: None,
                    device_type: "mobile".to_owned(),
                    os: Some("iPadOS".to_owned()),
                    browser: Some("Safari".to_owned()),
                }),
            }),
        }],
        connect_devices: vec![AuthConnectDevice {
            proof_key_thumbprint: "thumb-9f8a7b6c".to_owned(),
            verification_code: "R3T8-V2N6".to_owned(),
            client: Some(AuthClientMetadata {
                label: Some("MacBook Air (Travel)".to_owned()),
                ip_address: None,
                device_type: "desktop".to_owned(),
                os: Some("macOS".to_owned()),
                browser: None,
            }),
            approved_at: "2026-12-10T14:22:00Z".to_owned(),
        }],
    };

    let peer_links = vec![PeerLinkSummary {
        environment_id: "env-gpu-vps".to_owned(),
        label: "hetzner-gpu-01".to_owned(),
        urls: vec!["https://gpu01.tailnet.ts.net".to_owned()],
        access: "full-access".to_owned(),
        status: "reachable".to_owned(),
        last_error: None,
        linked_at: "2026-12-01T10:00:00Z".to_owned(),
        expires_at: "2027-03-01T10:00:00Z".to_owned(),
        last_reached_at: Some("2026-12-27T12:55:00Z".to_owned()),
    }];

    let mk_pr = |project: (&str, &str),
                 repo: &str,
                 number: u64,
                 title: &str,
                 author: (&str, &str),
                 head_branch: &str,
                 state: &str,
                 viewer_review_requested: bool,
                 checks_state: Option<&str>,
                 review_decision: Option<&str>,
                 diff: (usize, usize),
                 updated_at: &str,
                 labels: &[&str]| PullRequestEntry {
        provider: "github".to_owned(),
        host: "github.com".to_owned(),
        project_id: project.0.to_owned(),
        project_title: project.1.to_owned(),
        repository: repo.to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        author: Some(Box::new(PullRequestActor {
            login: author.0.to_owned(),
            name: Some(author.1.to_owned()),
        })),
        head_branch: head_branch.to_owned(),
        base_branch: "main".to_owned(),
        state: state.to_owned(),
        is_draft: false,
        mergeability: if state == "open" { "mergeable" } else { state }.to_owned(),
        rebase_required: (state == "open").then_some(false),
        viewer_review_requested,
        checks_state: checks_state.map(str::to_owned),
        review_decision: review_decision.map(str::to_owned),
        additions: diff.0 as u32,
        deletions: diff.1 as u32,
        updated_at: updated_at.to_owned(),
        labels: labels
            .iter()
            .map(|name| PullRequestLabel { name: (*name).to_owned() })
            .collect(),
        ..Default::default()
    };

    let pull_requests = vec![
        mk_pr(
            ("proj-t3code", "t3code"), "t3tools/t3code", 3795,
            "feat(desktop-rune): native GPU desktop client on Rune",
            ("octocat", "Octo Cat"), "feat/desktop-rune", "open", false,
            Some("passing"), Some("approved"), (4820, 42), "2026-12-18T03:50:00Z", &["desktop", "rust"],
        ),
        mk_pr(
            ("proj-t3code", "t3code"), "pingdotgg/t3code", 415,
            "fix(server): bound Effect RPC output window during bursty PTY output",
            ("octocat", "Octo Cat"), "fix/ws-ack-window", "open", false,
            Some("passing"), Some("changes-requested"), (118, 31), "2026-12-18T02:40:00Z", &["server"],
        ),
        mk_pr(
            ("proj-t3code", "t3code"), "pingdotgg/t3code", 419,
            "perf(cache): expand search pool and hot-load catalog defaults",
            ("monalisa", "Mona Lisa"), "perf/search-cache", "open", true,
            Some("passing"), Some("review-required"), (340, 48), "2026-12-18T02:10:00Z", &["perf"],
        ),
        mk_pr(
            ("proj-connect", "t3-connect"), "acme/connect-relay", 92,
            "perf(relay): reuse DPoP host sessions across cold reconnects",
            ("octocat", "Octo Cat"), "perf/dpop-cache", "merged", false,
            Some("passing"), Some("approved"), (214, 19), "2026-12-18T01:10:00Z", &["relay"],
        ),
        mk_pr(
            ("proj-connect", "t3-connect"), "acme/connect-relay", 88,
            "chore(relay): deprecate legacy poll fallback endpoint",
            ("alice", "Alice"), "chore/drop-poll", "closed", false,
            None, None, (0, 0), "2026-12-17T19:00:00Z", &[],
        ),
    ];

    let issues = vec![
        IssueEntry {
            project_id: "proj-t3code".to_owned(),
            project_title: "t3code".to_owned(),
            tracker: "github".to_owned(),
            scope: "pingdotgg/t3code".to_owned(),
            key: "392".to_owned(),
            display_key: "#392".to_owned(),
            title: "Drop Electron memory footprint with a native GPU shell".to_owned(),
            url: "https://github.com/pingdotgg/t3code/issues/392".to_owned(),
            author: Some(PullRequestActor {
                login: "alice".to_owned(),
                name: Some("Alice".to_owned()),
            }),
            state: IssueState {
                category: "open".to_owned(),
                name: "Open".to_owned(),
            },
            labels: vec![
                PullRequestLabel { name: "performance".to_owned() },
                PullRequestLabel { name: "desktop".to_owned() },
            ],
            comment_count: 14,
            updated_at: "2026-12-18T01:15:00Z".to_owned(),
            host: "github.com".to_owned(),
        },
        IssueEntry {
            project_id: "proj-connect".to_owned(),
            project_title: "t3-connect".to_owned(),
            tracker: "github".to_owned(),
            scope: "acme/connect-relay".to_owned(),
            key: "84".to_owned(),
            display_key: "#84".to_owned(),
            title: "Auto-reconnect WebSocket streams seamlessly after macOS sleep/wake".to_owned(),
            url: "https://github.com/acme/connect-relay/issues/84".to_owned(),
            author: Some(PullRequestActor {
                login: "octocat".to_owned(),
                name: None,
            }),
            state: IssueState {
                category: "open".to_owned(),
                name: "In Progress".to_owned(),
            },
            labels: vec![PullRequestLabel { name: "reliability".to_owned() }],
            comment_count: 5,
            updated_at: "2026-12-17T22:10:00Z".to_owned(),
            host: "github.com".to_owned(),
        },
    ];
    let issue_details = issue_details(&issues);

    let workflows = WorkflowRunsSnapshot {
        workflows: vec![
            WorkflowSummary {
                name: "pr-triage".to_owned(),
                version: 3,
                triggers: vec!["webhook pull_request".to_owned()],
            },
            WorkflowSummary {
                name: "nightly-perf-audit".to_owned(),
                version: 2,
                triggers: vec!["daily at 03:00".to_owned()],
            },
        ],
        runs: vec![
            WorkflowRun {
                run_id: "wf-run-901".to_owned(),
                workflow: "pr-triage".to_owned(),
                title: "PR #418 security & contract audit".to_owned(),
                status: "waiting".to_owned(),
                detail: Some("Waiting on reviewer approval before posting summary".to_owned()),
                started_at: "2026-12-18T03:20:00Z".to_owned(),
                updated_at: "2026-12-18T03:28:00Z".to_owned(),
            },
            WorkflowRun {
                run_id: "wf-run-899".to_owned(),
                workflow: "nightly-perf-audit".to_owned(),
                title: "Nightly idle CPU & frame budget check".to_owned(),
                status: "completed".to_owned(),
                detail: Some("p50 frame CPU 0.04ms — within 16.67ms budget".to_owned()),
                started_at: "2026-12-18T03:00:00Z".to_owned(),
                updated_at: "2026-12-18T03:04:00Z".to_owned(),
            },
        ],
        questions: vec![WorkflowQuestion {
            run_id: "wf-run-901".to_owned(),
            name: "publish-review".to_owned(),
            request: json!({
                "title": "Post automated security checklist to PR #418?",
                "choices": ["Approve & Post", "Skip"]
            }),
            asked_at: "2026-12-18T03:28:00Z".to_owned(),
        }],
    };

    let scheduled_tasks = vec![
        ScheduledTaskSummary {
            id: "sched-1".to_owned(),
            title: "Morning PR & CI Digest".to_owned(),
            prompt: "Summarize open PRs with failing checks and flaky tests.".to_owned(),
            enabled: true,
            schedule: json!({ "type": "fixed_time", "timeOfDay": "09:00" }),
            project_id: "proj-t3code".to_owned(),
            next_run_at: Some(iso8601_utc_from_epoch_secs(epoch_secs_now() + 52_000)),
            last_run_at: Some("2026-12-18T09:00:00Z".to_owned()),
            last_run_status: Some("succeeded".to_owned()),
            run_count: 18,
            blocked_by_policy: None,
            workspace_strategy: json!({ "type": "root" }),
            model_selection: Some(ModelSelection::new("codex", "gpt-5.4")),
            runtime_mode: "approval-required".to_owned(),
            interaction_mode: "default".to_owned(),
            ..Default::default()
        },
        ScheduledTaskSummary {
            id: "sched-2".to_owned(),
            title: "Hourly Relay Health Check".to_owned(),
            prompt: "Inspect relay latency and QUIC reconnect counts.".to_owned(),
            enabled: false,
            schedule: json!({ "type": "interval", "everyMs": 3_600_000 }),
            project_id: "proj-connect".to_owned(),
            next_run_at: None,
            last_run_at: Some("2026-12-17T21:00:00Z".to_owned()),
            last_run_status: Some("succeeded".to_owned()),
            run_count: 42,
            blocked_by_policy: None,
            workspace_strategy: json!({
                "type": "worktree",
                "baseRef": "main",
                "startFromOrigin": true,
            }),
            model_selection: Some(ModelSelection::new("codex", "gpt-5.4")),
            runtime_mode: "full-access".to_owned(),
            interaction_mode: "default".to_owned(),
            ..Default::default()
        },
    ];

    let mk_bucket = |day: &str,
                     provider: &str,
                     model: &str,
                     uncached: u64,
                     cached: u64,
                     cache_write: u64,
                     output: u64,
                     reasoning: u64,
                     cost: f64,
                     savings: f64,
                     records: u64,
                     sessions: u64| UsageBucket {
        day: day.to_owned(),
        hour_start: None,
        provider: provider.to_owned(),
        model: model.to_owned(),
        source_path: None,
        totals: UsageTokenTotals {
            uncached_input_tokens: uncached,
            cached_input_tokens: cached,
            cache_creation_tokens: cache_write,
            output_tokens: output,
            reasoning_tokens: reasoning,
        },
        cost_usd: cost,
        t3_cost_usd: None,
        cache_savings_usd: savings,
        category_cost_usd: Some(UsageCategoryCost {
            input: cost * 0.28,
            cache_read: cost * 0.16,
            cache_write: cost * 0.12,
            output: cost * 0.44,
        }),
        fast_cost_usd: if provider == "codex" {
            Some(cost * 0.25)
        } else {
            None
        },
        ultrafast_cost_usd: None,
        speed_premium_usd: if provider == "codex" {
            Some(cost * 0.08)
        } else {
            None
        },
        cost_source: Some("modelPriced".to_owned()),
        records,
        unpriced_records: 0,
        unpriced_tokens: Some(0),
        sessions,
    };

    let mk_usage_source = |provider: &str, scanned_files: u64, distinct_sessions: u64| UsageSource {
        fingerprint: UsageSourceFingerprint {
            host_id: "demo-local".to_owned(),
            provider: provider.to_owned(),
            resolved_home_path: format!("~/.{provider}"),
            volume_id: "vol-1".to_owned(),
        },
        status: "ok".to_owned(),
        scanned_files,
        skipped_files: 0,
        malformed_records: 0,
        distinct_sessions,
        message: None,
        refreshing: None,
    };

    let usage_summary = UsageSummary {
        contract_version: 6,
        read_at: "2026-12-18T18:00:00Z".to_owned(),
        time_zone: "UTC".to_owned(),
        since_day: "2026-12-12".to_owned(),
        until_day: "2026-12-18".to_owned(),
        scan_duration_ms: 42,
        access_requests: Vec::new(),
        pricing: None,
        sources: vec![
            mk_usage_source("claude", 48, 24),
            mk_usage_source("codex", 31, 14),
            mk_usage_source("antigravity", 19, 9),
        ],
        buckets: vec![
            mk_bucket("2026-12-12", "claude", "claude-sonnet-4-6", 140_000, 2_100_000, 95_000, 74_000, 12_000, 8.40, 14.20, 42, 4),
            mk_bucket("2026-12-12", "codex", "gpt-5.4", 82_000, 980_000, 0, 39_000, 11_000, 4.10, 6.20, 21, 2),
            mk_bucket("2026-12-13", "claude", "claude-opus-4-6", 220_000, 3_600_000, 180_000, 118_000, 34_000, 19.60, 29.40, 58, 5),
            mk_bucket("2026-12-13", "antigravity", "gemini-4-neon", 190_000, 2_400_000, 40_000, 96_000, 28_000, 6.80, 11.10, 34, 3),
            mk_bucket("2026-12-14", "claude", "claude-sonnet-4-6", 160_000, 2_900_000, 120_000, 88_000, 18_000, 11.20, 19.50, 49, 4),
            mk_bucket("2026-12-14", "codex", "gpt-5.4", 150_000, 2_250_000, 0, 74_000, 24_000, 10.40, 14.80, 38, 4),
            mk_bucket("2026-12-15", "claude", "claude-opus-4-6", 310_000, 4_850_000, 260_000, 162_000, 48_000, 26.80, 42.10, 79, 6),
            mk_bucket("2026-12-15", "codex", "gpt-5.4-mini", 110_000, 1_420_000, 0, 62_000, 14_000, 3.20, 5.10, 44, 3),
            mk_bucket("2026-12-15", "antigravity", "gemini-4-neon", 240_000, 3_100_000, 55_000, 128_000, 36_000, 9.40, 14.90, 41, 3),
            mk_bucket("2026-12-16", "claude", "claude-sonnet-4-6", 195_000, 3_420_000, 145_000, 106_000, 22_000, 14.10, 23.80, 62, 5),
            mk_bucket("2026-12-16", "codex", "gpt-5.4", 210_000, 3_150_000, 0, 98_000, 32_000, 15.20, 21.40, 52, 4),
            mk_bucket("2026-12-17", "claude", "claude-opus-4-6", 260_000, 4_120_000, 210_000, 138_000, 41_000, 21.90, 35.60, 68, 5),
            mk_bucket("2026-12-17", "antigravity", "gemini-4-neon", 285_000, 3_880_000, 70_000, 154_000, 44_000, 11.60, 18.20, 53, 4),
            mk_bucket("2026-12-18", "claude", "claude-sonnet-4-6", 182_400, 2_840_000, 112_000, 94_200, 18_500, 12.42, 20.68, 64, 5),
            mk_bucket("2026-12-18", "codex", "gpt-5.4", 135_000, 1_920_000, 0, 64_800, 19_200, 9.86, 13.94, 39, 3),
        ],
    };

    DemoWorkspace {
        environment,
        auth_session,
        auth_access,
        peer_links,
        providers,
        projects,
        threads,
        timelines,
        thread_diffs,
        vcs_status,
        vcs_refs,
        files,
        file_contents,
        terminal_history,
        pull_requests,
        issues,
        issue_details,
        workflows,
        scheduled_tasks,
        usage_summary,
    }
}

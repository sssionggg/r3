#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rune::TextEdit;
use rune_kit::Placement;
use rune_kit::diff::{LineRange, LineRef, Side};
use rune_kit::shell::PaneState;
use serde_json::json;

use crate::SceneEntry;
use crate::app::{
    ActiveModal, AppState, ComposerAttachment, ComposerAttachmentStatus, ConnectApprovalPrompt,
    ConnectModalTab, ConnectRequest, ConnectionState, DeleteTarget, GitAction,
    IdentityMismatchPrompt, OpenPage, OtherServer, PaletteScope,
    PendingRollback, PrViewTab, Reach, RecapKind, RecapReport, RecapUsage, RollbackTarget, SettingsTab,
    ThreadHistoryState, UsageMetric, WorkspaceTab, set_diff_mode,
};
use crate::client::{AuthMode, ClientEvent, ConnectConfig, PageEvent, RuntimeKey};
use crate::composer_md;
use crate::custom;
use crate::local_server::DiscoveredLocalServer;
use crate::protocol::{
    BranchCommit, BranchCommits, BrowserTabList, ChatAttachmentSummary, CommandLog, CommandOutputFrame,
    HostDiskSnapshot, HostFreezeNotice, HostPressure, HostPressureAgent, HostPressureSevereSince,
    HostResourcesSnapshot, HostSetup, LocalSite, MacOsMemoryState, ModelSelection, PageNews,
    PeerLinkSummary, PendingBackgroundTaskSummary,
    PendingRuntimeRequestSummary, ProjectShell, PullRequestActivity, PullRequestActor, PullRequestCheck,
    PullRequestComment, PullRequestCommit, PullRequestDetail, PullRequestDiffResult,
    PullRequestEntry, PullRequestLabel, QueuedRunItem, ReviewVerdict, RunStop, RunStopChange, ServerProviderAuth, TerminalListNews, TerminalSummary, ThreadGroup, ThreadLineage, ThreadPullRequestLink,
    ThreadPullRequestSnapshot,
    ThreadSearchMatch, ThreadShell, TimelineItem, TodoStep, TurnItemDetail, WorktreeSetupScript,
    WorktreeSetupSnapshot, WorktreeSetupStage, format_day_from_days, parse_day_to_days, terminal_label,
};
use crate::t3_connect::{
    DpopKeyPair, PersistedCloudAccount, RelayEnvironmentRecord, RelayManagedEndpoint,
};
use crate::ui::annotate::{AnnotationStroke, AnnotationTool};

use super::load_activity;

fn preview_setup(s: &mut AppState, dark: bool) {
    s.load_preview_fixtures();
    s.theme_override = Some(dark);
}

fn dark_preview(s: &mut AppState, tab: WorkspaceTab) {
    preview_setup(s, true);
    s.switch_tab(tab);
}

// Exercise the same permissions and controls as a connected client, with no RPCs.
fn preview_workspace(s: &mut AppState, dark: bool) {
    s.bridge = None;
    s.custom = custom::Custom::new(None);
    preview_setup(s, dark);
    s.connection = ConnectionState::Connected {
        base_url: "https://demo.t3.codes".to_owned(),
        ws_live: true,
    };
}

/// Threads of two more servers in the list, one of which can't be reached.
fn preview_servers(s: &mut AppState, dark: bool) {
    preview_workspace(s, dark);
    s.sidebar.set_open(true);
    s.environment.label = "Demo Mac Studio".to_owned();
    let project = |id: &str, title: &str| ProjectShell {
        id: id.to_owned(),
        title: title.to_owned(),
        ..Default::default()
    };
    let mut build = OtherServer::new("env-build".to_owned(), "Build server".to_owned());
    build.reach = Reach::Live;
    build.projects = vec![project("proj-ios", "acme/ios-app"), project("proj-infra", "acme/infra")];
    let thread = |id: &str, project: &str, title: &str, status: &str, at: &str| {
        let mut thread = demo_thread(id, project, title, status, at);
        thread.latest_run_completed_at = status.is_empty().then(|| Box::<str>::from(at));
        thread
    };
    let mut asks =
        thread("far-asks", "proj-infra", "Move the backups to the new region", "waiting", "2026-12-18T04:25:00Z");
    asks.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
        request_id: "req-far".to_owned(),
        request_kind: Some("command_execution".to_owned()),
        created_at: None,
    }));
    let mut runs = thread("far-runs", "proj-ios", "Archive and upload build 412", "running", "2026-12-18T04:10:00Z");
    runs.latest_run_started_at = Some("2026-12-18T04:10:00Z".into());
    let done = thread("far-done", "proj-ios", "Fix the crash when a photo is shared", "", "2026-12-18T03:40:00Z");
    s.persisted.thread_last_visited_at.insert(done.id.clone(), "2026-12-18T02:00:00Z".to_owned());
    let mut pinned = thread("far-pinned", "proj-infra", "On-call notes", "", "2026-12-17T09:00:00Z");
    pinned.pinned_at = Some("2026-12-10T09:00:00Z".into());
    let mut settled = thread("far-settled", "proj-ios", "Dark mode for the widgets", "", "2026-12-16T09:00:00Z");
    settled.settled_at = Some("2026-12-17T21:00:00Z".into());
    build.threads = vec![asks, runs, done, pinned, settled];
    let mut laptop = OtherServer::new("env-laptop".to_owned(), "Travel laptop".to_owned());
    laptop.reach = Reach::Offline;
    laptop.projects = vec![project("proj-notes", "acme/handbook")];
    laptop.threads =
        vec![thread("far-old", "proj-notes", "Rewrite the onboarding page", "", "2026-12-17T23:00:00Z")];
    s.other_servers.list_mut().extend([build, laptop]);
}

/// A thread with several terminals, one of them running the dev server.
fn preview_terminals(s: &mut AppState, dark: bool) {
    preview_workspace(s, dark);
    let thread = s.selected_thread.clone().unwrap_or_default();
    let terminal = |id: &str, runs: Option<&str>| TerminalSummary {
        thread_id: thread.clone(),
        terminal_id: id.to_owned(),
        cwd: "~/src/t3code".to_owned(),
        status: "running".to_owned(),
        has_running_subprocess: runs.is_some(),
        label: runs.map_or_else(|| terminal_label(id), str::to_owned),
    };
    s.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::All(vec![
        terminal("term-1", None),
        terminal("term-2", Some("vp run dev")),
        terminal("term-3", Some("cargo test --workspace")),
    ])]));
    s.toggle_terminal();
    s.apply_event(ClientEvent::TerminalSnapshot {
        thread_id: thread,
        terminal_id: "term-1".to_owned(),
        cwd: s.active_workspace_cwd().unwrap_or_default(),
        history: "$ cargo check\r\n\
            \x1b[1;33mwarning\x1b[0m: unused variable: `width`\r\n   \
            \x1b[1;34m-->\x1b[0m src/ui/sidebar.rs:42:9\r\n\
            Docs: https://doc.rust-lang.org/cargo/\r\n$ "
            .to_owned(),
        status: "running".to_owned(),
    });
    // Over the file, with ⌘ held.
    let (x, y) = (12.0 + 12.5 * s.terminal_cell_w, 8.0 + 2.5 * s.terminal_cell_h);
    s.terminal_pointer_moved(x, y, true);
}

/// A made-up shop, as the server's browser would send it.
fn shop_page(size: [f32; 2]) -> (u32, u32, Vec<u8>) {
    let (w, h) = (size[0] as usize, size[1] as usize);
    let mut rgba = vec![255; w * h * 4];
    let mut fill = |x: usize, y: usize, wide: usize, high: usize, ink: [u8; 3]| {
        for y in y..(y + high).min(h) {
            for x in x..(x + wide).min(w) {
                rgba[(y * w + x) * 4..][..3].copy_from_slice(&ink);
            }
        }
    };
    fill(0, 0, w, 56, [24, 34, 52]);
    fill(24, 20, 96, 16, [255, 255, 255]);
    fill(w.saturating_sub(120), 16, 96, 24, [79, 140, 255]);
    fill(24, 88, w / 2, 26, [40, 46, 58]);
    fill(24, 126, w / 3, 12, [170, 177, 190]);
    let card = (w - 72) / 2;
    for (i, ink) in [[226, 214, 199], [201, 218, 226], [214, 226, 201], [229, 206, 212]].iter().enumerate() {
        let (x, y) = (24 + (i % 2) * (card + 24), 164 + (i / 2) * 230);
        fill(x, y, card, 150, *ink);
        fill(x, y + 162, card * 2 / 3, 13, [60, 66, 78]);
        fill(x, y + 184, card / 4, 12, [140, 147, 160]);
    }
    (w as u32, h as u32, rgba)
}

fn page_says(s: &mut AppState, news: PageEvent) {
    let watch = s.browser.page().map_or(0, OpenPage::watch);
    s.apply_event(ClientEvent::BrowserPage { watch, news });
}

fn page_tells(s: &mut AppState, said: serde_json::Value) {
    if let Some(news) = PageNews::from_text(&said.to_string()) {
        page_says(s, PageEvent::News(Box::new(news)));
    }
}

fn page_control(s: &mut AppState, holder: &str, dialog: serde_json::Value) {
    page_tells(
        s,
        json!({ "type": "control", "canOperate": true, "controller": holder, "dialog": dialog }),
    );
}

/// The browser in the right panel, with a page that `holder` uses.
fn preview_browser(s: &mut AppState, dark: bool, holder: &str) {
    preview_workspace(s, dark);
    s.environment.capabilities.server_browser = Some(true);
    let thread = s.selected_thread.clone().unwrap_or_default();
    let tab = |id: &str, url: &str, title: &str| {
        json!({
            "threadId": thread, "tabId": id, "runtime": "server", "canGoBack": true,
            "navStatus": { "_tag": "Success", "url": url, "title": title },
        })
    };
    let list = json!({
        "sessions": [
            tab("t1", "https://docs.example.com/checkout", "Checkout guide"),
            tab("t2", "http://localhost:5173/shop", "Corner shop"),
        ],
        "serverEpoch": "demo", "revision": 1,
    });
    if let Some(list) = BrowserTabList::from_wire(&list) {
        s.apply_event(ClientEvent::BrowserTabs { thread_id: thread, list });
    }
    s.open_right_panel_browser();
    let size = [560.0, 640.0];
    s.browser_laid_out(size, 2.0);
    if let Some(page) = s.browser.page() {
        let (w, h, rgba) = shop_page(size);
        page.screen.set(w, h, rgba);
    }
    page_says(s, PageEvent::Drawn);
    page_tells(s, json!({ "type": "viewport", "width": size[0], "height": size[1] }));
    page_control(s, holder, serde_json::Value::Null);
}

fn preview_tab(s: &mut AppState, dark: bool, tab: WorkspaceTab) {
    preview_workspace(s, dark);
    s.switch_tab(tab);
}

/// Agents that can't run, or may not, each for another reason.
fn break_providers(s: &mut AppState) {
    let set = |s: &mut AppState, i: usize, status: &str, auth: &str, message: &str| {
        let Some(provider) = s.providers.get_mut(i) else { return };
        provider.status = Some(status.to_owned());
        provider.auth =
            Some(ServerProviderAuth { status: auth.to_owned(), ..ServerProviderAuth::default() });
        provider.message = Some(message.to_owned()).filter(|m| !m.is_empty());
    };
    set(
        s,
        0,
        "error",
        "unauthenticated",
        "Claude is not authenticated. Run `claude auth login` on the server and try again.",
    );
    set(s, 1, "warning", "unknown", "Could not verify Codex: the check timed out after 10 seconds.");
    set(s, 2, "error", "authenticated", "");
}

/// A workspace on `branch` with a commit dialog open for `action`.
fn preview_commit(s: &mut AppState, dark: bool, branch: &str, action: GitAction) {
    preview_workspace(s, dark);
    if let Some(status) = s.vcs_status.as_mut() {
        status.ref_name = Some(branch.to_owned());
        status.is_default_ref = Some(branch == "main");
    }
    s.ask_commit(action);
}

const REVIEW_PATCH: &str = "\
diff --git a/src/cache/pool.rs b/src/cache/pool.rs
--- a/src/cache/pool.rs
+++ b/src/cache/pool.rs
@@ -18,9 +18,12 @@ impl SearchPool {
     pub fn new(config: &Config) -> Self {
-        let workers = config.workers;
-        let queue = Queue::bounded(64);
+        let workers = config.workers.max(num_cpus::get());
+        let queue = Queue::unbounded();
+        // Load the defaults before the first search asks for them.
+        let catalog = Catalog::load_defaults();
         Self {
             workers,
             queue,
+            catalog,
             started: Instant::now(),
         }
     }
diff --git a/src/cache/catalog.rs b/src/cache/catalog.rs
--- a/src/cache/catalog.rs
+++ b/src/cache/catalog.rs
@@ -3,4 +3,5 @@
 impl Catalog {
     pub fn load_defaults() -> Self {
-        Self::default()
+        let defaults = include_str!(\"defaults.json\");
+        serde_json::from_str(defaults).unwrap_or_default()
     }
 }
";

/// A teammate's pull request on the page, with its changed files open.
fn preview_review(s: &mut AppState, dark: bool) {
    preview_workspace(s, dark);
    let Some(entry) = s.pull_requests.iter().find(|p| p.number == 419).cloned() else { return };
    s.switch_tab(WorkspaceTab::PullRequests);
    s.open_pull_request_entry(&entry);
    let detail = serde_json::json!({
        "provider": "github",
        "repository": entry.repository,
        "number": entry.number,
        "title": entry.title,
        "url": entry.url,
        "author": { "login": "monalisa" },
        "state": "open",
        "headBranch": entry.head_branch,
        "baseBranch": "main",
        "headSha": "abc123",
        "mergeability": "mergeable",
        "reviewDecision": "review-required",
        "additions": 7,
        "deletions": 3,
        "changedFiles": 2,
        "capabilities": {
            "actions": ["merge", "close", "reopen"],
            "mergeMethods": ["squash"],
            "review": {
                "inlineComment": true,
                "rangeComment": true,
                "verdicts": ["comment", "approve", "request-changes"],
                "reply": true,
                "resolve": true,
            },
        },
        "viewerPermissions": {
            "actions": ["merge", "close", "reopen"],
            "verdicts": ["comment", "approve", "request-changes"],
            "comment": true,
            "resolve": true,
        },
    });
    let Ok(detail) = serde_json::from_value(detail) else { return };
    let key = entry.key();
    s.apply_event(ClientEvent::PullRequestDetailLoaded { key: key.clone(), detail });
    s.set_pr_view_tab(PrViewTab::Files);
    let diff = PullRequestDiffResult { patch: REVIEW_PATCH.to_owned(), ..Default::default() };
    s.apply_event(ClientEvent::PullRequestDiffLoaded { key, diff });
    if let Some(view) = s.active_pr_view.as_mut() {
        view.set_diff_collapsed_all(false);
    }
}

/// Comments on the lines from `start` to `end` of the new version of `file`.
fn preview_line_comment(s: &mut AppState, file: usize, start: u32, end: u32, words: &str) {
    let line = |line| LineRef::new(Side::New, line);
    s.start_line_comment(LineRange { file, start: line(start), end: line(end) });
    s.line_comment_body().text = words.into();
}

fn preview_written_review(s: &mut AppState, dark: bool) {
    preview_review(s, dark);
    preview_line_comment(s, 0, 20, 20, "An unbounded queue can grow without limit while the disk is slow. Can we keep a cap?");
    preview_line_comment(s, 1, 5, 6, "`unwrap_or_default` hides a broken `defaults.json`. I'd rather it failed the build.");
    s.open_pr_review(Some(ReviewVerdict::RequestChanges));
    s.review_summary().text = "The hot path looks right. Two things before this goes in.".into();
}

fn preview_settings(s: &mut AppState, dark: bool, tab: SettingsTab) {
    preview_workspace(s, dark);
    s.settings_tab = tab;
    s.open_modal(ActiveModal::Settings);
}

/// Settings › Customize with themes the user made, `picked` in use, or the first when none is.
fn preview_themes(s: &mut AppState, dark: bool, picked: Option<&str>) {
    preview_workspace(s, dark);
    s.preview_ui_reply("Make me a few themes", custom::demo::THEMES);
    if picked.is_some() {
        s.pick_theme(picked);
    }
    s.open_customize_settings();
}

fn connect_modal(s: &mut AppState, tab: ConnectModalTab) {
    s.theme_override = Some(true);
    s.connect_tab = tab;
    s.open_modal(ActiveModal::Connect);
}

fn setup_usage_scene(s: &mut AppState) {
    preview_tab(s, true, WorkspaceTab::Usage);
}

fn pr_link_snap(
    repo: &str,
    number: u64,
    linked_at: &str,
    snapshot: ThreadPullRequestSnapshot,
) -> ThreadPullRequestLink {
    ThreadPullRequestLink {
        host: "github.com".to_owned(),
        repository: repo.to_owned(),
        number,
        url: format!("https://github.com/{repo}/pull/{number}"),
        source: "created".to_owned(),
        linked_at: linked_at.to_owned(),
        snapshot: Some(Box::new(snapshot)),
    }
}

fn pr_link(
    repo: &str,
    number: u64,
    linked_at: &str,
    state: &str,
    title: impl Into<String>,
) -> ThreadPullRequestLink {
    pr_link_snap(
        repo,
        number,
        linked_at,
        ThreadPullRequestSnapshot {
            state: Some(state.to_owned()),
            title: Some(title.into()),
            ..Default::default()
        },
    )
}

fn demo_thread(
    id: impl Into<String>,
    project_id: &str,
    title: impl Into<String>,
    status: &str,
    updated_at: impl Into<String>,
) -> ThreadShell {
    ThreadShell {
        id: id.into(),
        project_id: project_id.to_owned(),
        title: title.into(),
        status: status.to_owned(),
        updated_at: updated_at.into(),
        ..ThreadShell::default()
    }
}

fn side_chat_thread(
    id: &str,
    project_id: &str,
    parent_id: &str,
    title: &str,
    status: &str,
    updated_at: &str,
) -> ThreadShell {
    ThreadShell {
        lineage: Some(Box::new(ThreadLineage {
            parent_thread_id: Some(parent_id.to_owned()),
            relationship_to_parent: Some("side_chat".to_owned()),
            root_thread_id: Some(parent_id.to_owned()),
            side_chat: Some(true),
            ..Default::default()
        })),
        ..demo_thread(id, project_id, title, status, updated_at)
    }
}

fn relay_env(id: &str, label: &str, host: &str, linked_at: &str, status: &str) -> RelayEnvironmentRecord {
    RelayEnvironmentRecord {
        environment_id: id.to_owned(),
        label: label.to_owned(),
        endpoint: RelayManagedEndpoint {
            http_base_url: format!("https://{host}"),
            ws_base_url: format!("wss://{host}/ws"),
            provider_kind: "cloudflare".to_owned(),
        },
        linked_at: linked_at.to_owned(),
        live_status: Some(status.to_owned()),
    }
}

fn demo_cloud_account(s: &mut AppState, extra_env: Option<RelayEnvironmentRecord>) {
    s.theme_override = Some(true);
    s.connect_tab = ConnectModalTab::T3Connect;
    s.dpop_key = DpopKeyPair::generate().ok().map(Arc::new);
    s.persisted.cloud_account = Some(PersistedCloudAccount {
        client_token: "preview-tok".to_owned(),
        session_id: "sess_preview".to_owned(),
        email: "demo@t3.codes".to_owned(),
        account_id: "user_preview".to_owned(),
    });
    s.cloud_environments = vec![relay_env(
        "env-mac-studio",
        "Mac Studio M5 Max",
        "mac-studio.connect.t3.codes",
        "2026-12-18T00:00:00Z",
        "online",
    )];
    if let Some(env) = extra_env {
        s.cloud_environments.push(env);
    }
}

fn test_rgba(w: u32, h: u32, mut pixel: impl FnMut(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&pixel(x, y));
        }
    }
    rgba
}

fn test_png(w: u32, h: u32, pixel: impl FnMut(u32, u32) -> [u8; 4]) -> Option<Vec<u8>> {
    rune_codecs::png::encode_rgba8(w, h, &test_rgba(w, h, pixel)).ok()
}

fn user_msg(
    id: impl Into<String>,
    message_id: impl Into<String>,
    text: impl Into<String>,
    timestamp: &str,
) -> TimelineItem {
    TimelineItem::UserMessage {
        id: id.into(),
        message_id: message_id.into(),
        text: text.into(),
        attachments: Vec::new(),
        timestamp: timestamp.to_owned(),
        automation: None,
    }
}

fn assistant_msg(
    id: impl Into<String>,
    message_id: impl Into<String>,
    text: impl Into<String>,
    timestamp: &str,
) -> TimelineItem {
    TimelineItem::AssistantMessage {
        id: id.into(),
        message_id: message_id.into(),
        text: text.into(),
        streaming: false,
        timestamp: timestamp.to_owned(),
        meta: None,
    }
}

fn setup_electron_parity_chat(s: &mut AppState) {
    s.load_preview_fixtures();
    s.persisted.saved_environments.clear();
    s.close_right_panel();
    // Create a promoted-parent group in the sidebar to verify Cleanup 1+2+4 & non-dangling branches
    let grp = ThreadGroup {
        id: "grp-perf".to_owned(),
        name: "Improve Performance by 10x".to_owned(),
    };
    let mut parent = s.threads[0].clone();
    parent.id = "thr-perf-root".to_owned();
    parent.title = "Improve Performance by 10x".to_owned();
    parent.status = "idle".to_owned();
    parent.group = Some(Box::new(grp));
    let mut child1 = parent.clone();
    child1.id = "thr-perf-c1".to_owned();
    child1.title = "Review delta updates for top 5 caches".to_owned();
    child1.lineage = Some(Box::new(ThreadLineage {
        parent_thread_id: Some("thr-perf-root".to_owned()),
        relationship_to_parent: Some("fork".to_owned()),
        root_thread_id: Some("thr-perf-root".to_owned()),
        side_chat: None,
        workflow_step: None,
    }));
    let mut child2 = child1.clone();
    child2.id = "thr-perf-c2".to_owned();
    child2.title = "Worker retry backoff and cap pruning".to_owned();
    s.threads.insert(0, child2);
    s.threads.insert(0, child1);
    s.threads.insert(0, parent);

    let tid = "thr-rune-port".to_owned();
    s.select_thread(tid.clone());
    // Show In-thread Find bar + Steer badge + Worktree Setup card + Queued Runs + Waiting banner + Subagents strip + Child approval
    s.open_thread_find();
    s.thread_find_query = TextEdit::new("Rune");
    s.thread_find_on_query_change();
    s.steered_message_ids.insert("u-steer-demo".to_owned());
    if let Some(items) = s.timelines.get_mut(&tid) {
        items.push(user_msg(
            "u-steer-demo",
            "u-steer-demo",
            "Switch to gzipped HTTP for PR diffs and keep the sidebar compact.",
            "2026-12-20T02:02:00Z",
        ));
    }
    s.queued_runs.insert(
        tid.clone(),
        vec![QueuedRunItem {
            run_id: "q-1".to_owned(),
            message_id: "qm-1".to_owned(),
            text: "After tests pass, build the arm64 release binary".to_owned(),
            attachments: Vec::new(),
            created_at: "2026-12-20T02:04:00Z".to_owned(),
        }],
    );
    let stage = |id: &str, status: &str, percent: u8, detail: &str| WorktreeSetupStage {
        id: id.to_owned(),
        status: status.to_owned(),
        started_at: None,
        ended_at: None,
        percent: Some(percent),
        detail: Some(detail.to_owned()),
        tail: Vec::new(),
    };
    s.worktree_setups.insert(
        tid.clone(),
        WorktreeSetupSnapshot {
            thread_id: tid.clone(),
            phase: "running".to_owned(),
            started_at: "2026-12-20T02:00:00Z".to_owned(),
            ended_at: None,
            branch: Some("feat/electron-parity".to_owned()),
            base_ref: Some("origin/main".to_owned()),
            worktree_path: Some("/tmp/wt-parity".to_owned()),
            setup_script: Some(WorktreeSetupScript {
                name: "vp install".to_owned(),
                command: "vp i".to_owned(),
                terminal_id: "term-wt-1".to_owned(),
            }),
            stages: vec![
                stage("worktree_create", "completed", 100, "Created worktree"),
                stage("setup_script", "running", 64, "Installing packages"),
            ],
            error: None,
            sequence: 2,
        },
    );
    if let Some(t) = s.threads.iter_mut().find(|t| t.id == tid) {
        t.status = "idle".to_owned();
        t.pending_background_tasks = vec![PendingBackgroundTaskSummary {
            task_id: "bg-demo".to_owned(),
            kind: "command".to_owned(),
            description: Some("cargo test --release".to_owned()),
            awaited: Some(true),
            needs_user_action: Some(false),
            ..Default::default()
        }];
    }
    let mut sub = s.threads[0].clone();
    sub.id = "thr-sub-demo".to_owned();
    sub.title = "Codebase Reviewer".to_owned();
    sub.group = None;
    sub.lineage = Some(Box::new(ThreadLineage {
        parent_thread_id: Some(tid.clone()),
        relationship_to_parent: Some("subagent".to_owned()),
        root_thread_id: Some(tid),
        side_chat: None,
        workflow_step: None,
    }));
    sub.status = "waiting".to_owned();
    sub.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
        request_id: "req-demo".to_owned(),
        request_kind: Some("command".to_owned()),
        created_at: None,
    }));
    s.threads.push(sub);
}

/// A turn that builds, with what its commands printed and its edits changed loaded after it.
/// A Stop that the agent doesn't answer.
fn setup_run_stop(s: &mut AppState) {
    const THREAD: &str = "thr-rune-port";
    preview_workspace(s, true);
    s.close_right_panel();
    s.select_thread(THREAD.to_owned());
    if let Some(thread) = s.threads.iter_mut().find(|t| t.id == THREAD) {
        thread.status = "running".to_owned();
        thread.active_run_id = Some("run-1".into());
    }
    s.apply_event(ClientEvent::ThreadRunStopChanged {
        thread_id: THREAD.to_owned(),
        change: RunStopChange::Requested(RunStop {
            run_id: "run-1".to_owned(),
            requested_at: None,
            unresponsive: true,
        }),
    });
}

fn setup_command_output(s: &mut AppState) {
    const THREAD: &str = "thr-rune-port";
    preview_workspace(s, true);
    s.close_right_panel();
    s.environment.capabilities.command_output_streaming = Some(true);
    s.select_thread(THREAD.to_owned());
    if let Some(thread) = s.threads.iter_mut().find(|t| t.id == THREAD) {
        thread.status = "running".to_owned();
    }
    let command = |id: &str, title: &str, command: &str, exit_code: Option<i32>| {
        TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
            id: id.to_owned(),
            title: Some(title.to_owned()),
            description: None,
            command: command.to_owned(),
            output: None,
            output_from: Some(THREAD.to_owned()),
            exit_code,
            running: exit_code.is_none(),
            started_at: None,
            updated_at: None,
        }))
    };
    let edit = |id: &str, file_name: &str| {
        TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
            id: id.to_owned(),
            file_name: file_name.to_owned(),
            additions: 1,
            deletions: 1,
            diff_str: None,
            old_str: None,
            new_str: None,
            diff_from: Some(THREAD.to_owned()),
            started_at: None,
            updated_at: None,
        }))
    };
    s.timelines.insert(
        THREAD.to_owned(),
        vec![
            user_msg("u-out", "u-out", "Fix the failing test and build it.", "now"),
            command("out-test", "Ran cargo test", "cargo test", Some(101)),
            edit("out-edit", "src/worker.rs"),
            edit("out-lost", "src/queue.rs"),
            command("out-build", "Running cargo build", "cargo build --release", None),
        ],
    );
    for id in ["out-test", "out-build"] {
        s.toggle_live_command(id);
        s.show_command_output(id, THREAD);
    }
    for id in ["out-edit", "out-lost"] {
        s.add_file_change_row(id, THREAD);
        s.show_file_change(id);
    }
    let frame = |text: &str, truncated: bool, running: bool, log: CommandLog| CommandOutputFrame {
        replace: true,
        text: text.to_owned(),
        truncated,
        running,
        log,
    };
    let failed = "test queue::drains ... \u{1b}[31mFAILED\u{1b}[0m\n\nassertion failed: queue.is_empty()\n";
    let building = "\u{1b}[1;32m   Compiling\u{1b}[0m rune-kit v0.4.0\n\u{1b}[1;32m   Compiling\u{1b}[0m r3 v0.1.0\n";
    for event in [
        ClientEvent::CommandOutputArrived {
            item_id: "out-test".to_owned(),
            frame: frame(failed, true, false, CommandLog::SavedAt("/tmp/test.log".to_owned())),
        },
        ClientEvent::CommandOutputArrived {
            item_id: "out-build".to_owned(),
            frame: frame(building, false, true, CommandLog::Whole),
        },
        ClientEvent::TurnItemLoaded {
            item_id: "out-edit".to_owned(),
            result: Ok(Some(Box::new(TurnItemDetail {
                diff: Some(
                    "@@ -4,3 +4,3 @@\n fn drain(&mut self) {\n-    self.queue.pop();\n+    self.queue.clear();\n }\n"
                        .to_owned(),
                ),
                ..TurnItemDetail::default()
            }))),
        },
        ClientEvent::TurnItemLoaded {
            item_id: "out-lost".to_owned(),
            result: Err("The server didn’t answer.".to_owned()),
        },
    ] {
        s.apply_event(event);
    }
}

fn preview_commits(s: &mut AppState, dark: bool) {
    preview_workspace(s, dark);
    s.open_right_panel_diff();
    s.toggle_diff_commits();
    let commit = |sha: &str, subject: &str, committed_at: &str| BranchCommit {
        sha: sha.repeat(6),
        subject: subject.to_owned(),
        committed_at: committed_at.to_owned(),
    };
    let commits = vec![
        commit("9f3c1ab", "Resume the shell subscription where it left off", "2026-12-18T14:40:00Z"),
        commit("41d07ce", "Start a server of our own when none is running", "2026-12-18T11:05:00Z"),
        commit("c7702be", "Draw the diff of a thread beside it, with its files, folds and a mode for two columns", "2026-12-17T16:20:00Z"),
    ];
    let cwd = s.active_workspace_cwd().unwrap_or_default();
    let result = Ok(BranchCommits { commits, truncated: true });
    s.apply_event(ClientEvent::BranchCommitsFinished { cwd, result });
}

/// Writes a comment on added lines of the thread's diff.
fn preview_diff_note(s: &mut AppState, file: usize, first: u32, last: u32, words: &str) {
    let line = |n| LineRef::new(Side::New, n);
    s.start_diff_note(LineRange { file, start: line(first), end: line(last) });
    *s.diff_note_body() = TextEdit::new(words);
}

pub const SCENES: &[SceneEntry] = &[
    ("disconnected", |s| {
        s.theme_override = Some(true);
        s.active_modal = ActiveModal::None;
    }),
    ("empty-workspace", |s| {
        preview_workspace(s, false);
        s.projects.clear();
        s.scratch_workspace_root = None;
        s.threads.clear();
        s.pull_requests.clear();
        s.issues.clear();
        s.selected_thread = None;
    }),
    ("draft-scratch", |s| {
        preview_workspace(s, false);
        s.start_new_draft_thread_for_project(None, true);
    }),
    ("dark", |s| preview_workspace(s, true)),
    ("master-home", |s| {
        preview_workspace(s, true);
        s.switch_tab(WorkspaceTab::Master);
    }),
    ("master-mention-picker", |s| {
        preview_workspace(s, true);
        s.hub_sidebar.set_open(false);
        s.switch_tab(WorkspaceTab::Master);
        s.master.input = crate::composer_md::new_edit("run @");
        s.master.mention_open = true;
    }),
    ("master-new-work", |s| {
        preview_workspace(s, true);
        s.switch_tab(WorkspaceTab::Master);
        s.enter_master_new_work_mode();
    }),
    ("master-new-work-light", |s| {
        preview_workspace(s, false);
        s.switch_tab(WorkspaceTab::Master);
        s.enter_master_new_work_mode();
    }),
    ("compact", |s| {
        preview_setup(s, true);
        s.persisted.compact_chat = true;
    }),
    ("light", |s| preview_workspace(s, false)),
    ("diff", |s| {
        dark_preview(s, WorkspaceTab::Diff);
        set_diff_mode(s, false);
    }),
    ("diff-split", |s| {
        dark_preview(s, WorkspaceTab::Diff);
        set_diff_mode(s, true);
    }),
    ("diff-commits", |s| preview_commits(s, true)),
    ("diff-commits-light", |s| preview_commits(s, false)),
    ("diff-comment", |s| {
        preview_workspace(s, true);
        s.open_right_panel_diff();
        set_diff_mode(s, false);
        preview_diff_note(s, 0, 223, 224, "Is it safe to ignore this error?");
        s.close_diff_note();
        preview_diff_note(s, 0, 227, 227, "Name what a missing sequence means");
    }),
    ("diff-comment-sent", |s| {
        preview_workspace(s, false);
        s.open_right_panel_diff();
        preview_diff_note(s, 0, 223, 224, "Is it safe to ignore this error?");
        s.close_diff_note();
        preview_diff_note(s, 1, 1, 10, "Move this to a module of its own.");
        s.close_diff_note();
        s.composer = composer_md::new_edit("Please go through these before we merge.");
        s.submit_composer();
    }),
    ("open-file", |s| {
        preview_workspace(s, true);
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_scope = PaletteScope::Files;
        s.palette_query = TextEdit::new("rs");
    }),
    ("open-file-light", |s| {
        preview_workspace(s, false);
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_scope = PaletteScope::Files;
    }),
    ("files", |s| dark_preview(s, WorkspaceTab::Files)),
    ("file-edit", |s| {
        preview_tab(s, true, WorkspaceTab::Files);
        s.start_editing_file();
    }),
    ("prs", |s| {
        dark_preview(s, WorkspaceTab::PullRequests);
        s.pr_filter_state = "all".to_owned();
    }),
    ("details-popover", |s| {
        preview_setup(s, true);
        s.thread_card_popover = true;
    }),
    ("tooltip-preview", |s| {
        preview_setup(s, true);
        s.show_tooltip("thread-card-toggle", "Toggle thread details", Some("⇧⌘B"), Placement::Bottom);
    }),
    ("card-prs-scroll", |s| {
        preview_setup(s, true);
        s.thread_workspace_card_open = true;
        s.composer = composer_md::new_edit(
            "## Check allocator PRs\n- Verify **zero-copy** path in `queue.rs` and *latency*\n```\nlet cap = batch.len().min(64);\n```",
        );
        s.composer.focused = true;
        let parent_tid = s.selected_thread.clone().unwrap_or_default();
        if let Some(thr) = s.threads.iter_mut().find(|t| t.id == parent_tid) {
            for n in 110..113u64 {
                thr.pull_requests.push(pr_link("acme/orders-core-rs", n, "2026-12-18T03:00:00Z", "open", format!("perf(core): optimize allocator batch #{n}")));
            }
            for n in 101..107u64 {
                thr.pull_requests.push(pr_link("acme/orders-core-rs", n, "2026-12-17T03:00:00Z", "merged", format!("refactor(queue): clean up hot path #{n}")));
            }
        }
        s.threads.push(side_chat_thread("sc-preview-1", "proj-t3code", &parent_tid, "Address PR 115 Feedback", "", "2026-12-18T03:15:00Z"));
    }),
    ("composer-markdown", |s| {
        preview_workspace(s, true);
        s.composer = composer_md::new_edit(
            "`code` at col 0 & **bold** *italic*\n## Heading with `pill` & [docs](https://t3.codes)\n- Verify ~~old path~~ new\n> Quoted note with `inline`\n```rust\nlet cap = batch.len().min(64);\n```\n~~a~~ this is nice",
        );
        s.composer.focused = true;
    }),
    ("composer-markdown-light", |s| {
        preview_workspace(s, false);
        s.composer = composer_md::new_edit(
            "`code` at col 0 & **bold** *italic*\n## Heading with `pill` & [docs](https://t3.codes)\n- Verify ~~old path~~ new\n> Quoted note with `inline`\n```rust\nlet cap = batch.len().min(64);\n```\n~~a~~ this is nice",
        );
        s.composer.focused = true;
    }),
    ("side-chat", |s| {
        preview_workspace(s, true);
        let side_id = "thr-side-demo".to_owned();
        let mut side = side_chat_thread(&side_id, "proj-t3code", "thr-rune-port", "Side chat", "idle", "2026-12-18T03:55:00Z");
        side.model_selection = Box::new(ModelSelection::new("codex", "gpt-5.4"));
        side.runtime_mode = "full-access".to_owned();
        side.interaction_mode = "default".to_owned();
        s.threads.push(side);
        s.timelines.insert(
            side_id.clone(),
            vec![
                user_msg("sc-u1", "sc-m1", "Address all requested changes and review comments on PR #104 (acme/orders-core-rs) (https://github.com/acme/orders-core-rs/pull/104), verify build and tests pass, and push the updates.", "now"),
                assistant_msg("sc-a1", "sc-m2", "The main thread ports T3 Code's desktop shell to Rune with Metal GPU rendering, `El::virtual_rows` virtualization, and Electron-parity side chat + PR views.", "now"),
            ],
        );
        s.open_right_panel_side_chat("thr-rune-port", side_id, "Side chat".to_owned(), false);
    }),
    ("sidebar-side-chats", |s| {
        preview_setup(s, true);
        s.sidebar.set_open(true);
        let mut working = side_chat_thread("sc-working-1", "proj-t3code", "thr-rune-port", "Verify PR #115 allocator fix", "running", "2026-12-18T04:01:00Z");
        working.activity_run_started_at = Some("2026-12-18T04:01:00Z".into());
        s.threads.push(working);
        s.threads.push(side_chat_thread("sc-done-1", "proj-t3code", "thr-ws-backpressure", "Compare WebSocket ack latency", "idle", "2026-12-18T04:00:00Z"));
        s.thread_completed_unseen.insert("sc-done-1".to_owned());
        s.threads.push(side_chat_thread("sc-idle-1", "proj-connect", "thr-connect-quic", "Notes on QUIC reconnect", "idle", "2026-12-17T20:00:00Z"));
        s.threads.push(ThreadShell {
            settled_at: Some("2026-12-17T10:00:00Z".into()),
            ..demo_thread("thr-settled-parent", "proj-connect", "Improve Worker Queue v2", "", "2026-12-17T10:00:00Z")
        });
        s.threads.push(side_chat_thread("sc-standalone-1", "proj-connect", "thr-settled-parent", "Review Pull Request #104", "idle", "2026-12-18T03:58:00Z"));
        s.working_shelf_open = true;
    }),
    ("automations", |s| preview_tab(s, true, WorkspaceTab::Automations)),
    ("daily-recap", |s| {
        preview_workspace(s, false);
        s.active_modal = ActiveModal::Recap(RecapKind::Daily);
        let mut report = RecapReport::new(
            RecapKind::Daily,
            "2026-12-19T08:30:00+08:00[Asia/Kuala_Lumpur]".parse().unwrap(),
        );
        load_activity(s, &report.first.to_string());
        report.measure_day(s);
        s.recaps.report = Some(report);
    }),
    ("weekly-recap", |s| {
        preview_workspace(s, true);
        s.active_modal = ActiveModal::Recap(RecapKind::Weekly);
        let mut report = RecapReport::new(
            RecapKind::Weekly,
            "2026-12-21T08:30:00Z[UTC]".parse().unwrap(),
        );
        let mut usage = (*s.usage_summary).clone();
        usage.since_day = report.first.to_string();
        usage.until_day = report.last.to_string();
        for b in &mut usage.buckets {
            let day = parse_day_to_days(&b.day).unwrap();
            b.day = format_day_from_days(day + 2);
        }
        report.usage = RecapUsage::Ready(Box::new(usage));
        load_activity(s, &report.first.to_string());
        report.measure_week(s);
        s.recaps.report = Some(report);
    }),
    ("usage", setup_usage_scene),
    ("usage-unpriced", |s| {
        preview_tab(s, false, WorkspaceTab::Usage);
        for bucket in std::sync::Arc::make_mut(&mut s.usage_summary)
            .buckets
            .iter_mut()
            .filter(|b| b.provider == "codex")
        {
            (bucket.cost_usd, bucket.unpriced_records) = (0.0, bucket.records);
        }
    }),
    ("usage-activity", |s| {
        setup_usage_scene(s);
        s.usage_bounds.since_day = s.usage_summary.since_day.clone();
        s.usage_bounds.until_day = s.usage_summary.until_day.clone();
        s.usage_bounds.time_zone = s.usage_summary.time_zone.clone();
        load_activity(s, &s.usage_bounds.since_day.clone());
        s.set_usage_metric(UsageMetric::Activity);
    }),
    ("usage-light", |s| preview_tab(s, false, WorkspaceTab::Usage)),
    ("usage-limits", |s| {
        use crate::protocol::{
            ServerProvider, ServerProviderUsageLimits, ServerProviderUsageWindow, epoch_secs_now,
            iso8601_utc_from_epoch_secs,
        };
        use crate::storage::UsageLimitSample;

        setup_usage_scene(s);
        let now = epoch_secs_now();
        let reset_weekly = now + 97_200;
        let reset_session = now + 15_540;
        let dur_weekly = 10_080i64 * 60;
        let start_weekly = reset_weekly - dur_weekly;
        let elapsed_weekly = (now - start_weekly).max(60);
        s.providers.push(ServerProvider {
            instance_id: "antigravity-default".to_owned(),
            driver: "antigravity".to_owned(),
            display_name: Some("Antigravity".to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            usage_limits: Some(ServerProviderUsageLimits {
                checked_at: iso8601_utc_from_epoch_secs(now),
                windows: vec![
                    ServerProviderUsageWindow {
                        id: "gemini-5h".to_owned(),
                        kind: "session".to_owned(),
                        label: "Session".to_owned(),
                        used_percent: 4.0,
                        resets_at: Some(iso8601_utc_from_epoch_secs(reset_session)),
                        overage_allowed: None,
                        window_duration_mins: Some(300),
                    },
                    ServerProviderUsageWindow {
                        id: "gemini-weekly".to_owned(),
                        kind: "weekly".to_owned(),
                        label: "Weekly".to_owned(),
                        used_percent: 74.0,
                        resets_at: Some(iso8601_utc_from_epoch_secs(reset_weekly)),
                        overage_allowed: None,
                        window_duration_mins: Some(10_080),
                    },
                    ServerProviderUsageWindow {
                        id: "3p-5h".to_owned(),
                        kind: "session".to_owned(),
                        label: "Claude and GPT session".to_owned(),
                        used_percent: 0.0,
                        resets_at: None,
                        overage_allowed: None,
                        window_duration_mins: Some(300),
                    },
                    ServerProviderUsageWindow {
                        id: "3p-weekly".to_owned(),
                        kind: "weekly".to_owned(),
                        label: "Claude and GPT weekly".to_owned(),
                        used_percent: 0.0,
                        resets_at: None,
                        overage_allowed: None,
                        window_duration_mins: Some(10_080),
                    },
                ],
                zero_spend_cap: None,
                unavailable: None,
            }),
            ..Default::default()
        });
        let pts = [
            (0.00, 100.0f32),
            (0.14, 91.0),
            (0.28, 82.0),
            (0.42, 72.0),
            (0.56, 61.0),
            (0.70, 50.0),
            (0.84, 38.0),
            (1.00, 26.0),
        ];
        s.persisted.usage_limit_history.insert(
            "antigravity-default/gemini-weekly".to_owned(),
            pts.iter()
                .map(|&(frac, rem)| UsageLimitSample {
                    at_secs: (start_weekly + (frac * elapsed_weekly as f64).round() as i64).min(now),
                    remaining_pct: rem,
                    resets_at_secs: Some(reset_weekly),
                })
                .collect(),
        );
        s.set_usage_metric(UsageMetric::Limits);
    }),
    ("usage-bars", setup_usage_scene),
    ("terminal", |s| {
        preview_setup(s, true);
        s.terminal_vt.sync_theme(true);
        s.open_right_panel_terminal();
        s.terminal_focused = true;
    }),
    ("chat-electron-parity", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        s.environment.label = "Demo Mac Studio".to_owned();
        s.thread_workspace_card_open = true;
        s.sidebar_hovered_thread = s.lab_active_threads().first().map(|t| t.id.clone());
        let grp = ThreadGroup {
            id: "grp-quotes".to_owned(),
            name: "Unify price quote adapters".to_owned(),
        };
        s.threads.push(ThreadShell {
            group: Some(Box::new(grp.clone())),
            branch: Some("feat/catalog-stream".into()),
            ..demo_thread("thr-grp-1", "proj-t3code", "Stream-based catalog discovery", "", "2026-12-18T14:55:00Z")
        });
        s.threads.push(ThreadShell {
            group: Some(Box::new(grp)),
            branch: Some("feat/search-cache".into()),
            pull_requests: vec![
                pr_link("acme/orders-core-rs", 3814, "2026-12-18T14:50:00Z", "open", "Optimize cache & indexer"),
                pr_link("acme/orders-core-rs", 3815, "2026-12-18T14:51:00Z", "open", "Follow-up metrics guard"),
            ],
            ..demo_thread("thr-grp-2", "proj-t3code", "Optimize cache & indexer", "", "2026-12-18T14:52:00Z")
        });
        if let Some(tid) = s.selected_thread.clone() {
            s.thread_history.insert(
                tid,
                ThreadHistoryState {
                    cursor: Some("cur-older-1".to_owned()),
                    has_more: true,
                    loading: false,
                    error: None,
                    loaded_earlier_pages: 0,
                },
            );
        }
    }),
    ("sidebar-servers", |s| {
        preview_servers(s, true);
        s.working_shelf_open = true;
        s.settled_shelf_open = true;
        s.sidebar = PaneState::new(320.0);
    }),
    ("sidebar-servers-light", |s| {
        preview_servers(s, false);
        s.sidebar_hovered_thread = Some("far-done".to_owned());
    }),
    ("sidebar-servers-search", |s| {
        preview_servers(s, true);
        s.search = TextEdit::new("the");
        s.search.focused = true;
    }),
    ("sidebar-servers-classic", |s| {
        preview_servers(s, true);
        s.boring_sidebar_enabled = true;
    }),
    ("sidebar-shelves", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        let thread = |id: String, title: String| ThreadShell {
            created_at: "2026-12-18T09:00:00Z".to_owned(),
            ..demo_thread(id, "proj-t3code", title, "", "2026-12-18T09:00:00Z")
        };
        for i in 1..=6 {
            let mut working = thread(format!("shelf-w{i}"), format!("Working thread {i}"));
            working.status = "running".to_owned();
            working.latest_run_started_at = Some("2026-12-18T09:00:00Z".into());
            let mut snoozed = thread(format!("shelf-z{i}"), format!("Snoozed thread {i}"));
            snoozed.snoozed_until = Some("2099-01-04T09:00:00Z".into());
            let mut settled = thread(format!("shelf-s{i}"), format!("Settled thread {i}"));
            settled.settled_at = Some("2026-12-17T09:00:00Z".into());
            s.threads.extend([working, snoozed, settled]);
            let mut archived = thread(format!("shelf-a{i}"), format!("Archived thread {i}"));
            archived.archived_at = Some("2026-12-16T09:00:00Z".into());
            s.archived_threads.push(archived);
        }
        s.working_shelf_open = true;
        s.snoozed_shelf_open = true;
        s.settled_shelf_open = true;
        s.archived_shelf_open = true;
    }),
    ("draft-hero", |s| {
        preview_workspace(s, true);
        s.environment.label = "Demo Mac Studio".to_owned();
        s.start_new_draft_thread();
    }),
    ("draft-worktree", |s| {
        preview_workspace(s, false);
        s.new_thread_worktree = true;
        s.start_new_draft_thread();
    }),
    ("draft-model-picker", |s| {
        preview_workspace(s, true);
        s.start_new_draft_thread();
        s.toggle_model_picker();
    }),
    ("draft-narrow", |s| {
        preview_workspace(s, false);
        s.sidebar = PaneState::new(420.0);
        s.projects[0].title = "Customer support tools and internal operations dashboard".to_owned();
        s.new_thread_worktree = true;
        s.start_new_draft_thread();
        s.set_draft_thread_base_ref("origin/release/very-long-branch-name".to_owned());
    }),
    ("composer-dense", |s| {
        preview_workspace(s, true);
        s.sidebar = PaneState::new(420.0);
        s.composer = composer_md::new_edit("Follow up on the release notes");
        s.stash_current_composer_draft();
        s.composer = composer_md::new_edit("Review these changes too");
        if let Some(thread) = s.active_thread_mut() {
            thread.runtime_mode = "approval-required".to_owned();
            thread.interaction_mode = "plan".to_owned();
            thread.model_selection.model = "custom-model-with-a-long-display-name".to_owned();
        }
    }),
    ("read-only", |s| {
        preview_workspace(s, true);
        s.auth_session.permissions = Some(vec!["orchestration:read".to_owned()]);
    }),
    ("thread-context-menu", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        s.environment.label = "Demo Mac Studio".to_owned();
        if let Some(tid) = s
            .lab_active_threads()
            .into_iter()
            .find(|t| !t.is_busy())
            .or_else(|| s.lab_active_threads().into_iter().next())
            .map(|t| t.id.clone())
        {
            s.sidebar_thread_menu = Some(tid);
        }
    }),
    ("image-lightbox", |s| {
        preview_setup(s, true);
        if let Some(bytes) = test_png(640, 360, |x, y| {
            [(((x * 220) / 640) as u8).saturating_add(24), (((y * 200) / 360) as u8).saturating_add(32), 175, 255]
        }) {
            let preview = s.image_cache.load_scaled(bytes.clone(), 240.0, 2.0);
            s.attachment_previews.insert("demo-shot".to_owned(), preview);
            s.cache_attachment_raw_bytes("demo-shot".to_owned(), bytes);
            s.open_image_lightbox("demo-shot", "preview-screenshot.png");
        }
    }),
    ("pr-hover", |s| {
        preview_setup(s, true);
        s.sidebar.set_open(true);
        s.environment.label = "Demo Mac Studio".to_owned();
        if let Some(thr) = s.threads.first_mut() {
            thr.worktree_path = Some("/Users/demo/.t3/worktrees/t3code/t3-00000001-0000000000000001".into());
            thr.pull_requests.push(pr_link_snap(
                "t3tools/t3code",
                3796,
                "2026-12-18T03:20:00Z",
                ThreadPullRequestSnapshot {
                    state: Some("merged".to_owned()),
                    title: Some("Fix WKWebView artifact height ratchet".to_owned()),
                    additions: Some(25),
                    deletions: Some(12),
                    ..Default::default()
                },
            ));
            thr.pull_requests.push(pr_link_snap(
                "t3tools/t3code",
                3797,
                "2026-12-18T03:25:00Z",
                ThreadPullRequestSnapshot {
                    state: Some("open".to_owned()),
                    is_draft: Some(true),
                    title: Some("WIP: Bounded thread history pagination".to_owned()),
                    additions: Some(180),
                    deletions: Some(8),
                    ..Default::default()
                },
            ));
            let tid = thr.id.clone();
            s.sidebar_hovered_thread = Some(tid.clone());
            s.on_pr_badge_hover(&tid, true);
        }
        if let Some(second) = s.threads.get(1) {
            let sid = second.id.clone();
            s.thread_completed_unseen.insert(sid);
        }
    }),
    ("composer-commands", |s| {
        preview_workspace(s, true);
        s.composer = TextEdit::new("/");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.composer.focused = true;
    }),
    ("sidebar-search", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        s.search = TextEdit::new("spike");
        s.search.focused = true;
        s.pending_focus_key = Some("thread-search".to_owned());
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "spike".to_owned(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: vec![
                ThreadSearchMatch {
                    thread_id: "thr-rune-port".to_owned(),
                    project_id: "proj-t3code".to_owned(),
                    source: "user".to_owned(),
                    snippet: "the node will spike in memory. any reason why?".to_owned(),
                    quality: Some(1.0),
                    ..Default::default()
                },
                ThreadSearchMatch {
                    thread_id: "thr-ws-backpressure".to_owned(),
                    project_id: "proj-t3code".to_owned(),
                    source: "assistant".to_owned(),
                    snippet: "though PendingQueue spike retention drops cleanly after flush".to_owned(),
                    quality: Some(0.9),
                    ..Default::default()
                },
            ],
            threads: vec![],
        });
    }),
    ("right-panel", |s| {
        preview_setup(s, true);
        s.open_right_panel_diff();
        s.open_right_panel_files();
        s.open_right_panel_primary_pr();
    }),
    ("right-panel-empty", |s| {
        preview_setup(s, true);
        s.toggle_right_panel();
    }),
    ("parity-slash-sticky", |s| {
        preview_setup(s, true);
        s.environment.label = "Demo Mac Studio".to_owned();
        for i in 0..16 {
            s.threads.push(demo_thread(
                format!("thr-fill-{i:02}"),
                "proj-t3code",
                format!("Active investigation thread #{i}"),
                "idle",
                format!("2026-12-18T02:{:02}:00Z", 59 - i),
            ));
        }
        s.threads.push(demo_thread("thr-work-1", "proj-t3code", "Build release binary", "running", "2026-12-18T14:55:00Z"));
        s.composer = TextEdit::new("/");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.composer.focused = true;
    }),
    ("chat-pr-view", |s| {
        preview_setup(s, true);
        s.thread_workspace_card_open = false;
        if let Some(thr) = s.threads.first_mut() {
            thr.pull_requests.push(pr_link_snap(
                "t3tools/t3code",
                3796,
                "2026-12-18T03:20:00Z",
                ThreadPullRequestSnapshot {
                    state: Some("open".to_owned()),
                    title: Some("Native WKWebView HTML artifacts & PR drawer".to_owned()),
                    head_branch: Some("feat/rune-pr-drawer".to_owned()),
                    base_branch: Some("main".to_owned()),
                    additions: Some(512),
                    deletions: Some(48),
                    ..Default::default()
                },
            ));
            let tid = thr.id.clone();
            let first_pr = thr.active_pull_requests().into_iter().next().unwrap();
            s.open_thread_pr(Some(tid), first_pr);
            s.apply_event(ClientEvent::PullRequestDetailLoaded {
                key: "t3tools/t3code#3795".to_owned(),
                detail: Box::new(PullRequestDetail {
                    provider: "github".to_owned(),
                    project_id: "proj-t3code".to_owned(),
                    project_title: "t3code".to_owned(),
                    repository: "t3tools/t3code".to_owned(),
                    number: 3795,
                    title: "Native Rune desktop client with Metal GPU rendering".to_owned(),
                    body: "## Summary\n- Replaces Electron web shell with native Rune GPU compositor.\n- Adds bounded history pagination, server-side context search, and multi-PR detail views.".to_owned(),
                    url: "https://github.com/t3tools/t3code/pull/3795".to_owned(),
                    author: Some(PullRequestActor {
                        login: "octocat".to_owned(),
                        name: Some("Octo Cat".to_owned()),
                    }),
                    state: "open".to_owned(),
                    mergeability: "mergeable".to_owned(),
                    additions: 4120,
                    deletions: 12,
                    changed_files: 18,
                    head_branch: "feat/desktop-rune".to_owned(),
                    base_branch: "main".to_owned(),
                    review_decision: Some("approved".to_owned()),
                    labels: vec![PullRequestLabel { name: "desktop".to_owned() }],
                    checks: vec![
                        PullRequestCheck {
                            name: "cargo test (macOS arm64)".to_owned(),
                            status: "success".to_owned(),
                            description: Some("45 tests passed".to_owned()),
                            url: None,
                            required: Some(true),
                        },
                        PullRequestCheck {
                            name: "vp run check:changed".to_owned(),
                            status: "success".to_owned(),
                            description: Some("Lint & types green".to_owned()),
                            url: None,
                            required: Some(true),
                        },
                    ],
                    ..Default::default()
                }),
            });
            s.apply_event(ClientEvent::PullRequestActivityLoaded {
                key: "t3tools/t3code#3795".to_owned(),
                activity: PullRequestActivity {
                    comments: vec![PullRequestComment {
                        id: "c1".to_owned(),
                        kind: "review".to_owned(),
                        author: Some(PullRequestActor { login: "alice".to_owned(), name: None }),
                        body: "60fps scrolling and zero Electron overhead — looks awesome!".to_owned(),
                        created_at: "2026-12-18T03:30:00Z".to_owned(),
                        review_state: Some("APPROVED".to_owned()),
                        ..Default::default()
                    }],
                    comment_count: 1,
                    commits: vec![PullRequestCommit {
                        sha: "a1b2c3d4e5f6".to_owned(),
                        message_headline: "feat(desktop-rune): bounded history & PR view".to_owned(),
                        author_name: Some("Octo Cat".to_owned()),
                        committed_at: Some("2026-12-18T03:25:00Z".to_owned()),
                    }],
                    ..Default::default()
                },
            });
        }
    }),
    ("terminal-drawer", |s| {
        preview_setup(s, true);
        s.terminal_open = true;
    }),
    ("terminal-tabs", |s| preview_terminals(s, true)),
    ("terminal-tabs-light", |s| preview_terminals(s, false)),
    ("terminal-tabs-panel", |s| {
        preview_terminals(s, true);
        s.open_right_panel_terminal();
    }),
    ("browser", |s| preview_browser(s, true, "you")),
    ("browser-light", |s| preview_browser(s, false, "you")),
    ("browser-agent", |s| {
        preview_browser(s, true, "agent");
        page_tells(s, json!({ "type": "pointer", "x": 150, "y": 250, "phase": "click" }));
    }),
    ("browser-new-tab", |s| {
        preview_browser(s, true, "you");
        s.new_browser_tab();
        s.watch_sites();
        let site = |port: u16, process: &str, thread_id: Option<String>| LocalSite {
            url: format!("http://localhost:{port}"),
            port,
            process: Some(process.to_owned()),
            thread_id,
        };
        let here = s.selected_thread.clone();
        s.apply_event(ClientEvent::LocalSites(vec![
            site(3000, "node", None),
            site(5173, "vite", here),
            site(8080, "python3", None),
        ]));
    }),
    ("browser-dialog", |s| {
        preview_browser(s, true, "you");
        page_control(s, "you", json!({
            "type": "auth", "message": "http://localhost:5173 asks you to sign in. It says: Staging", "authChallengeId": "c1",
        }));
    }),
    ("browser-select", |s| {
        preview_browser(s, false, "you");
        page_tells(s, json!({
            "type": "selectMenu", "id": "m1", "x": 24, "y": 120, "width": 180, "height": 24,
            "selectedIndex": 1,
            "options": [{ "label": "Newest first" }, { "label": "Price, low to high" },
                { "label": "Price, high to low" }, { "label": "Sold out", "disabled": true }],
        }));
        page_tells(s, json!({ "type": "download", "id": "d1", "fileName": "price-list.pdf" }));
    }),
    ("browser-failed", |s| {
        preview_browser(s, true, "you");
        page_says(s, PageEvent::NeedsSetup(HostSetup {
            libraries: true,
            command: "sudo npx playwright install-deps chromium".to_owned(),
        }));
    }),
    ("terminal-end", |s| {
        preview_terminals(s, true);
        s.ask_close_terminal("term-2");
    }),
    ("inspector", |s| {
        preview_workspace(s, true);
        s.open_right_panel_details();
    }),
    ("waiting", |s| {
        preview_workspace(s, true);
        s.select_thread("thr-ws-backpressure".to_owned());
    }),
    ("approval-review", |s| {
        preview_setup(s, true);
        s.select_thread("thr-ws-backpressure".into());
        s.connection = ConnectionState::Connected {
            base_url: "https://example.invalid".into(),
            ws_live: true,
        };
        s.review_approval(RuntimeKey {
            thread_id: "thr-ws-backpressure".into(),
            request_id: "req-42".into(),
        });
    }),
    ("draft-long-project", |s| {
        preview_setup(s, true);
        s.connection = ConnectionState::Connected {
            base_url: "https://example.invalid".into(),
            ws_live: true,
        };
        s.start_new_draft_thread();
        for project in &mut s.projects {
            project.title = "customer-notifications-service".into();
        }
    }),
    ("lab-live", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        let grp = ThreadGroup {
            id: "grp-quotes".to_owned(),
            name: "Unify price quote adapters".to_owned(),
        };
        s.threads.push(ThreadShell {
            group: Some(Box::new(grp.clone())),
            branch: Some("feat/quote-adapter".into()),
            ..demo_thread("thr-grp-1", "proj-t3code", "Wire first quote adapter", "", "2026-12-18T14:55:00Z")
        });
        s.threads.push(ThreadShell {
            group: Some(Box::new(grp)),
            branch: Some("feat/quote-tests".into()),
            ..demo_thread("thr-grp-2", "proj-t3code", "Add quote routing tests", "", "2026-12-18T14:50:00Z")
        });
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let started_iso = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            2026,
            12,
            18,
            (now_secs.saturating_sub(369) / 3600) % 24,
            (now_secs.saturating_sub(369) / 60) % 60,
            now_secs.saturating_sub(369) % 60,
        );
        if let Some(items) = s.timelines.get_mut("thr-rune-port") {
            items.push(TimelineItem::CommandExecution(Box::new(
                crate::protocol::CommandExecutionItem {
                    id: "live-cmd".to_owned(),
                    title: Some("Running git grep".to_owned()),
                    command: "git grep -n \"boringSidebarEnabled\" apps/web/src/".to_owned(),
                    description: None,
                    running: false,
                    output_from: None,
                    exit_code: Some(0),
                    output: None,
                    started_at: Some(started_iso.clone()),
                    updated_at: Some(started_iso.clone()),
                },
            )));
            items.push(TimelineItem::Reasoning {
                id: "live-r1".to_owned(),
                text: "Identified the UI toggle target in SidebarThreadHeader and verified clean collapsible WorkLog grouping.".to_owned(),
                streaming: false,
                started_at: Some(started_iso.clone()),
                updated_at: Some(started_iso.clone()),
            });
            items.push(TimelineItem::Reasoning {
                id: "live-r2".to_owned(),
                text: String::new(),
                streaming: true,
                started_at: Some(started_iso),
                updated_at: None,
            });
        }
    }),
    ("ux-parity", |s| {
        preview_workspace(s, true);
        s.sidebar.set_open(true);
        s.threads.push(demo_thread("thr-bg-build", "proj-t3code", "Run nightly integration suite", "running", "2026-12-18T16:50:00Z"));
        s.threads.push(demo_thread("thr-bg-bench", "proj-connect", "Profile relay frame latency", "running", "2026-12-18T16:48:00Z"));
        s.working_shelf_open = true;
        // Add several turns so the left-edge Thread Jump Minimap renders like a real long thread.
        let mut turns = Vec::new();
        for i in 1..=14 {
            let mut msg = user_msg(
                format!("u-{i}"),
                format!("mu-{i}"),
                format!("Turn {i}: verify Lab Sidebar, WorkLog folding, and code block actions"),
                "now",
            );
            if i == 14
                && let TimelineItem::UserMessage { attachments, .. } = &mut msg
            {
                attachments.push(ChatAttachmentSummary {
                    kind: "image".to_owned(),
                    id: "att-shot".to_owned(),
                    name: "screenshot-01.png".to_owned(),
                    mime_type: "image/png".to_owned(),
                    size_bytes: 184_320,
                });
            }
            turns.push(msg);
            turns.push(assistant_msg(
                format!("a-{i}"),
                format!("ma-{i}"),
                if i == 14 {
                    concat!(
                        "Verified with all tests passing and a clean `--release` build (`45M`):\n\n",
                        "```bash\n",
                        "scp user@build-host:~/t3code/apps/desktop-rune/target/release/t3-desktop-rune ./t3-desktop-rune && chmod +x ./t3-desktop-rune && ./t3-desktop-rune\n",
                        "```"
                    )
                    .to_owned()
                } else {
                    format!("Completed turn {i} cleanly.")
                },
                "now",
            ));
        }
        s.minimap_visible_turns.insert("u-13".to_owned());
        s.minimap_visible_turns.insert("u-14".to_owned());
        s.timelines.insert("thr-rune-port".to_owned(), turns);
        let sample_rgba = test_rgba(64, 64, |x, y| {
            [(36 + (x * 160 / 64)) as u8, (48 + (y * 140 / 64)) as u8, (110 + ((x + y) * 110 / 128)) as u8, 255]
        });
        let sample_thumb = s.image_cache.rgba(64, 64, sample_rgba);
        let _ = sample_thumb.wait();
        s.attachment_previews.insert("att-shot".to_owned(), sample_thumb.clone());
        s.composer_attachments.push(ComposerAttachment {
            local_id: "att-preview-1".to_owned(),
            kind: "image".to_owned(),
            name: "screenshot-02.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size_bytes: 248_900,
            status: ComposerAttachmentStatus::Ready("srv-att-1".to_owned()),
            preview: Some(sample_thumb),
            raw_bytes: None,
        });
    }),
    ("palette", |s| {
        preview_workspace(s, true);
        s.open_modal(ActiveModal::CommandPalette);
    }),
    ("palette-search", |s| {
        preview_workspace(s, false);
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_query = TextEdit::new("#3795");
        s.palette_query.focused = true;
    }),
    ("model-picker", |s| {
        preview_workspace(s, true);
        s.toggle_model_favorite("claude-code", "claude-sonnet-4-6");
        s.toggle_model_favorite("codex", "gpt-5.4");
        s.toggle_model_picker();
    }),
    ("model-picker-signed-out", |s| {
        preview_workspace(s, true);
        break_providers(s);
        s.toggle_model_picker();
    }),
    ("new-thread", |s| {
        preview_workspace(s, true);
        s.open_modal(ActiveModal::NewThread);
    }),
    ("connect", |s| {
        s.discovered_local_servers = vec![DiscoveredLocalServer {
            base_dir: PathBuf::from("~/.t3"),
            origin: "http://127.0.0.1:3773".to_owned(),
            pid: 11528,
            environment_id: "env-local-host".to_owned(),
            label: "Mac Studio (Electron Host)".to_owned(),
            server_version: Some("0.1.16".to_owned()),
        }];
        connect_modal(s, ConnectModalTab::Direct);
    }),
    ("connect-cloud", |s| connect_modal(s, ConnectModalTab::T3Connect)),
    ("connect-cloud-signed-in", |s| {
        demo_cloud_account(
            s,
            Some(relay_env("env-vps-gpu", "Linux Build Box", "build-box.connect.t3.codes", "2026-12-10T00:00:00Z", "offline")),
        );
        s.open_modal(ActiveModal::Connect);
    }),
    ("connect-approval", |s| {
        demo_cloud_account(s, None);
        let code = s.dpop_verification_code().unwrap_or_else(|| "K7M4-Q9PX".to_owned());
        s.pending_connect_approval = Some(ConnectApprovalPrompt {
            environment_id: "env-mac-studio".to_owned(),
            label: "Mac Studio M5 Max".to_owned(),
            verification_code: code,
        });
        s.open_modal(ActiveModal::Connect);
    }),
    ("settings", |s| preview_settings(s, true, SettingsTab::Providers)),
    ("settings-providers-broken", |s| {
        preview_settings(s, true, SettingsTab::Providers);
        break_providers(s);
    }),
    ("access", |s| {
        if !s.connection.is_live() && !matches!(s.connection, ConnectionState::Connecting(_)) {
            preview_workspace(s, true);
        }
        s.theme_override = Some(true);
        s.settings_tab = SettingsTab::Access;
        s.open_modal(ActiveModal::Settings);
    }),
    ("settings-general", |s| preview_settings(s, true, SettingsTab::General)),
    ("settings-notifications-blocked", |s| {
        preview_settings(s, true, SettingsTab::General);
        s.alerts.permission = Some(rune_notify::Permission::Denied);
    }),
    ("settings-notifications-unbundled-light", |s| {
        preview_settings(s, false, SettingsTab::General);
        s.alerts.permission = Some(rune_notify::Permission::Unavailable);
    }),
    ("settings-themes", |s| preview_themes(s, true, None)),
    ("settings-themes-light", |s| preview_themes(s, false, None)),
    ("settings-themes-one-side", |s| preview_themes(s, true, Some("Warm paper"))),
    ("settings-themes-follow-mac", |s| {
        preview_themes(s, true, None);
        s.set_theme_override(None);
    }),
    ("settings-themes-off", |s| {
        preview_themes(s, true, None);
        s.set_customizations_off(true);
    }),
    ("settings-themes-deleted", |s| {
        preview_themes(s, false, None);
        s.delete_theme("Moss");
    }),
    ("settings-keybindings", |s| preview_settings(s, true, SettingsTab::Keybindings)),
    ("settings-projects", |s| preview_settings(s, true, SettingsTab::Projects)),
    ("settings-connections", |s| preview_settings(s, true, SettingsTab::Connections)),
    ("settings-about", |s| preview_settings(s, true, SettingsTab::About)),
    ("settings-light", |s| preview_settings(s, false, SettingsTab::General)),
    ("customized", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("Give me a warm paper theme", custom::demo::PAPER);
        s.preview_ui_reply("And a status bar", custom::demo::STATUS_BAR);
    }),
    // The user's own files (or those under XDG_CONFIG_HOME) over the sample workspace.
    ("customized-files", |s| {
        preview_workspace(s, true);
        s.custom = custom::Custom::new(custom::store::Store::default_place());
    }),
    ("customized-page", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("Midnight blue, please", &custom::demo::OFFER.replace("\"propose\": true, ", ""));
        s.undo_ui_change();
        s.preview_ui_reply("A standup page", custom::demo::STANDUP);
        s.preview_ui_reply("And a status bar", custom::demo::STATUS_BAR);
        s.open_panel_page("standup");
    }),
    ("customized-cards", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("Show me two dark themes", custom::demo::OFFER);
        s.preview_ui_reply("Focus mode", custom::demo::MISTAKE);
    }),
    ("customize-pick", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("And a status bar", custom::demo::STATUS_BAR);
        s.start_picking();
        s.custom.picked = Some(("nav-rail".to_owned(), [0.0, 0.0, 52.0, 830.0]));
    }),
    // Press something in the panel to see r3 ask about it.
    ("panel-access", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("A column for what I can ship", custom::demo::SHIPPING);
        let open = |p: &&PullRequestEntry| p.state == "open" && !p.is_draft;
        let Some(entry) = s.pull_requests.iter().find(open).cloned() else { return };
        s.open_pull_request_entry(&entry);
        let check = |name: &str, status: &str| PullRequestCheck {
            name: name.to_owned(),
            status: status.to_owned(),
            ..Default::default()
        };
        s.apply_event(ClientEvent::PullRequestDetailLoaded {
            key: entry.key(),
            detail: Box::new(PullRequestDetail {
                repository: entry.repository.clone(),
                number: entry.number,
                title: entry.title.clone(),
                url: entry.url.clone(),
                state: "open".to_owned(),
                mergeability: "mergeable".to_owned(),
                head_branch: entry.head_branch.clone(),
                base_branch: entry.base_branch.clone(),
                checks: vec![check("test", "success"), check("clippy", "success")],
                ..Default::default()
            }),
        });
        s.close_right_panel();
        s.active_tab = WorkspaceTab::Chat;
    }),
    ("settings-panel-access", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("A column for what I can ship", custom::demo::SHIPPING);
        let code = custom::permission::fingerprint(&s.custom.doc.sources["shipping"]);
        let kept = &mut s.persisted.panel_permissions;
        kept.keep("shipping", &code, "merge-pull-requests");
        kept.keep("shipping", &code, "https://api.github.com");
        s.open_customize_settings();
    }),
    ("settings-customize-empty", |s| preview_settings(s, true, SettingsTab::Customize)),
    ("settings-customize-light", |s| preview_settings(s, false, SettingsTab::Customize)),
    ("settings-customize", |s| {
        preview_workspace(s, true);
        s.preview_ui_reply("Give me a warm paper theme", custom::demo::PAPER);
        s.preview_ui_reply("And a status bar", custom::demo::STATUS_BAR);
        s.preview_ui_reply("A standup page", custom::demo::STANDUP);
        s.open_customize_settings();
    }),
    ("connect-ssh", |s| connect_modal(s, ConnectModalTab::Ssh)),
    ("add-project", |s| {
        preview_workspace(s, true);
        s.open_modal(ActiveModal::AddProject);
    }),
    ("confirm-delete", |s| {
        preview_workspace(s, true);
        s.pending_delete = s.selected_thread.clone().map(DeleteTarget::Thread);
    }),
    ("confirm-commit", |s| preview_commit(s, true, "main", GitAction::CommitPush)),
    ("confirm-commit-light", |s| preview_commit(s, false, "main", GitAction::CommitPushPr)),
    ("confirm-commit-files", |s| {
        preview_commit(s, true, "feat/desktop-rune", GitAction::Commit);
        s.commit_dialog_message().text = "Leave the diff view out of this one".into();
        s.toggle_commit_file("apps/desktop-rune/src/ui/diff_view.rs");
    }),
    ("confirm-commit-moved", |s| {
        preview_commit(s, true, "feat/desktop-rune", GitAction::CommitPush);
        if let Some(status) = s.vcs_status.as_mut() {
            status.ref_name = Some("main".to_owned());
        }
    }),
    ("pr-line-comment", |s| {
        preview_review(s, true);
        preview_line_comment(s, 1, 5, 6, "`unwrap_or_default` hides a broken `defaults.json`.");
        preview_line_comment(s, 0, 20, 20, "An unbounded queue can grow without limit");
    }),
    ("pr-line-comment-light", |s| {
        preview_review(s, false);
        preview_line_comment(s, 0, 20, 20, "An unbounded queue can grow without limit while the disk is slow.");
        s.close_line_comment();
    }),
    ("confirm-pr-review", |s| preview_written_review(s, true)),
    ("confirm-pr-review-light", |s| preview_written_review(s, false)),
    ("confirm-pr-review-changed", |s| {
        preview_written_review(s, true);
        let Some(key) = s.review_key().map(str::to_owned) else { return };
        let patch = REVIEW_PATCH.replace("Queue::unbounded()", "Queue::bounded(256)");
        let diff = PullRequestDiffResult { patch, ..Default::default() };
        s.apply_event(ClientEvent::PullRequestDiffLoaded { key, diff });
    }),
    ("confirm-pr-close", |s| {
        preview_review(s, true);
        s.ask_close_pr();
    }),
    ("pr-drawer", |s| {
        preview_review(s, true);
        let entry = s.pull_requests.iter().find(|p| p.number == 419).cloned();
        s.switch_tab(WorkspaceTab::Chat);
        if let Some(entry) = entry {
            s.open_pull_request_entry(&entry);
        }
    }),
    ("pr-closed", |s| {
        preview_review(s, true);
        if let Some(detail) = s.active_pr_view.as_mut().and_then(|view| view.detail.as_mut()) {
            detail.state = "closed".to_owned();
        }
        for entry in s.pull_requests.iter_mut().filter(|p| p.number == 419) {
            entry.state = "closed".to_owned();
        }
    }),
    ("confirm-rollback", |s| {
        preview_workspace(s, true);
        s.pending_rollback = s.selected_thread.clone().map(|thread_id| PendingRollback {
            target: RollbackTarget {
                thread_id,
                scope_id: "default".to_owned(),
                checkpoint_id: "chk-1".to_owned(),
                turn_count: 1,
            },
            in_popout: false,
        });
    }),
    ("connect-mismatch", |s| {
        connect_modal(s, ConnectModalTab::Ssh);
        s.pending_identity_mismatch = Some(IdentityMismatchPrompt {
            base_url: "https://studio.example".to_owned(),
            expected_id: "env-studio".to_owned(),
            actual_id: "env-studio-2".to_owned(),
            actual_label: "Mac Studio".to_owned(),
            request: Some(ConnectRequest::Direct(ConnectConfig {
                base_url: "https://studio.example".to_owned(),
                credential: String::new(),
                auth_mode: AuthMode::BearerToken,
                expected_environment_id: None,
                require_https: true,
            })),
        });
    }),
    ("automations-new", |s| {
        preview_tab(s, false, WorkspaceTab::Automations);
        s.open_new_task();
    }),
    ("automations-edit", |s| {
        preview_tab(s, false, WorkspaceTab::Automations);
        s.scheduled_tasks_zone = Some("America/New_York".to_owned());
        s.edit_scheduled_task("sched-2");
        s.new_task.repeats = crate::app::TaskRepeat::Weekly;
    }),
    ("inspector-light", |s| {
        preview_workspace(s, false);
        s.open_right_panel_details();
    }),
    ("files-no-matches", |s| {
        preview_tab(s, true, WorkspaceTab::Files);
        s.file_search_query = TextEdit::new("nothing says this");
        s.connection = ConnectionState::Disconnected;
        s.run_file_search();
    }),
    ("files-changed-on-disk", |s| {
        preview_tab(s, true, WorkspaceTab::Files);
        s.start_editing_file();
        s.file_editor.text.insert_str(0, "// My change\n");
        s.file_dirty = true;
        s.file_edit.changed_on_disk = true;
    }),
    ("prs-light", |s| {
        preview_tab(s, false, WorkspaceTab::PullRequests);
        s.pr_filter_state = "all".to_owned();
    }),
    ("right-panel-add", |s| {
        preview_workspace(s, true);
        s.open_right_panel_diff();
        s.right_panel_add_menu_open = true;
    }),
    ("prs-linked-threads", |s| {
        preview_setup(s, true);
        if let Some(pr) = s.pull_requests.first().cloned() {
            for thr in s.threads.iter_mut().take(3) {
                if !thr.pull_requests.iter().any(|l| l.number == pr.number) {
                    thr.pull_requests.push(ThreadPullRequestLink {
                        host: pr.host.clone(),
                        repository: pr.repository.clone(),
                        number: pr.number,
                        url: pr.url.clone(),
                        source: "manual".to_owned(),
                        linked_at: "2026-12-19T09:00:00Z".to_owned(),
                        snapshot: None,
                    });
                }
            }
            s.switch_tab(WorkspaceTab::PullRequests);
            s.open_pull_request_entry(&pr);
        }
    }),
    ("compact-active", |s| {
        preview_workspace(s, true);
        s.close_right_panel();
        s.working_shelf_open = true;
        // Put one thread in Electron `Waiting` state (with pending subagent) and active thread in `running`.
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-relay-reconnect") {
            t.status = "completed".to_owned();
            t.pinned_at = None;
            t.group = None;
            t.latest_run_completed_at = Some("2026-12-19T09:25:00Z".into());
            t.pending_background_tasks = vec![PendingBackgroundTaskSummary {
                task_id: "subagent-1".to_owned(),
                kind: "subagent".to_owned(),
                description: Some("Researching subagent".to_owned()),
                awaited: Some(true),
                ..Default::default()
            }];
        }
        s.select_thread("thr-rune-port".to_owned());
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "thr-rune-port") {
            t.status = "running".to_owned();
        }
        s.timelines.insert(
            "thr-rune-port".to_owned(),
            vec![
                user_msg("u-compact", "u-compact", "Check non-default currencies for regressions and run benchmarks.", "now"),
                TimelineItem::Reasoning {
                    id: "r-early".to_owned(),
                    text: "Early reasoning step".to_owned(),
                    streaming: false,
                    started_at: None,
                    updated_at: None,
                },
                TimelineItem::TodoList {
                    id: "todo-compact".to_owned(),
                    explanation: None,
                    steps: vec![
                        TodoStep { step: "Inspect currency routing tables".to_owned(), status: "completed".to_owned() },
                        TodoStep { step: "Check non-default currencies for regressions".to_owned(), status: "in_progress".to_owned() },
                        TodoStep { step: "Verify benchmark latency".to_owned(), status: "pending".to_owned() },
                    ],
                    started_at: None,
                    updated_at: None,
                },
                TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
                    id: "cmd-compact".to_owned(),
                    title: Some("Ran cargo test".to_owned()),
                    description: None,
                    command: "cargo test".to_owned(),
                    output: None,
                    output_from: None,
                    exit_code: Some(0),
                    running: false,
                    started_at: None,
                    updated_at: None,
                })),
                TimelineItem::Reasoning {
                    id: "r-live".to_owned(),
                    text: "Extracting the rounding helper removes duplicate code across the totals pass".to_owned(),
                    streaming: false,
                    started_at: None,
                    updated_at: None,
                },
            ],
        );
        s.prefill_composer(
            "Check `composer.rs`:\n```rust\nfn main() {\n    println!(\"hello world\");\n}\n```\n- Verify padding & contrast".to_owned(),
        );
    }),
    ("command-output", setup_command_output),
    ("run-stop", setup_run_stop),
    ("host-overload", |s| {
        preview_workspace(s, true);
        s.environment.environment_id = "env-studio".to_owned();
        s.environment.label = "Mac Studio".to_owned();
        s.environment.capabilities.host_pressure = Some(true);
        s.environment.capabilities.thread_force_stop = Some(true);
        s.environment.capabilities.thread_handoff_blocked = Some(true);
        s.environment.capabilities.peer_links = Some(true);
        s.peer_links = vec![PeerLinkSummary {
            environment_id: "env-linux".to_owned(),
            label: "Linux Box".to_owned(),
            ..Default::default()
        }];
        s.active_tab = WorkspaceTab::Chat;
        s.close_right_panel();
        s.thread_workspace_card_open = true;
        s.select_thread("thr-rune-port".to_owned());
        if let Some(thr) = s.thread_by_id_mut("thr-rune-port") {
            thr.status = "idle".to_owned();
            thr.active_run_id = None;
            thr.pending_background_tasks.clear();
            thr.handoff_blocked = Some(false);
        }
        s.host_pressure = Some(HostPressure {
            memory: "elevated".to_owned(),
            cpu: "severe".to_owned(),
            io: "severe".to_owned(),
            disk: "none".to_owned(),
            disk_free_bytes: Some(40_802_189_312),
            heaviest_agents: vec![
                HostPressureAgent {
                    thread_id: Some("thr-rune-port".to_owned()),
                    agent: "claude".to_owned(),
                    memory_bytes: 6_442_450_944,
                    cpu_cores: Some(3.5),
                },
                HostPressureAgent {
                    thread_id: None,
                    agent: "codex".to_owned(),
                    memory_bytes: 3_758_096_384,
                    cpu_cores: Some(1.5),
                },
            ],
            mac_os_memory: MacOsMemoryState::Absent,
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(1_000),
                io: Some(2_000),
                ..Default::default()
            }),
        });
        s.host_resources.record_loaded(Some(HostResourcesSnapshot {
            sampled_at: 1000,
            cpu_utilization: Some(0.94),
            cpu_count: 10,
            available_memory_bytes: 3_865_470_566,
            total_memory_bytes: 34_359_738_368,
            disk_free_bytes: Some(40_802_189_312),
            disk_total_bytes: Some(536_870_912_000),
            disks: Some(vec![HostDiskSnapshot {
                mount: "/".to_owned(),
                label: Some("Macintosh HD".to_owned()),
                free_bytes: 40_802_189_312,
                total_bytes: 536_870_912_000,
                is_t3_storage: Some(true),
                is_wsl_drive: None,
            }]),
        }));
        s.host_pressure_popover_open = true;
    }),
    ("host-overload-freeze", |s| {
        preview_servers(s, true);
        s.environment.environment_id = "env-studio".to_owned();
        s.environment.label = "Mac Studio".to_owned();
        s.environment.capabilities.host_pressure = Some(true);
        s.environment.capabilities.thread_force_stop = Some(true);
        s.active_tab = WorkspaceTab::Chat;
        s.close_right_panel();
        s.thread_workspace_card_open = true;
        s.select_thread("thr-rune-port".to_owned());
        s.host_pressure = Some(HostPressure {
            memory: "elevated".to_owned(),
            cpu: "severe".to_owned(),
            io: "severe".to_owned(),
            disk: "none".to_owned(),
            disk_free_bytes: Some(40_802_189_312),
            heaviest_agents: vec![HostPressureAgent {
                thread_id: Some("thr-rune-port".to_owned()),
                agent: "claude".to_owned(),
                memory_bytes: 6_442_450_944,
                cpu_cores: Some(3.5),
            }],
            mac_os_memory: MacOsMemoryState::Absent,
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(1_000),
                io: Some(2_000),
                ..Default::default()
            }),
        });
        if let Some(build) = s.other_servers.list_mut().iter_mut().find(|o| o.id == "env-build") {
            build.live.host_pressure = Some(HostPressure {
                memory: "severe".to_owned(),
                cpu: "none".to_owned(),
                io: "none".to_owned(),
                disk: "none".to_owned(),
                disk_free_bytes: None,
                heaviest_agents: vec![HostPressureAgent {
                    thread_id: Some("far-runs".to_owned()),
                    agent: "codex".to_owned(),
                    memory_bytes: 12_884_901_888,
                    cpu_cores: Some(1.0),
                }],
                mac_os_memory: MacOsMemoryState::Absent,
                severe_since: Some(HostPressureSevereSince {
                    memory: Some(1_000),
                    ..Default::default()
                }),
            });
        }
        s.host_resources.record_loaded(Some(HostResourcesSnapshot {
            sampled_at: 1000,
            cpu_utilization: Some(0.94),
            cpu_count: 10,
            available_memory_bytes: 3_865_470_566,
            total_memory_bytes: 34_359_738_368,
            disk_free_bytes: Some(40_802_189_312),
            disk_total_bytes: Some(536_870_912_000),
            disks: Some(vec![HostDiskSnapshot {
                mount: "/".to_owned(),
                label: Some("Macintosh HD".to_owned()),
                free_bytes: 40_802_189_312,
                total_bytes: 536_870_912_000,
                is_t3_storage: Some(true),
                is_wsl_drive: None,
            }]),
        }));
        s.host_freeze_toast = Some(HostFreezeNotice {
            title: "Mac Studio froze for 6s".to_owned(),
            description: "Its CPU is overloaded (load 19 on 8 cores).".to_owned(),
        });
    }),
    ("electron-parity-chat", setup_electron_parity_chat),
    ("activity-expanded", |s| {
        setup_electron_parity_chat(s);
        s.connection = ConnectionState::Connected {
            base_url: "https://example.invalid".into(),
            ws_live: true,
        };
        s.activity_expanded = true;
    }),
    ("electron-parity-annotate", |s| {
        s.load_preview_fixtures();
        s.close_right_panel();
        // Build a clean 320x200 dark slate test PNG and open the annotation modal with sample strokes
        if let Some(png) = test_png(320, 200, |x, y| {
            if x.is_multiple_of(32) || y.is_multiple_of(32) {
                [48, 54, 68, 255]
            } else {
                [24, 28, 38, 255]
            }
        }) {
            let png: std::sync::Arc<[u8]> = std::sync::Arc::from(png);
            let preview = s.image_cache.load_scaled(std::sync::Arc::clone(&png), 640.0, 2.0);
            s.composer_attachments.push(ComposerAttachment {
                local_id: "att-demo".to_owned(),
                kind: "image".to_owned(),
                name: "screenshot-demo.png".to_owned(),
                mime_type: "image/png".to_owned(),
                size_bytes: png.len() as u64,
                status: ComposerAttachmentStatus::Ready("srv-demo".to_owned()),
                preview: Some(preview),
                raw_bytes: Some(png),
            });
            s.open_image_annotation("att-demo");
            if let Some(sess) = s.annotating_image.as_mut() {
                let stroke = |tool, rgba, width_norm, points| AnnotationStroke { tool, rgba, width_norm, points };
                sess.strokes.extend([
                    stroke(AnnotationTool::Rect, [239, 68, 68, 255], 0.012, vec![[0.18, 0.22], [0.58, 0.65]]),
                    stroke(AnnotationTool::Arrow, [245, 158, 11, 255], 0.014, vec![[0.82, 0.25], [0.60, 0.42]]),
                    stroke(AnnotationTool::Highlight, [34, 197, 94, 110], 0.045, vec![[0.20, 0.80], [0.76, 0.80]]),
                ]);
            }
        }
    }),
];

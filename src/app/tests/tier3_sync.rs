#![forbid(unsafe_code)]

//! Headless UI and AppState coverage for all Tier 3 upstream sync pillars:
//! 1. Scheduled task advanced options (`once`, `threadMode`, `sendMode`, `gateScript`, `unbindThread`)
//!    + Webhook URL copy, token rotation, and deliveries viewer
//! 2. Workflow definition file editor (`workflows.getDefinition` / `saveDefinition` / `deleteDefinition`)
//! 3. Live Prompt Suggestions (`orchestration.subscribePromptSuggestion` + host toggle)
//! 4. Native GPU Mermaid diagram rendering + Diagram/Source toggle
//! 5. T3 Code Wrapped (`server.getWrappedHistory`) + Close-to-tray (`keepRunningInTray`)

use std::collections::BTreeMap;

use rune::{CloseResponse, TextEdit};
use serde_json::json;

use super::harness::{click, commands, live, mount, says, settle, shows_text, test_thread};
use crate::app::automations::parse_iso_with_offset;
use crate::app::{ActiveModal, SettingsTab, WorkspaceTab};
use crate::client::{ClientCommand, ClientEvent};
use crate::protocol::{
    PromptSuggestion, ScheduledTaskSummary, ScheduledTaskWebhookDelivery,
    ScheduledTaskWebhookDeliverySummary, ScheduledTaskWebhookEndpoint, TimelineItem,
    WorkflowDefinitionChangeResult, WorkflowDefinitionFile, WorkflowDefinitionFiles,
    WorkflowDefinitionProblem, WrappedHistory, WrappedModel, WrappedPrompt, WrappedSpend,
    WrappedSpendItem, WrappedSummary, WrappedTask,
};

#[test]
fn tier3_iso_with_offset_validation_matches_upstream_contract() {
    assert_eq!(
        parse_iso_with_offset("2026-12-31T09:00:00Z"),
        Ok("2026-12-31T09:00:00Z".to_owned())
    );
    assert_eq!(
        parse_iso_with_offset("2028-02-29T23:59:59.500+08:00"),
        Ok("2028-02-29T23:59:59.500+08:00".to_owned())
    );
    assert_eq!(
        parse_iso_with_offset("2026-06-15T14:30-05:00"),
        Ok("2026-06-15T14:30-05:00".to_owned())
    );
    for bad in [
        "",
        "2026-12-31",
        "2026-12-31T09:00:00",
        "2026-02-29T09:00:00Z", // 2026 is not a leap year
        "2026-04-31T09:00:00Z",
        "2026-13-01T09:00:00Z",
        "2026-12-31T24:00:00Z",
        "2026-12-31T09:00:00+25:00",
    ] {
        assert!(parse_iso_with_offset(bad).is_err(), "expected {bad:?} to fail");
    }
}

#[test]
fn tier3_scheduled_task_once_advanced_options_and_webhook_deliveries() {
    let (mut state, sent) = live();
    state.environment.capabilities.one_time_schedules = Some(true);
    state.environment.capabilities.scheduled_task_thread_modes = Some(true);
    state.environment.capabilities.scheduled_task_send_mode = Some(true);
    state.environment.capabilities.scheduled_task_gate_scripts = Some(true);
    state.scheduled_tasks.push(ScheduledTaskSummary {
        id: "wh-1".to_owned(),
        title: "Deploy webhook".to_owned(),
        prompt: "Inspect deploy {{body.sha}}".to_owned(),
        enabled: true,
        schedule: json!({ "type": "webhook", "signature": null }),
        project_id: state.projects[0].id.clone(),
        webhook: Some(ScheduledTaskWebhookEndpoint {
            path: "/api/webhooks/tok-old".to_owned(),
            url: Some("https://host.example/api/webhooks/tok-old".to_owned()),
            has_secret: true,
        }),
        ..Default::default()
    });
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = mount(state);
    commands(&sent);

    // 1. Create a one-time task with continue threadMode, auto sendMode, and a gateScript.
    click(&mut rt, "sched-new-btn");
    rt.update(|s, _| {
        s.new_task.title = TextEdit::new("Release check");
        s.new_task.prompt = TextEdit::new("Verify release artifacts");
    });
    settle(&mut rt);
    click(&mut rt, "sched-repeat/once");
    rt.update(|s, _| {
        s.new_task.run_at = TextEdit::new("2026-12-31T09:00:00Z");
    });
    settle(&mut rt);
    click(&mut rt, "sched-advanced-toggle");
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("automations-scroll", "sched-thread-mode/continue");
    });
    settle(&mut rt);
    click(&mut rt, "sched-thread-mode/continue");
    click(&mut rt, "sched-send-mode/auto");
    rt.update(|s, _| {
        s.new_task.gate_script = TextEdit::new("git diff --quiet");
    });
    settle(&mut rt);
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("automations-scroll", "sched-create-btn");
    });
    settle(&mut rt);
    click(&mut rt, "sched-create-btn");

    let saved = commands(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::SaveScheduledTask(task) => Some(*task),
            _ => None,
        })
        .expect("SaveScheduledTask emitted");
    assert_eq!(saved.schedule, json!({ "type": "once", "runAt": "2026-12-31T09:00:00Z" }));
    assert_eq!(saved.thread_mode.as_deref(), Some("continue"));
    assert_eq!(saved.send_mode.as_deref(), Some("auto"));
    assert_eq!(saved.gate_script, Some(Some("git diff --quiet".to_owned())));

    rt.update(|s, _| s.apply_event(ClientEvent::ScheduledTaskSaved(Ok(()))));
    settle(&mut rt);

    // 2. Webhook token rotation & deliveries viewer.
    rt.update(|_, tx| tx.scroll_center_in_instant("automations-scroll", "sched-webhook-rotate/wh-1"));
    settle(&mut rt);
    click(&mut rt, "sched-webhook-rotate/wh-1");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::RotateScheduledTaskWebhookToken(id) if id == "wh-1"
    )));
    let mut rotated = rt.state.scheduled_tasks.iter().find(|t| t.id == "wh-1").unwrap().clone();
    rotated.webhook.as_mut().unwrap().url = Some("https://host.example/api/webhooks/tok-new".to_owned());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ScheduledTaskWebhookTokenRotated {
            id: "wh-1".to_owned(),
            result: Ok(Box::new(rotated)),
        });
    });
    settle(&mut rt);
    assert_eq!(
        rt.state
            .scheduled_tasks
            .iter()
            .find(|t| t.id == "wh-1")
            .unwrap()
            .webhook
            .as_ref()
            .unwrap()
            .url
            .as_deref(),
        Some("https://host.example/api/webhooks/tok-new")
    );

    click(&mut rt, "sched-webhook-deliveries/wh-1");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::ListScheduledTaskWebhookDeliveries(id) if id == "wh-1"
    )));
    let summary = ScheduledTaskWebhookDeliverySummary {
        id: "dlv-1".to_owned(),
        task_id: "wh-1".to_owned(),
        received_at: "2026-12-27T12:00:00Z".to_owned(),
        method: "POST".to_owned(),
        content_type: Some("application/json".to_owned()),
        body_bytes: 42,
        outcome: "accepted".to_owned(),
        signature_verified: true,
        pending_window: None,
        missing_fields: Vec::new(),
        error: None,
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ScheduledTaskWebhookDeliveriesLoaded {
            id: "wh-1".to_owned(),
            result: Ok(vec![summary.clone()]),
        });
    });
    settle(&mut rt);
    assert!(rt.find("sched-delivery/dlv-1").is_some());

    click(&mut rt, "sched-delivery/dlv-1");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::GetScheduledTaskWebhookDelivery { id, delivery_id }
            if id == "wh-1" && delivery_id == "dlv-1"
    )));
    let mut headers = BTreeMap::new();
    headers.insert("x-event".to_owned(), "deploy".to_owned());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ScheduledTaskWebhookDeliveryLoaded {
            id: "wh-1".to_owned(),
            delivery_id: "dlv-1".to_owned(),
            result: Ok(Box::new(ScheduledTaskWebhookDelivery {
                summary,
                query: "env=prod".to_owned(),
                headers,
                body: r#"{"sha":"abc123"}"#.to_owned(),
                body_truncated: false,
                rendered_prompt: Some("Inspect deploy abc123".to_owned()),
            })),
        });
    });
    settle(&mut rt);
    assert!(rt.find("sched-delivery-detail/dlv-1").is_some());
    assert!(shows_text(&rt, "Inspect deploy abc123"));
}

#[test]
fn tier3_workflow_definition_editor_loads_saves_and_deletes() {
    let (mut state, sent) = live();
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = mount(state);
    commands(&sent);

    click(&mut rt, "wf-defs-toggle");
    assert!(commands(&sent)
        .iter()
        .any(|c| matches!(c, ClientCommand::LoadWorkflowDefinitions)));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::WorkflowDefinitionsLoaded(Ok(Box::new(
            WorkflowDefinitionFiles {
                directory: "/srv/t3/workflows".to_owned(),
                single: false,
                files: vec![
                    WorkflowDefinitionFile {
                        name: "triage.ts".to_owned(),
                        source: "export const v = 1;".to_owned(),
                        workflows: vec!["triage@1".to_owned()],
                        problems: Vec::new(),
                    },
                    WorkflowDefinitionFile {
                        name: "release.ts".to_owned(),
                        source: "export const v = 2;".to_owned(),
                        workflows: vec!["release@2".to_owned()],
                        problems: Vec::new(),
                    },
                ],
                problems: Vec::new(),
                revision: 3,
                problem: None,
            },
        ))));
    });
    settle(&mut rt);
    assert!(rt.find("wf-defs-panel").is_some());
    assert!(says(&rt, "triage@1"));

    click(&mut rt, "wf-def-file/release.ts");
    assert_eq!(rt.state.workflow_defs.editor.text, "export const v = 2;");

    rt.update(|s, _| s.workflow_defs.editor = TextEdit::new("export const v = 3;"));
    settle(&mut rt);
    click(&mut rt, "wf-def-save");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SaveWorkflowDefinition { name, source }
            if name == "release.ts" && source == "export const v = 3;"
    )));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::WorkflowDefinitionSaved {
            name: "release.ts".to_owned(),
            result: Ok(WorkflowDefinitionChangeResult {
                changed: true,
                problems: vec![WorkflowDefinitionProblem {
                    message: "Missing default export".to_owned(),
                    file: Some("release.ts".to_owned()),
                    line: Some(1),
                }],
            }),
        });
    });
    settle(&mut rt);
    assert!(rt.find("wf-def-problems").is_some());
    assert!(says(&rt, "Missing default export"));

    click(&mut rt, "wf-def-delete");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::DeleteWorkflowDefinition { name } if name == "release.ts"
    )));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::WorkflowDefinitionDeleted {
            name: "release.ts".to_owned(),
            result: Ok(WorkflowDefinitionChangeResult {
                changed: true,
                problems: Vec::new(),
            }),
        });
    });
    settle(&mut rt);
    assert!(rt.find("wf-def-file/release.ts").is_none());
    assert_eq!(rt.state.workflow_defs.selected_file.as_deref(), Some("triage.ts"));
}

#[test]
fn tier3_prompt_suggestion_streams_accepts_dismisses_and_toggles_host_setting() {
    let (mut state, sent) = live();
    state.server_settings.prompt_suggestions_enabled = true;
    state.threads.push(test_thread("thr-ps", "proj-1", "Prompt suggestions"));
    let mut rt = mount(state);
    commands(&sent);

    rt.update(|s, _| s.select_thread("thr-ps".to_owned()));
    settle(&mut rt);
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SubscribePromptSuggestion { thread_id: Some(tid) } if tid == "thr-ps"
    )));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::PromptSuggestionUpdated {
            thread_id: "thr-ps".to_owned(),
            suggestion: Some(PromptSuggestion {
                run_id: "run-9".to_owned(),
                text: "Run cargo test and fix any failures".to_owned(),
            }),
        });
    });
    settle(&mut rt);
    assert!(rt.find("composer-prompt-suggestion").is_some());
    assert!(shows_text(&rt, "Run cargo test and fix any failures"));

    // Accept via click inserts into composer and removes suggestion pill.
    click(&mut rt, "composer-prompt-suggestion-accept");
    assert_eq!(rt.state.composer.text, "Run cargo test and fix any failures");
    assert!(rt.find("composer-prompt-suggestion").is_none());

    // Clear composer, emit another suggestion, and dismiss it.
    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("");
        s.apply_event(ClientEvent::PromptSuggestionUpdated {
            thread_id: "thr-ps".to_owned(),
            suggestion: Some(PromptSuggestion {
                run_id: "run-10".to_owned(),
                text: "Commit these changes".to_owned(),
            }),
        });
    });
    settle(&mut rt);
    assert!(rt.find("composer-prompt-suggestion").is_some());
    click(&mut rt, "composer-prompt-suggestion-dismiss");
    assert!(rt.find("composer-prompt-suggestion").is_none());

    // Toggling off in Settings -> Connections sends server.updateSettings and unsubscribes.
    rt.update(|s, _| {
        s.open_modal(ActiveModal::Settings);
        s.settings_tab = SettingsTab::Connections;
    });
    settle(&mut rt);
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("settings-content-scroll", "settings-host-prompt-suggestions");
    });
    settle(&mut rt);
    commands(&sent);
    click(&mut rt, "settings-host-prompt-suggestions");
    let cmds = commands(&sent);
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::UpdateServerSettings { patch, .. }
            if patch.get("promptSuggestionsEnabled").and_then(|v| v.as_bool()) == Some(false)
    )));
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::SubscribePromptSuggestion { thread_id: None }
    )));
}

#[test]
fn tier3_mermaid_renders_native_diagram_and_toggles_source_without_memo_mismatch() {
    let (mut state, _) = live();
    let tid = "thr-mermaid".to_owned();
    state.threads.push(test_thread(&tid, "proj-1", "Mermaid test"));
    state.selected_thread = Some(tid.clone());
    state.timelines.insert(
        tid,
        vec![TimelineItem::AssistantMessage {
            id: "msg-m1".to_owned(),
            message_id: "msg-m1".to_owned(),
            text: "Architecture:\n\n```mermaid\nflowchart TD\n    A[Client] -->|RPC| B(Server)\n    B --> C{Cache?}\n```\n\nFallback:\n\n```mermaid\ngantt\n    title Unsupported\n```"
                .to_owned(),
            streaming: false,
            timestamp: "now".to_owned(),
            meta: None,
        }],
    );
    let mut rt = mount(state);

    // First mermaid block renders as GPU diagram; unsupported gantt block falls back to code.
    assert!(rt.find("mermaid-diagram/msg-m1:f0").is_some());
    assert!(rt.find("cb-mermaid-toggle/msg-m1:f0").is_some());
    assert!(rt.find("mermaid-diagram/msg-m1:f1").is_none());
    assert!(rt.find("cb-mermaid-toggle/msg-m1:f1").is_none());
    assert!(shows_text(&rt, "Client"));
    assert!(shows_text(&rt, "Server"));

    // Toggle to Source and back to Diagram (verified under RUNE_VERIFY_MEMO=panic).
    click(&mut rt, "cb-mermaid-toggle/msg-m1:f0");
    assert!(rt.find("mermaid-diagram/msg-m1:f0").is_none());
    assert!(says(&rt, "flowchart TD"));

    click(&mut rt, "cb-mermaid-toggle/msg-m1:f0");
    assert!(rt.find("mermaid-diagram/msg-m1:f0").is_some());
}

#[test]
fn tier3_wrapped_history_computes_summary_and_renders_modal() {
    let day0 = 1_796_126_400_000u64; // 2026-12-01T12:00:00Z (well past the 06:00 boundary)
    let day1 = day0 + 86_400_000;
    let history = WrappedHistory {
        threads: vec!["t1".into(), "t2".into()],
        models: vec![
            WrappedModel { name: "claude-opus-5-6".into(), family: "claude".into() },
            WrappedModel { name: "gpt-6.3-astra".into(), family: "codex".into() },
        ],
        prompts: vec![
            WrappedPrompt { t: 0, at: day0 + 1_000, f: "claude".into(), m: Some(0), phone: None, untyped: None },
            // Same thread 1s later -> deduplicated paste burst (< 2s).
            WrappedPrompt { t: 0, at: day0 + 2_000, f: "claude".into(), m: Some(0), phone: None, untyped: None },
            // Same thread 5s after previous -> counted as second typed prompt.
            WrappedPrompt { t: 0, at: day0 + 7_000, f: "claude".into(), m: Some(0), phone: Some(1), untyped: None },
            // Untyped prompt -> excluded from typed/total prompt counts and busiest day.
            WrappedPrompt { t: 1, at: day1 + 1_000, f: "codex".into(), m: Some(1), phone: None, untyped: Some(1) },
        ],
        settled: vec![(0, day0 + 10_000)],
        turns: vec![(0, day0 + 1_000, day0 + 121_000)],
        tasks: vec![WrappedTask { t: 0, at: day0 + 3_000, from: Some(0), to: Some(1) }],
        spend: Some(WrappedSpend {
            since: day0,
            items: vec![
                WrappedSpendItem { t: 0, m: Some(0), d: Some("claude".into()), usd: 12.50 },
                WrappedSpendItem { t: 1, m: Some(1), d: Some("codex".into()), usd: 4.25 },
            ],
            by_day: Some(vec![(0, day0, 12.50), (1, day1, 4.25)]),
        }),
    };
    let summary = WrappedSummary::from_history_with_tz(&history, &jiff::tz::TimeZone::UTC);
    assert_eq!(summary.typed_prompts, 2);
    assert_eq!(summary.total_prompts, 2);
    assert_eq!(summary.phone_prompts, 1);
    assert_eq!(summary.unique_threads, 2);
    assert_eq!(summary.settled_threads, 1);
    assert_eq!(summary.delegated_tasks, 1);
    assert_eq!(summary.active_days, 1);
    assert_eq!(summary.total_agent_ms, 120_000);
    assert!((summary.total_spend_usd.unwrap() - 16.75).abs() < 1e-6);
    assert_eq!(summary.peak_spend_day.as_ref().unwrap().0, "2026-12-01");
    assert_eq!(summary.busiest_day, Some(("2026-12-01".to_owned(), 2)));
    assert_eq!(summary.top_models[0].name, "claude-opus-5-6");

    let (mut state, sent) = live();
    state.environment.capabilities.wrapped_history = Some(true);
    state.switch_tab(WorkspaceTab::Usage);
    let mut rt = mount(state);
    commands(&sent);

    click(&mut rt, "usage-open-wrapped");
    assert_eq!(rt.state.active_modal, ActiveModal::Wrapped);
    assert!(commands(&sent)
        .iter()
        .any(|c| matches!(c, ClientCommand::LoadWrappedHistory)));

    rt.update(|s, _| s.apply_event(ClientEvent::WrappedHistoryLoaded(Ok(Box::new(history)))));
    settle(&mut rt);
    assert!(rt.find("wrapped-hero-stats").is_some());
    assert!(rt.find("wrapped-top-models").is_some());
    assert!(rt.find("wrapped-families").is_some());
    assert!(shows_text(&rt, "claude-opus-5-6"));
    assert!(shows_text(&rt, "$16.75"));

    click(&mut rt, "wrapped-close-btn");
    assert_eq!(rt.state.active_modal, ActiveModal::None);
}

#[test]
fn tier3_keep_running_in_tray_setting_and_close_request_behavior() {
    let (mut state, _) = live();
    state.open_modal(ActiveModal::Settings);
    state.settings_tab = SettingsTab::General;
    let mut rt = mount(state);

    assert!(!rt.state.persisted.keep_running_in_tray);
    rt.update(|_, tx| {
        tx.scroll_center_in_instant("settings-content-scroll", "settings-keep-running-in-tray");
    });
    settle(&mut rt);
    click(&mut rt, "settings-keep-running-in-tray");
    assert!(rt.state.persisted.keep_running_in_tray);

    // When keep_running_in_tray is enabled, window close hides without requesting quit,
    // and reopen with !has_visible returns false so Rune restores the hidden window.
    let mut close_resp = CloseResponse::Defer;
    let mut reopen_handled = true;
    let mut reopen_with_popout = true;
    rt.update(|s, tx| {
        close_resp = s.handle_close_request(tx);
        reopen_with_popout = s.handle_reopen(true, tx);
        // Re-hide and test reopen with no visible windows as well.
        s.main_window_hidden = true;
        reopen_handled = s.handle_reopen(false, tx);
    });
    assert_eq!(close_resp, CloseResponse::Close);
    assert!(!reopen_with_popout, "hidden main window must reopen even when a popout is visible");
    assert!(!reopen_handled);

    // When keep_running_in_tray is disabled, window close must defer and run the quit guard
    // rather than bypassing unsaved-work confirmation with raw `tx.quit()`.
    rt.state.persisted.keep_running_in_tray = false;
    let mut disabled_close = CloseResponse::Close;
    rt.update(|s, tx| {
        disabled_close = s.handle_close_request(tx);
    });
    assert_eq!(disabled_close, CloseResponse::Defer);
}

#[test]
fn tier3_completed_turn_mermaid_toggle_passes_memo_verification() {
    let (mut state, _sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.timelines.insert(
        tid.clone(),
        vec![
            TimelineItem::UserMessage {
                id: "item-u1".to_owned(),
                message_id: "msg-u1".to_owned(),
                text: "Draw the flow".to_owned(),
                attachments: Vec::new(),
                timestamp: "12:00".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "item-a1".to_owned(),
                message_id: "msg-a1".to_owned(),
                text: "```mermaid\nflowchart TD\n  开始 --> 结束\n```".to_owned(),
                streaming: false,
                timestamp: "12:01".to_owned(),
                meta: None,
            },
            TimelineItem::UserMessage {
                id: "item-u2".to_owned(),
                message_id: "msg-u2".to_owned(),
                text: "Follow-up".to_owned(),
                attachments: Vec::new(),
                timestamp: "12:02".to_owned(),
                automation: None,
            },
            TimelineItem::AssistantMessage {
                id: "item-a2".to_owned(),
                message_id: "msg-a2".to_owned(),
                text: "All done.".to_owned(),
                streaming: false,
                timestamp: "12:03".to_owned(),
                meta: None,
            },
        ],
    );
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        t.status = "completed".to_owned();
    }

    // Completed first turn goes through `render_turn_block`'s outer `memo("turn/item-u1", ...)`.
    // Toggling Source/Diagram must invalidate the outer turn memo under RUNE_VERIFY_MEMO=panic.
    let mut rt = mount(state);
    let block_key = "item-a1:f0";
    assert!(rt.find(&format!("mermaid-diagram/{block_key}")).is_some());
    click(&mut rt, &format!("cb-mermaid-toggle/{block_key}"));
    assert!(rt.state.is_mermaid_showing_source(block_key));
    assert!(rt.find(&format!("mermaid-diagram/{block_key}")).is_none());
    click(&mut rt, &format!("cb-mermaid-toggle/{block_key}"));
    assert!(!rt.state.is_mermaid_showing_source(block_key));
    assert!(rt.find(&format!("mermaid-diagram/{block_key}")).is_some());
}

#[test]
fn tier3_workflow_definitions_refusal_dirty_reload_validation_and_permissions() {
    let (mut state, sent) = live();
    state.apply_event(ClientEvent::WorkflowDefinitionsLoaded(Ok(Box::new(
        WorkflowDefinitionFiles {
            directory: "/repo/.t3/workflows".to_owned(),
            single: false,
            files: vec![WorkflowDefinitionFile {
                name: "triage.ts".to_owned(),
                source: "export default { name: 'triage' };\n".to_owned(),
                workflows: Vec::new(),
                problems: Vec::new(),
            }],
            problems: Vec::new(),
            problem: None,
            revision: 1,
        },
    ))));

    // 1. Filename validation rejects spaces, hidden dots, and non-JS/TS extensions.
    assert!(crate::app::automations::is_valid_workflow_definition_filename("ok_1.ts"));
    assert!(crate::app::automations::is_valid_workflow_definition_filename("a-b.mts"));
    assert!(!crate::app::automations::is_valid_workflow_definition_filename("bad name.ts"));
    assert!(!crate::app::automations::is_valid_workflow_definition_filename(".hidden.ts"));
    assert!(!crate::app::automations::is_valid_workflow_definition_filename("notes.md"));

    // 2. Creating a new unsaved file and reloading MUST preserve selected_file & dirty buffer.
    state.workflow_defs.new_file_name = TextEdit::new("brand_new.ts");
    state.create_workflow_definition_file();
    assert_eq!(state.workflow_defs.selected_file.as_deref(), Some("brand_new.ts"));
    state.workflow_defs.editor = TextEdit::new("export default { name: 'brand_new' };\n");
    assert!(state.workflow_defs.is_dirty());
    state.apply_event(ClientEvent::WorkflowDefinitionsLoaded(Ok(Box::new(
        WorkflowDefinitionFiles {
            directory: "/repo/.t3/workflows".to_owned(),
            single: false,
            files: vec![WorkflowDefinitionFile {
                name: "triage.ts".to_owned(),
                source: "export default { name: 'triage' };\n".to_owned(),
                workflows: Vec::new(),
                problems: Vec::new(),
            }],
            problems: Vec::new(),
            problem: None,
            revision: 2,
        },
    ))));
    assert_eq!(
        state.workflow_defs.selected_file.as_deref(),
        Some("brand_new.ts"),
        "reloading while a new file is dirty must NOT re-point selection at triage.ts"
    );

    // 3. Refused save (`changed: false`) keeps editor dirty, shows error, and does NOT reload.
    let _ = commands(&sent);
    state.save_workflow_definition();
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SaveWorkflowDefinition { name, .. } if name == "brand_new.ts"
    )));
    state.apply_event(ClientEvent::WorkflowDefinitionSaved {
        name: "brand_new.ts".to_owned(),
        result: Ok(WorkflowDefinitionChangeResult {
            changed: false,
            problems: vec![WorkflowDefinitionProblem {
                file: Some("brand_new.ts".to_owned()),
                line: Some(1),
                message: "Syntax error on line 1".to_owned(),
            }],
        }),
    });
    assert!(state.workflow_defs.is_dirty());
    assert!(state.workflow_defs.error.is_some());
    assert!(!state.workflow_defs.save_problems.is_empty());
    assert!(state.notice_banner.is_none());
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadWorkflowDefinitions)),
        "refused save must not reload and wipe the unsaved buffer"
    );

    // 4. Refused delete (`changed: false`) leaves file intact in `data.files`.
    state.workflow_defs.selected_file = Some("triage.ts".to_owned());
    state.workflow_defs.editor = TextEdit::new("export default { name: 'triage' };\n");
    state.delete_workflow_definition("triage.ts".to_owned());
    let _ = commands(&sent);
    state.apply_event(ClientEvent::WorkflowDefinitionDeleted {
        name: "triage.ts".to_owned(),
        result: Ok(WorkflowDefinitionChangeResult {
            changed: false,
            problems: vec![WorkflowDefinitionProblem {
                file: Some("triage.ts".to_owned()),
                line: None,
                message: "Active runs still depend on triage.ts".to_owned(),
            }],
        }),
    });
    assert!(
        state
            .workflow_defs
            .data
            .as_ref()
            .unwrap()
            .files
            .iter()
            .any(|f| f.name == "triage.ts"),
        "refused delete must keep file in local list"
    );

    // 5. Same-environment reconnect (`reset_automations(true)`) preserves dirty edits.
    state.workflow_defs.editor = TextEdit::new("// edited before reconnect\n");
    state.reset_automations(true);
    assert_eq!(state.workflow_defs.editor.text, "// edited before reconnect\n");

    // 6. Workflow save/delete require `terminal:operate`, read requires `filesystem:read`.
    state.auth_session.authenticated = true;
    state.auth_session.scopes = None;
    state.auth_session.permissions = Some(vec![
        "orchestration:read".to_owned(),
        "orchestration:operate".to_owned(),
    ]);
    let _ = commands(&sent);
    state.load_workflow_definitions();
    state.save_workflow_definition();
    state.delete_workflow_definition("triage.ts".to_owned());
    assert!(commands(&sent).is_empty(), "missing filesystem:read / terminal:operate must block workflow RPCs");
}

#[test]
fn tier3_scheduled_task_send_mode_and_legacy_capability_guard() {
    let (mut state, sent) = live();
    let project_id = state.projects[0].id.clone();
    state.environment.capabilities.scheduled_task_thread_modes = None;
    let existing = ScheduledTaskSummary {
        id: "task-legacy".to_owned(),
        title: "Auto monitor".to_owned(),
        prompt: "Check".to_owned(),
        schedule: json!({ "kind": "everyHours", "hours": 1 }),
        project_id,
        thread_id: Some("thr-1".to_owned()),
        send_mode: Some("auto".to_owned()),
        ..Default::default()
    };
    state.scheduled_tasks = vec![existing];

    // Editing a task whose stored send_mode is "auto" must display "auto" (not "queue"),
    // and saving without capability must omit `thread_mode`.
    state.edit_scheduled_task("task-legacy");
    assert_eq!(state.new_task_send_mode(), "auto");
    state.pick_task_send_mode("queue");
    assert_eq!(state.new_task_send_mode(), "queue");
    state.save_scheduled_task();
    let cmds = commands(&sent);
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::SaveScheduledTask(u)
            if u.send_mode.as_deref() == Some("queue") && u.thread_mode.is_none()
    )));
}

#[test]
fn tier3_prompt_suggestion_default_false_run_id_dismissal_and_launch_sync() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");

    // 1. Missing `promptSuggestionsEnabled` defaults to `false` for older-server safety.
    state.apply_server_settings_json(&json!({}));
    assert!(!state.server_settings.prompt_suggestions_enabled);

    // 2. Enable suggestions; stale run_id is ignored, matching completed run_id is offered.
    state.apply_server_settings_json(&json!({ "promptSuggestionsEnabled": true }));
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        t.status = "completed".to_owned();
        t.latest_run_id = Some("run-2".into());
    }
    state.apply_event(ClientEvent::PromptSuggestionUpdated {
        thread_id: tid.clone(),
        suggestion: Some(PromptSuggestion {
            run_id: "run-1".to_owned(),
            text: "Stale suggestion".to_owned(),
        }),
    });
    assert!(state.active_prompt_suggestion().is_none());

    state.apply_event(ClientEvent::PromptSuggestionUpdated {
        thread_id: tid.clone(),
        suggestion: Some(PromptSuggestion {
            run_id: "run-2".to_owned(),
            text: "Fresh suggestion".to_owned(),
        }),
    });
    assert_eq!(
        state.active_prompt_suggestion().map(|s| s.text.as_str()),
        Some("Fresh suggestion")
    );

    // 3. Dismissing persists across a server replay of the same run_id.
    state.dismiss_prompt_suggestion();
    assert!(state.active_prompt_suggestion().is_none());
    state.apply_event(ClientEvent::PromptSuggestionUpdated {
        thread_id: tid.clone(),
        suggestion: Some(PromptSuggestion {
            run_id: "run-2".to_owned(),
            text: "Fresh suggestion".to_owned(),
        }),
    });
    assert!(
        state.active_prompt_suggestion().is_none(),
        "dismissed run_id must stay suppressed on replay"
    );

    // 4. Unexpected stream exit resets tracked subscription id so reconnect/switch re-subscribes.
    state.prompt_suggestion_subscribed_thread = Some(tid.clone());
    state.apply_event(ClientEvent::PromptSuggestionStreamEnded {
        thread_id: tid.clone(),
    });
    assert!(state.prompt_suggestion_subscribed_thread.is_none());

    // 5. ThreadLaunched transitions a draft into a real thread and subscribes to suggestions.
    let draft_id = "thr-launched".to_owned();
    let draft_thr = test_thread(&draft_id, "proj-1", "New thread");
    state.threads.push(draft_thr);
    state.draft_threads.insert(draft_id.clone());
    state.selected_thread = Some(draft_id.clone());
    let _ = commands(&sent);
    state.apply_event(ClientEvent::ThreadLaunched(draft_id));
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SubscribePromptSuggestion { thread_id }
            if thread_id.as_deref() == Some("thr-launched")
    )));
}

#[test]
fn tier3_wrapped_offline_real_server_no_demo_data_and_day_boundary_and_cap() {
    let (mut state, _sent) = live();
    // Real server that is currently offline (`bridge.is_some()`, `!connection.is_live()`)
    // must NOT fabricate demo Wrapped numbers.
    state.connection = crate::app::ConnectionState::Disconnected;
    state.open_wrapped_modal();
    assert!(state.wrapped_history.is_none());
    assert!(state.wrapped_error.is_some());

    // 06:00 day boundary, `at == 0` guard, untyped exclusion, and 24h turn cap.
    let history = WrappedHistory {
        threads: vec!["t1".into(), "t2".into()],
        models: vec![WrappedModel {
            name: "claude-opus-5-6".to_owned(),
            family: "claude".to_owned(),
        }],
        prompts: vec![
            // Zero timestamp must be ignored.
            WrappedPrompt { t: 0, at: 0, f: "claude".into(), m: Some(0), phone: None, untyped: None },
            // 2026-12-20 05:30 UTC belongs to 2026-12-19 under 06:00 boundary.
            WrappedPrompt {
                t: 0,
                at: 1_797_744_600_000,
                f: "claude".into(),
                m: Some(0),
                phone: None,
                untyped: None,
            },
            // Untyped prompt only -> must NOT contribute to busiest_day or model count.
            WrappedPrompt {
                t: 1,
                at: 1_797_840_000_000,
                f: "claude".into(),
                m: Some(0),
                phone: None,
                untyped: Some(1),
            },
        ],
        turns: vec![
            // Runaway 72-hour turn must be capped at 24h (86_400_000 ms).
            (0, 1_797_744_600_000, 1_797_744_600_000 + 3 * 86_400_000),
        ],
        settled: Vec::new(),
        tasks: Vec::new(),
        spend: None,
    };
    let summary = WrappedSummary::from_history_with_tz(&history, &jiff::tz::TimeZone::UTC);
    assert_eq!(summary.typed_prompts, 1);
    assert_eq!(summary.total_prompts, 1);
    assert_eq!(summary.busiest_day.as_ref().unwrap().0, "2026-12-19");
    assert_eq!(summary.busiest_day.as_ref().unwrap().1, 1);
    assert_eq!(summary.total_agent_ms, 86_400_000);
}

#[test]
fn tier3_focus_unsaved_work_folding_and_customization_protection() {
    let (mut state, _sent) = live();

    // 1. `is_any_text_input_focused()` covers pr_comment, issue_comment, workflow_defs, new_task.
    state.composer.focused = false;
    assert!(!state.is_any_text_input_focused());
    state.pr_comment.focused = true;
    assert!(state.is_any_text_input_focused());
    state.pr_comment.focused = false;
    state.issue_comment.focused = true;
    assert!(state.is_any_text_input_focused());
    state.issue_comment.focused = false;
    state.workflow_defs.editor.focused = true;
    assert!(state.is_any_text_input_focused());
    state.workflow_defs.editor.focused = false;

    // 2. `unsaved_work_items` includes pr_comment, issue_comment, and dirty workflow_defs.
    state.pr_comment = TextEdit::new("Draft PR comment");
    state.issue_comment = TextEdit::new("Draft issue comment");
    state.workflow_defs.selected_file = Some("new.ts".to_owned());
    state.workflow_defs.editor = TextEdit::new("export default {};");
    let items = state.unsaved_work_items(false);
    assert!(items.iter().any(|s| s.contains("pull request replies")));
    assert!(items.iter().any(|s| s.contains("issue comment")));
    assert!(items.iter().any(|s| s.contains("automation changes")));

    // 3. `select_folded_background_update_mask` skips commentary and async assistant messages.
    let slice = vec![
        TimelineItem::UserMessage {
            id: "u1".to_owned(),
            message_id: "mu1".to_owned(),
            text: "Start".to_owned(),
            attachments: Vec::new(),
            timestamp: "10:00".to_owned(),
            automation: None,
        },
        TimelineItem::AssistantMessage {
            id: "a0".to_owned(),
            message_id: "ma0".to_owned(),
            text: "Working on it.".to_owned(),
            streaming: false,
            timestamp: "10:01".to_owned(),
            meta: Some(Box::new(crate::protocol::AssistantMessageMeta {
                phase: Some("commentary".into()),
                delivery: None,
            })),
        },
        TimelineItem::Notice {
            id: "n1".to_owned(),
            title: "Background job finished".to_owned(),
            body: String::new(),
            is_error: false,
            is_subtle: false,
            source_kind: Some("background-job-complete".to_owned()),
            source_thread_id: None,
            source_environment_id: None,
        },
        TimelineItem::AssistantMessage {
            id: "a1".to_owned(),
            message_id: "ma1".to_owned(),
            text: "Still checking...".to_owned(),
            streaming: false,
            timestamp: "10:02".to_owned(),
            meta: None,
        },
        TimelineItem::Notice {
            id: "n2".to_owned(),
            title: "Background job 2 finished".to_owned(),
            body: String::new(),
            is_error: false,
            is_subtle: false,
            source_kind: Some("background-job-complete".to_owned()),
            source_thread_id: None,
            source_environment_id: None,
        },
        TimelineItem::AssistantMessage {
            id: "a2".to_owned(),
            message_id: "ma2".to_owned(),
            text: "Final answer".to_owned(),
            streaming: false,
            timestamp: "10:03".to_owned(),
            meta: None,
        },
    ];
    let mask = crate::ui::timeline::select_folded_background_update_mask(&slice);
    assert!(
        !mask.iter().any(|&v| v),
        "commentary message before first wake does not count as answered, so nothing folds"
    );

    // 4. Customization PROTECTED covers all new sensitive/access/secret UI keys.
    for key in [
        "wf-defs-panel",
        "wf-def-editor",
        "wf-def-save",
        "wf-def-delete",
        "sched-deliveries/task-1",
        "sched-delivery/del-1",
        "inspector-tools-card",
        "inspector-mcp/linear",
        "pr-comment-input",
        "pr-comment-send",
        "issue-comment-input",
        "issue-comment-send",
        "issue-toggle-state",
        "settings-host-db-reclaim-confirm",
    ] {
        assert!(
            crate::custom::protect::is_protected(key),
            "expected {key:?} to be protected from customization"
        );
    }
}

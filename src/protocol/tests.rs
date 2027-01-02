#![forbid(unsafe_code)]

use super::*;
use serde_json::{Value, json};

fn decode_timeline(raw: Value) -> Vec<TimelineItem> {
    let projection: ThreadProjection = serde_json::from_value(raw).expect("decode projection");
    extract_timeline(&projection)
}

fn turn_item(source_item_id: Option<&str>, item: Value) -> Value {
    match source_item_id {
        Some(id) => json!({ "sourceItemId": id, "item": item }),
        None => json!({ "item": item }),
    }
}

fn message_json(id: &str, role: &str, text: &str, updated_at: &str) -> Value {
    json!({
        "id": id,
        "role": role,
        "text": text,
        "updatedAt": updated_at,
    })
}

fn schedule_label(schedule: Value) -> String {
    ScheduledTaskSummary { schedule, ..Default::default() }.schedule_label()
}

#[test]
fn decodes_shell_snapshot_and_applies_patch() {
    let raw = json!({
        "snapshotSequence": 42,
        "projects": [{
            "id": "proj-1",
            "title": "t3code",
            "workspaceRoot": "/tmp/repo",
            "createdAt": "2026-12-18T00:00:00Z",
            "updatedAt": "2026-12-18T01:00:00Z"
        }],
        "threads": [{
            "id": "thr-1",
            "projectId": "proj-1",
            "title": "Initial title",
            "modelSelection": { "instanceId": "claude-code", "model": "claude-sonnet-4-6" },
            "status": "idle",
            "createdAt": "2026-12-18T00:00:00Z",
            "updatedAt": "2026-12-18T01:00:00Z"
        }],
        "archivedThreads": []
    });

    let mut snap: ShellSnapshot = serde_json::from_value(raw).expect("decode shell snapshot");
    assert_eq!(snap.snapshot_sequence, 42);
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.threads.len(), 1);
    assert!(!snap.threads[0].is_busy());

    snap.threads[0].apply_patch(&json!({
        "title": "Updated title",
        "status": "running",
        "branch": "feat/rune",
        "pinnedAt": "2026-12-18T02:00:00Z",
        "titleRegeneration": {
            "requestId": "cmd-regen-1",
            "startedAt": "2026-12-18T02:00:01Z"
        }
    }));
    assert_eq!(snap.threads[0].title, "Updated title");
    assert!(snap.threads[0].is_busy());
    assert!(snap.threads[0].is_pinned());
    assert!(snap.threads[0].is_regenerating_title());
    assert_eq!(snap.threads[0].branch.as_deref(), Some("feat/rune"));

    snap.threads[0].apply_patch(&json!({
        "titleRegeneration": null
    }));
    assert!(!snap.threads[0].is_regenerating_title());

    let outcome: LastThreadTitleRegeneration = serde_json::from_value(json!({
        "requestId": "cmd-regen-1",
        "status": "renamed",
        "completedAt": "2026-12-18T02:00:04Z"
    }))
    .expect("decode last title regeneration");
    assert_eq!((outcome.request_id.as_str(), outcome.status.as_str()), ("cmd-regen-1", "renamed"));
}

#[test]
fn truncate_title_seed_prefers_word_boundaries_and_handles_unicode() {
    assert_eq!(truncate_title_seed("  hello\n\tworld  ", 60), "hello world");
    assert_eq!(
        truncate_title_seed(
            "how to speed up CI? it is so slow? or, it is just spending time waiting?",
            60
        ),
        "how to speed up CI? it is so slow? or, it is just spending…"
    );
    assert_eq!(
        truncate_title_seed("Short https://example.com/very/long/path/without/any/spaces/here", 30),
        "Short https://example.com/ver…"
    );
    assert_eq!(truncate_title_seed("修复线程标题生成的问题测试一二三", 10), "修复线程标题生成的…");
    assert_eq!(truncate_title_seed("   ", 60), "");
}

#[test]
fn extracts_timeline_with_approvals_todos_and_fallbacks() {
    let timeline = decode_timeline(json!({
        "messages": [message_json("m-1", "user", "Hello from fallback", "2026-12-18T02:00:00Z")],
        "visibleTurnItems": [
            turn_item(Some("i-1"), json!({
                "id": "i-1",
                "type": "user_message",
                "status": "completed",
                "messageId": "m-1",
                "text": "",
                "updatedAt": "2026-12-18T02:00:00Z"
            })),
            turn_item(Some("i-2"), json!({
                "id": "i-2",
                "type": "approval_request",
                "status": "pending",
                "requestId": "req-1",
                "requestKind": "command",
                "prompt": "Run cargo test",
                "updatedAt": "2026-12-18T02:00:05Z"
            })),
            turn_item(Some("i-3"), json!({
                "id": "i-3",
                "type": "todo_list",
                "status": "in_progress",
                "steps": [
                    { "step": "Port sidebar", "status": "completed" },
                    { "step": "Port diff view", "status": "in_progress" }
                ],
                "updatedAt": "2026-12-18T02:00:06Z"
            })),
        ]
    }));

    assert_eq!(timeline.len(), 3);
    assert!(matches!(&timeline[0], TimelineItem::UserMessage { text, .. } if text == "Hello from fallback"));
    assert!(matches!(&timeline[1], TimelineItem::ApprovalRequest(req) if req.request_id == "req-1"));
    assert!(matches!(&timeline[2], TimelineItem::TodoList { steps, .. } if steps.len() == 2));
}

#[test]
fn enforces_session_scopes_and_redacts_secrets() {
    let full = AuthSessionState {
        authenticated: true,
        permissions: Some(vec![
            "orchestration:read".to_owned(),
            "orchestration:operate".to_owned(),
        ]),
        ..AuthSessionState::default()
    };
    assert!(full.grants_scope("orchestration:operate"));
    assert!(!full.grants_scope("access:write"));
    assert!(!full.grants_scope("terminal:operate"));

    let legacy = AuthSessionState {
        authenticated: true,
        scopes: Some(vec!["orchestration:operate".to_owned()]),
        ..AuthSessionState::default()
    };
    assert!(legacy.grants_scope("source-control:write"));
    assert!(!legacy.grants_scope("access:write"));

    assert_eq!(
        safe_external_url("https://example.com/keys"),
        Some("https://example.com/keys".to_owned())
    );
    assert_eq!(safe_external_url("javascript:alert(1)"), None);
    assert_eq!(safe_external_url("file:///etc/passwd"), None);

    for loopback in [
        "localhost",
        "LOCALHOST",
        "localhost.",
        "127.0.0.1",
        "127.0.1.2",
        "127.255.255.254",
        "::1",
        "[::1]",
        "::ffff:127.0.0.1",
        "[::ffff:127.0.0.1]",
    ] {
        assert!(is_loopback_host(loopback), "expected loopback: {loopback}");
    }
    for non_loopback in [
        "127.evil.com",
        "127.0.0.1.nip.io",
        "127.999.0.1",
        "localhost.evil.com",
        "localhost..",
        "[localhost]",
        "192.168.1.1",
        "10.0.0.1",
        "example.com",
        "",
    ] {
        assert!(!is_loopback_host(non_loopback), "must not be loopback: {non_loopback}");
    }

    let scrubbed = redact_sensitive_text(
        "WS failed at wss://host/ws?wsTicket=secret123&x=1 with Bearer eyJabc.def",
    );
    assert!(!scrubbed.contains("secret123"));
    assert!(!scrubbed.contains("eyJabc.def"));
    assert!(scrubbed.contains("wsTicket=[REDACTED]"));
    assert!(scrubbed.contains("Bearer [REDACTED]"));
}

#[test]
fn parses_v2_todo_text_dynamic_tools_and_cleans_t3_context_tokens() {
    const ATTACHED_ONLY: &str = "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]";

    let timeline = decode_timeline(json!({
        "id": "t-v2",
        "projectId": "p-1",
        "title": "V2 items",
        "visibleTurnItems": [
            turn_item(None, json!({
                "id": "todo-v2",
                "type": "todo_list",
                "steps": [
                    { "id": "s1", "text": "Run tests", "status": "completed" },
                    { "id": "s2", "text": "Build optimized release binary", "status": "running" }
                ]
            })),
            turn_item(None, json!({
                "id": "dt-read",
                "type": "dynamic_tool",
                "toolName": "read_file",
                "viewedImagePath": "/tmp/nightly-dark.png",
                "status": "completed"
            })),
        ]
    }));

    assert_eq!(timeline.len(), 2);
    assert!(matches!(
        &timeline[0],
        TimelineItem::TodoList { steps, .. }
            if steps.len() == 2
                && steps[0].step == "Run tests"
                && steps[1].step == "Build optimized release binary"
                && steps[1].status == "running"
    ));
    assert!(matches!(
        &timeline[1],
        TimelineItem::ToolCall {
            kind: ToolActivityKind::Read,
            viewed_image_path: Some(path),
            ..
        } if path == "/tmp/nightly-dark.png"
    ));

    for (input, expected) in [
        (
            "Why the mismatch? ![Screenshot 2026-01-15 at 10.02.09 AM@2x.png](t3-context://v1/image/image_1) ![Screenshot 2026-01-15 at 10.02.05 AM@2x.png](t3-context://v1/image/image_2)".to_owned(),
            "Why the mismatch?",
        ),
        (
            "Check [Terminal 1](t3-context://v1/terminal/term-1) and [docs](https://example.com)".to_owned(),
            "Check `Terminal 1` and [docs](https://example.com)",
        ),
        (ATTACHED_ONLY.to_owned(), ""),
        (format!("Ultrathink:\n{ATTACHED_ONLY}"), ""),
        (format!("![screenshot.png](t3-context://v1/image/img_1) {ATTACHED_ONLY}"), ""),
    ] {
        assert_eq!(clean_user_message_text(&input), expected);
    }
    assert_eq!(
        single_line_title("2 ideas i have:\n- daily update after r3 went to sleep\r\nand wake"),
        "2 ideas i have: - daily update after r3 went to sleep and wake"
    );

    let html_items = decode_timeline(json!({
        "id": "t-html",
        "projectId": "p-1",
        "title": "Artifact thread",
        "visibleTurnItems": [turn_item(None, json!({
            "id": "dt-html",
            "type": "dynamic_tool",
            "toolName": "t3-code.html_render",
            "status": "completed",
            "output": {
                "content": [{
                    "type": "text",
                    "text": "{\"htmlRender\":{\"attachmentId\":\"att-chart-1\",\"title\":\"Latency Breakdown\",\"height\":540}}"
                }]
            }
        }))]
    }));
    assert_eq!(html_items.len(), 1);
    assert!(matches!(
        &html_items[0],
        TimelineItem::HtmlArtifact {
            attachment_id,
            title,
            height,
            ..
        } if attachment_id == "att-chart-1"
            && title == "Latency Breakdown"
            && (*height - 540.0).abs() < 0.1
    ));

    let mut sel = ModelSelection::new("codex", "gpt-5.4");
    sel.set_option_value("reasoningEffort", json!("xhigh"));
    sel.set_option_value("fastMode", json!(true));
    assert_eq!(sel.option_str("reasoningEffort"), Some("xhigh"));
    assert_eq!(sel.option_bool("fastMode"), Some(true));
    let wire = sel.to_wire_json();
    let opts = wire["options"].as_array().expect("canonical options array");
    assert!(opts.iter().any(|e| e["id"] == "reasoningEffort" && e["value"] == "xhigh"));
    assert!(opts.iter().any(|e| e["id"] == "fastMode" && e["value"] == true));
}

#[test]
fn decodes_v2_wrapped_history_page_items() {
    let wrapped = |id: &str, kind: &str, msg_id: &str, created_at: &str| {
        json!({
            "visibility": "local",
            "sourceThreadId": "thr-1",
            "sourceItemId": id,
            "item": {
                "id": id,
                "type": kind,
                "runId": "run-old-1",
                "messageId": msg_id,
                "createdAt": created_at,
            }
        })
    };
    let page: ThreadHistoryPage = serde_json::from_value(json!({
        "items": [
            wrapped("ti-u-1", "user_message", "m-old-1", "2026-12-18T10:00:00Z"),
            wrapped("ti-a-1", "assistant_message", "m-old-2", "2026-12-18T10:00:05Z"),
        ],
        "messages": [
            message_json("m-old-1", "user", "Earlier prompt from V2 page", "2026-12-18T10:00:00Z"),
            message_json("m-old-2", "assistant", "Earlier reply from V2 page", "2026-12-18T10:00:05Z"),
        ],
        "nextCursor": "cur-2",
        "hasMore": true
    }))
    .expect("decode V2 history page");

    let (items, run_ids) = extract_history_page_items(&page);
    assert_eq!(items.len(), 2, "must unwrap OrchestrationV2ProjectedTurnItem.item");
    assert!(matches!(
        &items[0],
        TimelineItem::UserMessage { id, text, .. }
            if id == "ti-u-1" && text == "Earlier prompt from V2 page"
    ));
    assert!(matches!(
        &items[1],
        TimelineItem::AssistantMessage { id, text, .. }
            if id == "ti-a-1" && text == "Earlier reply from V2 page"
    ));
    assert_eq!(run_ids.get("ti-u-1").map(String::as_str), Some("run-old-1"));
    assert_eq!(run_ids.get("ti-a-1").map(String::as_str), Some("run-old-1"));
}

#[test]
fn checkpoint_counts_files_the_server_left_out() {
    let count = |item: Value| match TimelineItem::from_turn_item_value(&item, &[]) {
        Some(TimelineItem::Checkpoint { files_count, .. }) => files_count,
        other => panic!("expected a checkpoint, got {other:?}"),
    };
    assert_eq!(
        count(json!({
            "id": "cp-item",
            "type": "checkpoint",
            "checkpointId": "cp-1",
            "files": [],
            "filesOmitted": true,
            "filesTotal": { "count": 4, "additions": 20, "deletions": 3 }
        })),
        4
    );
    assert_eq!(
        count(json!({ "id": "cp-item", "type": "checkpoint", "files": [{ "path": "a.rs" }] })),
        1
    );
    assert_eq!(count(json!({ "id": "cp-item", "type": "checkpoint", "files": [] })), 0);
}

#[test]
fn schedules_read_as_sentences() {
    let every = |mins: u64| schedule_label(json!({ "type": "interval", "everyMs": mins * 60_000 }));
    assert_eq!(every(1), "Every minute");
    assert_eq!(every(45), "Every 45 minutes");
    assert_eq!(every(60), "Every hour");
    assert_eq!(every(120), "Every 2 hours");
    assert_eq!(every(1440), "Every day");
    assert_eq!(every(4320), "Every 3 days");
    assert_eq!(
        schedule_label(json!({ "type": "fixed_time", "timeOfDay": "09:00" })),
        "Daily at 09:00"
    );
    assert_eq!(schedule_label(json!({ "type": "once" })), "Once");
}

#[test]
fn a_fixed_time_names_the_days_it_runs_on() {
    let on = |days: Value| {
        schedule_label(json!({ "type": "fixed_time", "timeOfDay": "09:00", "weekdays": days }))
    };
    assert_eq!(on(json!([0])), "Sun at 09:00", "0 is Sunday");
    assert_eq!(on(json!([1])), "Mon at 09:00");
    assert_eq!(on(json!([6])), "Sat at 09:00");
    assert_eq!(on(json!([5, 1, 3])), "Mon, Wed, Fri at 09:00");
    assert_eq!(on(json!([1, 2, 3, 4, 5])), "Weekdays at 09:00");
    assert_eq!(on(json!([0, 1, 2, 3, 4, 5, 6])), "Daily at 09:00");
    assert_eq!(on(json!([])), "Daily at 09:00");
    assert_eq!(on(json!(null)), "Daily at 09:00");
}

#[test]
fn a_merge_is_only_merged_when_the_host_says_so() {
    let of = |summary: Value| {
        MergeOutcome::of(serde_json::from_value::<PullRequestActionSummary>(summary).ok().as_ref())
    };
    assert_eq!(of(json!({ "state": "merged" })), MergeOutcome::Merged);
    assert_eq!(of(json!({ "state": "open" })), MergeOutcome::Requested);
    assert_eq!(of(json!({ "state": "closed" })), MergeOutcome::Requested);
    assert_eq!(of(json!({ "state": "open", "autoMergeEnabled": true })), MergeOutcome::AutoMerge);
    let queued = json!({ "state": "open", "mergeQueue": { "state": "queued", "position": 3 } });
    assert_eq!(of(queued), MergeOutcome::Queued(Some(3)));
    assert_eq!(MergeOutcome::of(None), MergeOutcome::Requested, "a server can answer nothing");

    assert_eq!(MergeOutcome::Merged.notice(7), "Merged PR #7");
    for asked in
        [MergeOutcome::Requested, MergeOutcome::AutoMerge, MergeOutcome::Queued(Some(3))]
    {
        assert!(asked.notice(7).starts_with("Merge requested"), "{}", asked.notice(7));
    }
}

#[test]
fn checks_that_wait_for_someone_are_no_success() {
    for name in ["action-required", "action_required", "ACTION_REQUIRED"] {
        assert_eq!(CheckOutcome::of(name), CheckOutcome::ActionRequired);
        assert!(CheckOutcome::of(name).needs_attention());
    }
    assert!(CheckOutcome::of("failure").needs_attention());
    for fine in ["success", "pending", "skipped", "neutral"] {
        assert!(!CheckOutcome::of(fine).needs_attention(), "{fine}");
    }
}

#[test]
fn a_workflow_question_keeps_everything_it_was_asked_with() {
    let question = |request: Value| WorkflowQuestion {
        run_id: "run-1".to_owned(),
        name: "deploy".to_owned(),
        request,
    };
    let ask = question(json!({
        "title": "Deploy?",
        "choices": ["Deploy", "Reject"],
        "choiceDetails": [
            { "value": "Reject", "description": "Stops the run", "requireReason": true },
        ],
        "data": { "body": "All checks passed." },
        "links": [{ "label": "Log", "url": "https://ci.example.com/1" }],
    }))
    .ask();
    assert_eq!(ask.title, "Deploy?");
    assert_eq!(ask.body.as_deref(), Some("All checks passed."));
    assert_eq!(ask.links, [("Log".to_owned(), "https://ci.example.com/1".to_owned())]);
    let choices: Vec<_> = ask
        .choices
        .iter()
        .map(|c| (c.value.as_str(), c.description.as_deref(), c.require_reason))
        .collect();
    assert_eq!(choices, [("Deploy", None, false), ("Reject", Some("Stops the run"), true)]);

    let bare = question(json!({ "title": "Go on?", "choices": ["Yes"] })).ask();
    assert_eq!((bare.body, bare.links.len(), bare.choices.len()), (None, 0, 1));
}

#[test]
fn a_day_and_time_is_in_the_given_time_zone() {
    let noon = parse_iso8601_utc_secs("2026-12-31T12:05:00Z").expect("a time");
    assert_eq!(super::format::format_day_and_time_at(noon, 0), "Dec 31, 12:05 PM");
    assert_eq!(super::format::format_day_and_time_at(noon, 12 * 3600), "Jan 1, 12:05 AM");
    assert_eq!(super::format::format_day_and_time_at(noon, -5 * 3600), "Dec 31, 7:05 AM");
}

#[test]
fn time_left_shows_the_two_largest_units() {
    let left = super::format::time_left;
    assert_eq!(left(0), None);
    assert_eq!(left(1).as_deref(), Some("1m"));
    assert_eq!(left(3_600).as_deref(), Some("1h"));
    assert_eq!(left(9_400).as_deref(), Some("2h 37m"));
    assert_eq!(left(86_400).as_deref(), Some("1d"));
    assert_eq!(left(86_400 * 3 + 4 * 3_600).as_deref(), Some("3d 4h"));
}

#[test]
fn redact_sensitive_text_covers_headers_query_json_and_raw_jwts_case_insensitively() {
    let raw = concat!(
        "authorization: bearer tok-upper-1 ",
        "Authorization: Basic dXNlcjpwYXNz ",
        "Authorization: DPoP dpop-sig-2 ",
        "https://host/pair?TOKEN=q1&Code=p2 ",
        r#"{"accessToken":"json-secret-3","secret":"s4"} "#,
        "http://192.0.2.10:3773/api/assets/eyJ2ZXJzaW9uIjoxfQ.assetSig99/report.html ",
        "http://192.0.2.10:3773/api/attachments/upload/eyJ2ZXJzaW9uIjoxfQ.uploadSig88 ",
        "eyJhbGciOiJFUzI1NiJ9.payload12345.signature67890"
    );
    let clean = redact_sensitive_text(raw);
    for secret in [
        "tok-upper-1",
        "dXNlcjpwYXNz",
        "dpop-sig-2",
        "q1",
        "p2",
        "json-secret-3",
        "s4",
        "eyJ2ZXJzaW9uIjoxfQ",
        "assetSig99",
        "uploadSig88",
        "eyJhbGciOiJFUzI1NiJ9",
        "payload12345",
        "signature67890",
    ] {
        assert!(!clean.contains(secret), "secret leaked: {secret} in {clean}");
    }
    assert!(clean.contains("/api/assets/[REDACTED]/report.html"), "{clean}");
    assert!(clean.contains("/api/attachments/upload/[REDACTED]"), "{clean}");
    assert!(clean.contains("bearer [REDACTED]"), "{clean}");
    assert!(clean.contains("Basic [REDACTED]"), "{clean}");
    assert!(clean.contains("DPoP [REDACTED]"), "{clean}");
}

#[test]
fn redact_sensitive_text_covers_bare_provider_tokens_and_private_key_blocks() {
    let gh = concat!("gh", "p_0123456789abcdefABCDEF0123456789");
    let gh_pat = concat!("github_", "pat_11AAABBBCCC222333444555");
    let ant = concat!("sk-", "ant-api03-abcdefghijklmno12345");
    let oai = concat!("sk-", "proj-1234567890abcdefABCDEF");
    let aws = concat!("AK", "IAIOSFODNN7EXAMPLE");
    let slack = concat!("xox", "b-1234567890-abcdef12345");
    let goog = concat!("AI", "zaSyA1234567890abcdefGHIJKLMN012345");
    let ts = concat!("ts", "key-auth-k12345CNTRL-abcdef");
    let stripe = concat!("sk_", "live_1234567890abcdefABCDEF");
    let stripe_test = concat!("sk_", "test_99998888777766665555");
    let pem = concat!(
        "-----BEGIN ",
        "EC PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEG\n-----END ",
        "EC PRIVATE KEY-----"
    );
    let raw = format!(
        "gh={gh} pat={gh_pat} ant={ant} oai={oai} aws={aws} slack={slack} goog={goog} ts={ts} stripe={stripe} st={stripe_test} secret={pem}"
    );
    let clean = redact_sensitive_text(&raw);
    for secret in [
        "0123456789abcdefABCDEF0123456789",
        "11AAABBBCCC222333444555",
        "abcdefghijklmno12345",
        "1234567890abcdefABCDEF",
        "99998888777766665555",
        "IOSFODNN7EXAMPLE",
        "abcdef12345",
        "SyA1234567890abcdefGHIJKLMN012345",
        "k12345CNTRL-abcdef",
        "MIGHAgEAMBMGByqGSM49AgEG",
    ] {
        assert!(!clean.contains(secret), "bare secret leaked: {secret} in {clean}");
    }
}

#[test]
fn socket_frame_assembler_borrows_unsplit_and_drops_capacity_on_reset_or_overflow() {
    use std::borrow::Cow;

    let mut asm = SocketFrameAssembler::default();
    let single = r#"{"_tag":"Exit","requestId":"1"}"#;
    let out = asm.push_frame(single).expect("single frame");
    assert!(matches!(out, Cow::Borrowed(_)), "unsplit frame must borrow zero-copy");
    assert_eq!(out.as_ref(), single);

    // Split frame reassembles as Owned.
    assert!(asm.push_frame("\u{001e}{\"a\":").is_none());
    let joined = asm.push_frame("123}").expect("split frame");
    assert!(matches!(joined, Cow::Owned(_)));
    assert_eq!(joined.as_ref(), r#"{"a":123}"#);

    // Subsequent single frame borrows again after buffer is taken.
    let again = asm.push_frame("{\"ok\":true}").expect("second single frame");
    assert!(matches!(again, Cow::Borrowed(_)));

    // Reset clears partial state cleanly.
    assert!(asm.push_frame("\u{001e}partial").is_none());
    asm.reset();
    let after_reset = asm.push_frame("{\"clean\":1}").expect("after reset");
    assert!(matches!(after_reset, Cow::Borrowed(_)));
    assert_eq!(after_reset.as_ref(), r#"{"clean":1}"#);

    // Overflow drops accumulated buffer and ignores remainder until next unprefixed frame.
    let big_part = format!("\u{001e}{}", "x".repeat(MAX_ASSEMBLED_WS_FRAME_BYTES / 2 + 16));
    assert!(asm.push_frame(&big_part).is_none());
    assert!(asm.push_frame(&big_part).is_none());
    assert!(asm.push_frame("tail").is_none(), "overflowed message must be discarded");
    let recovered = asm.push_frame("{\"after_overflow\":true}").expect("recovered");
    assert!(matches!(recovered, Cow::Borrowed(_)));
}

#[test]
fn streaming_canonical_json_digest_matches_reference_utf16_fnv1a() {
    fn reference_canonical(v: &Value) -> String {
        match v {
            Value::Array(items) => {
                let parts: Vec<String> = items.iter().map(reference_canonical).collect();
                format!("[{}]", parts.join(","))
            }
            Value::Object(map) => {
                let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
                keys.sort_unstable();
                let parts: Vec<String> = keys
                    .into_iter()
                    .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), reference_canonical(&map[k])))
                    .collect();
                format!("{{{}}}", parts.join(","))
            }
            _ => serde_json::to_string(v).unwrap(),
        }
    }
    fn reference_digest(v: &Value) -> String {
        let canonical = reference_canonical(v);
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for unit in canonical.encode_utf16() {
            for b in unit.to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        format!("{h:016x}")
    }

    let a = json!({
        "z": [true, false, null, -42, 3.5],
        "a": "quote\"slash\\ctrl\x00\x08\x0c\n\r\t\x1f",
        "unicode": "café 日本語 🚀🧪",
        "nested": { "b": 2, "a": 1 }
    });
    let b = json!({
        "nested": { "a": 1, "b": 2 },
        "unicode": "café 日本語 🚀🧪",
        "a": "quote\"slash\\ctrl\x00\x08\x0c\n\r\t\x1f",
        "z": [true, false, null, -42, 3.5]
    });
    assert_eq!(canonical_json_digest(&a), reference_digest(&a));
    assert_eq!(canonical_json_digest(&a), canonical_json_digest(&b));

    let cfg = json!({
        "cwd": "/tmp",
        "providers": [{ "provider": "codex", "enabled": true, "checkedAt": "2026-01-01T00:00:00Z" }],
        "keybindings": [],
        "serverTime": 1_700_000_000_000u64,
        "hostPressure": { "memory": "high" }
    });
    let cfg_same = json!({
        "cwd": "/tmp",
        "providers": [{ "enabled": true, "provider": "codex" }],
        "keybindings": []
    });
    assert_eq!(
        server_config_snapshot_digest(&cfg),
        server_config_snapshot_digest(&cfg_same),
    );
}

#[test]
fn automation_prompts_are_detected_from_scheduled_task_id_and_legacy_headers() {
    // 1. Direct `scheduledTaskId` on a `user_message` turn item.
    let direct = TimelineItem::from_turn_item_value(
        &json!({
            "id": "it-auto-1",
            "type": "user_message",
            "messageId": "m-auto-1",
            "text": "Run the 12-hour check\n\nClose duplicates.",
            "scheduledTaskId": "task-nightly"
        }),
        &[],
    )
    .expect("automation user_message");
    match direct {
        TimelineItem::UserMessage {
            text, automation, ..
        } => {
            assert_eq!(text, "Run the 12-hour check\n\nClose duplicates.");
            assert_eq!(
                automation.as_deref(),
                Some(&AutomationPrompt {
                    scheduled_task_id: Some("task-nightly".to_owned()),
                })
            );
        }
        other => panic!("expected UserMessage, got {other:?}"),
    }

    // 2. `scheduledTaskId` carried only on the paired `ConversationMessage`.
    let msg = ConversationMessage {
        id: "m-auto-2".to_owned(),
        role: "user".to_owned(),
        text: "Audit alerts".to_owned(),
        scheduled_task_id: Some("task-alerts".to_owned()),
        ..ConversationMessage::default()
    };
    let from_msg = TimelineItem::from_turn_item_value(
        &json!({
            "id": "it-auto-2",
            "type": "user_message",
            "messageId": "m-auto-2"
        }),
        &[msg],
    )
    .expect("automation from paired message");
    assert!(matches!(
        from_msg,
        TimelineItem::UserMessage {
            ref text,
            automation: Some(ref auto),
            ..
        } if text == "Audit alerts" && auto.scheduled_task_id.as_deref() == Some("task-alerts")
    ));

    // 3. Legacy prefix + legacy `scheduled-task-message:` id strips prefix and extracts task id.
    let legacy_id = TimelineItem::from_turn_item_value(
        &json!({
            "id": "it-legacy",
            "type": "user_message",
            "messageId": "scheduled-task-message:task-42:1700000000:scheduled",
            "text": "[Triggered by schedule task: [prod] Nightly]\r\n\r\nCheck Grafana."
        }),
        &[],
    )
    .expect("legacy automation message");
    assert!(matches!(
        legacy_id,
        TimelineItem::UserMessage {
            ref text,
            automation: Some(ref auto),
            ..
        } if text == "Check Grafana." && auto.scheduled_task_id.as_deref() == Some("task-42")
    ));

    // 4. Legacy prefix with `createdBy: "agent"` (no legacy id) strips prefix and folds without id.
    let legacy_agent = TimelineItem::from_turn_item_value(
        &json!({
            "id": "it-legacy-agent",
            "type": "user_message",
            "messageId": "m-legacy-agent",
            "createdBy": "agent",
            "text": "[Triggered by schedule task: Daily]\n\nCheck logs."
        }),
        &[],
    )
    .expect("legacy agent automation message");
    assert!(matches!(
        legacy_agent,
        TimelineItem::UserMessage {
            ref text,
            automation: Some(ref auto),
            ..
        } if text == "Check logs." && auto.scheduled_task_id.is_none()
    ));

    // 5. A normal person typing a bracketed prefix is NOT folded as an automation.
    let manual = TimelineItem::from_turn_item_value(
        &json!({
            "id": "it-manual",
            "type": "user_message",
            "messageId": "m-manual",
            "createdBy": "user",
            "text": "[Triggered by schedule task: Fake]\n\nJust quoting it."
        }),
        &[],
    )
    .expect("manual user message");
    assert!(matches!(
        manual,
        TimelineItem::UserMessage {
            ref text,
            automation: None,
            ..
        } if text == "[Triggered by schedule task: Fake]\n\nJust quoting it."
    ));
}

#[test]
fn relative_time_phrase_and_indefinite_snooze_match_upstream() {
    let now = parse_iso8601_utc_secs("2027-01-02T12:00:00Z").unwrap();

    assert_eq!(
        format_relative_time_phrase_at("2027-01-02T11:59:30Z", now).as_deref(),
        Some("just now")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-02T12:05:00Z", now).as_deref(),
        Some("just now")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-02T11:59:00Z", now).as_deref(),
        Some("1m ago")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-02T11:01:00Z", now).as_deref(),
        Some("59m ago")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-02T11:00:00Z", now).as_deref(),
        Some("1h ago")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-01T13:00:00Z", now).as_deref(),
        Some("23h ago")
    );
    assert_eq!(
        format_relative_time_phrase_at("2027-01-01T12:00:00Z", now).as_deref(),
        Some("1d ago")
    );
    assert_eq!(
        format_relative_time_phrase_at("2026-12-19T12:00:00Z", now).as_deref(),
        Some("14d ago")
    );
    assert_eq!(format_relative_time_phrase_at("not-a-timestamp", now), None);

    assert!(is_indefinite_snooze(INDEFINITE_SNOOZE_UNTIL));
    assert!(!is_indefinite_snooze("2027-01-02T14:00:00Z"));
    assert!(!is_indefinite_snooze("not-a-timestamp"));
    assert_eq!(format_snooze_wake_label_at(INDEFINITE_SNOOZE_UNTIL, now), "∞");
    assert_eq!(format_snooze_wake_label_at("2027-01-02T14:00:00Z", now), "2h");
}

#[test]
fn remote_open_url_and_ssh_command_builders_match_upstream() {
    assert_eq!(
        build_remote_open_url("vscode", "sol", None, "/work/project", false).as_deref(),
        Some("vscode://vscode-remote/ssh-remote+sol/work/project?windowId=_blank")
    );
    assert_eq!(
        build_remote_open_url("cursor", "server", Some("admin-user"), "/tmp/my file.md", true)
            .as_deref(),
        Some("cursor://vscode-remote/ssh-remote+admin-user%40server/tmp/my%20file.md:1:1")
    );
    // Destinations containing `+` fall back to VS Code's hex-encoded JSON authority.
    let plus_url =
        build_remote_open_url("vscode", "box.ts.net", Some("dev+ops"), "/srv/app", false).unwrap();
    assert!(plus_url.starts_with("vscode://vscode-remote/ssh-remote+7b"));
    assert!(plus_url.ends_with("/srv/app?windowId=_blank"));

    assert_eq!(
        build_remote_open_url("zed", "workstation.ts.net", Some("alice"), "/Users/alice/r3", false)
            .as_deref(),
        Some("zed://ssh/alice@workstation.ts.net/Users/alice/r3")
    );
    assert_eq!(
        build_remote_open_url("zed", "winbox", None, r"C:\Users\dev\repo", false).as_deref(),
        Some("zed://ssh/winbox/Users/dev/repo")
    );
    assert_eq!(
        build_remote_open_url("zed", "box:2222", None, "/tmp/repo", false),
        None
    );

    let jb = build_remote_open_url(
        "rustrover",
        "workstation.local",
        Some("alice"),
        "/Users/alice/r3",
        false,
    )
    .unwrap();
    assert_eq!(
        jb,
        "jetbrains://gateway/ssh/environment?h=workstation.local&launchIde=true&ideHint=RR&projectHint=%2FUsers%2Falice%2Fr3&u=alice"
    );

    assert_eq!(build_remote_open_url("file-manager", "sol", None, "/tmp", false), None);
    assert_eq!(build_remote_open_url("antigravity", "sol", None, "/tmp", false), None);

    // Safe validator rejects non-editor schemes, embedded credentials, Zed ports, and missing JetBrains host.
    for bad in [
        "https://example.com/repo",
        "javascript:alert(1)",
        "vscode://user:pass@vscode-remote/ssh-remote+sol/tmp",
        "zed://ssh/sol:2222/tmp",
        "jetbrains://gateway/ssh/environment?launchIde=true",
        "cursor://file/tmp/a.rs",
    ] {
        assert_eq!(safe_remote_editor_url(bad), None, "must reject {bad}");
    }

    assert_eq!(
        build_ssh_cd_command("workstation.local", Some("alice"), None, "/Users/alice/r3").as_deref(),
        Some("ssh -t -- alice@workstation.local 'cd -- /Users/alice/r3 && exec \"${SHELL:-/bin/sh}\" -l'")
    );
    assert_eq!(
        build_ssh_cd_command("studio", Some("alice"), Some(2222), "/Users/alice/it's a repo")
            .as_deref(),
        Some(
            r#"ssh -p 2222 -t -- alice@studio 'cd -- '\''/Users/alice/it'\''\'\'''\''s a repo'\'' && exec "${SHELL:-/bin/sh}" -l'"#
        )
    );
    assert_eq!(build_ssh_cd_command("-oProxyCommand=evil", None, None, "/tmp"), None);

    let snap: ServerConfigSnapshot = serde_json::from_value(serde_json::json!({
        "availableEditors": ["file-manager"],
        "remoteOpenTargets": [
            { "kind": "tailscale", "host": "workstation.tailnet.ts.net", "username": "alice" },
            { "kind": "mdns", "host": "Build-Studio.local" }
        ]
    }))
    .expect("deserialize ServerConfigSnapshot with remoteOpenTargets");
    assert_eq!(
        snap.remote_open_targets,
        Some(vec![
            RemoteOpenTarget {
                kind: "tailscale".to_owned(),
                host: "workstation.tailnet.ts.net".to_owned(),
                username: Some("alice".to_owned()),
            },
            RemoteOpenTarget {
                kind: "mdns".to_owned(),
                host: "Build-Studio.local".to_owned(),
                username: None,
            },
        ])
    );
}

#[test]
fn scheduled_task_suppresses_hub_thread_row_matches_r3_hub_feeders_only() {
    let task = |prompt: &str, gate: Option<&str>| ScheduledTaskSummary {
        id: "task-1".to_owned(),
        title: "Test task".to_owned(),
        prompt: prompt.to_owned(),
        gate_script: gate.map(str::to_owned),
        enabled: true,
        ..ScheduledTaskSummary::default()
    };

    // Standard fenced ```r3-hub / ~~~r3-hub and explicit keep_thread_row:false tasks suppress.
    assert!(
        task(
            "Poll repos.\n```r3-hub\n{\"title\":\"PR ready\",\"keep_thread_row\":false}\n```\nIf empty reply No new Hub events.",
            None
        )
        .suppresses_hub_thread_row()
    );
    assert!(task("Emit ~~~R3-HUB block when alerts fire.", None).suppresses_hub_thread_row());
    assert!(
        task("Emit JSON events with \"keep_thread_row\": false.", None)
            .suppresses_hub_thread_row()
    );
    assert!(
        task("Emit JSON events with \"suppressThread\": true.", None)
            .suppresses_hub_thread_row()
    );
    assert!(
        task("Run check.", Some("/usr/local/bin/r3 hub push --title 'Deploy ok'"))
            .suppresses_hub_thread_row()
    );
    assert!(task("Run `r3 hub resolve gh:acme/api#1` when merged.", None).suppresses_hub_thread_row());

    // Explicit opt-ins keep the thread row in Hub.
    assert!(
        !task(
            "Emit:\n```r3-hub\n{\"title\":\"Deploy\",\"keep_thread_row\": true}\n```",
            None
        )
        .suppresses_hub_thread_row()
    );
    assert!(
        !task(
            "Emit:\n```r3-hub\n{\"title\":\"Deploy\",\"keepThreadRow\":true}\n```",
            None
        )
        .suppresses_hub_thread_row()
    );
    assert!(
        !task(
            "Emit:\n```r3-hub\n{\"title\":\"Deploy\",\"suppress_thread\": false}\n```",
            None
        )
        .suppresses_hub_thread_row()
    );
    assert!(
        !task("Run `r3 hub push --keep-thread-row --title 'Note'`", None)
            .suppresses_hub_thread_row()
    );
    assert!(
        !task("Check.", Some("r3 hub push --keep-thread-row --title 'Note'"))
            .suppresses_hub_thread_row()
    );

    // Non-Hub monitoring/coding automations must NEVER be suppressed.
    assert!(
        !task("Run the 12-hour Metis performance, anomaly, and regression check from Grafana.", None)
            .suppresses_hub_thread_row()
    );
    assert!(
        !task("Audit src/hub_events.rs and check the r3-hub parser for edge cases.", None)
            .suppresses_hub_thread_row()
    );
    assert!(!task("Run `r3 hub guide` and summarize the docs.", None).suppresses_hub_thread_row());
    assert!(!task("Run `foo-r3 hub push` in the mock harness.", None).suppresses_hub_thread_row());
}

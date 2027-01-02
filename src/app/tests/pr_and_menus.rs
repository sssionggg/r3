#![forbid(unsafe_code)]

//! End-to-end headless tests for multi-field secret requests, left rail divider, native OS pop-up
//! menus, tracked-only PR/Issues project filtering, PR Up/Down navigation & calm ordering,
//! unlinked-thread PR isolation, and draft hero searchable `#PR` base-branch selection.

use std::collections::BTreeMap;

use rune::{Key, KeyEvent, TextEdit};

use super::harness::{
    click, commands, forget, live, mount_sized, pick_popup, popup_direct_item_ids, popup_has_item,
    popup_submenu, press, rect_of, runtime, says, settle, shows, test_pr, test_pr_link,
    test_thread,
};
use super::*;
use crate::client::{ClientCommand, ClientEvent, RuntimeKey, SecretRequestAnswer};
use crate::protocol::{
    IssueEntry, ProjectShell, PullRequestListResult, PullRequestStackMembership,
    ThreadPullRequestLink, ThreadPullRequestSnapshot, TimelineItem, VcsPrSummary, VcsRef,
    VcsStatus,
};
use crate::storage::PrSortOrder;

fn type_into_focused(rt: &mut Runtime<AppState>, s: &str) {
    for ch in s.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(rt);
}

#[test]
fn multi_field_secret_request_parses_submits_values_and_maps_error_codes() {
    let parsed = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "secret_request",
            "id": "sec-analytics",
            "status": "pending",
            "title": "Analytics DB credentials",
            "reason": "Read staging records for benchmark replay.",
            "delivery": "file",
            "fields": [
                { "name": "user", "label": "Username", "placeholder": "default", "secret": false },
                { "name": "password", "label": "Password", "secret": true },
                { "name": "database", "label": "Database", "secret": false, "optional": true }
            ]
        }),
        &[],
    )
    .expect("secret_request parses");

    match &parsed {
        TimelineItem::SecretRequest(req) => {
            let fields = &req.fields;
            assert_eq!(fields.len(), 3);
            assert_eq!(fields[0].name, "user");
            assert!(!fields[0].secret);
            assert!(!fields[0].optional);
            assert_eq!(fields[1].name, "password");
            assert!(fields[1].secret);
            assert_eq!(fields[2].name, "database");
            assert!(fields[2].optional);
        }
        other => panic!("expected SecretRequest, got {other:?}"),
    }

    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    state.timelines.insert(tid.clone(), vec![parsed]);
    let mut rt = runtime(state);
    forget(&sent);

    assert!(shows(&rt, "secret-field-input/sec-analytics/user"));
    assert!(shows(&rt, "secret-field-input/sec-analytics/password"));
    assert!(shows(&rt, "secret-field-input/sec-analytics/database"));
    assert!(says(&rt, "Save securely"));
    assert!(
        rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("(optional)")),
        "optional field without '(optional)' in its label should render the optional tag"
    );

    let key = RuntimeKey {
        thread_id: tid.clone(),
        request_id: "sec-analytics".to_owned(),
    };

    // Missing required field keeps `Save securely` disabled and direct submission explains why.
    rt.update(|s, _| {
        s.secret_field_inputs.insert(
            ("sec-analytics".to_owned(), "user".to_owned()),
            TextEdit::new("default"),
        );
    });
    settle(&mut rt);
    assert!(!rt.state.can_submit_secret_request(&key));
    click(&mut rt, "secret-save/sec-analytics");
    assert!(
        commands(&sent).is_empty(),
        "disabled Save securely button must not submit while required password is empty"
    );
    rt.update(|s, _| s.submit_secret_request(key.clone()));
    settle(&mut rt);
    assert!(
        rt.state
            .error_banner
            .as_deref()
            .is_some_and(|msg| msg.contains("Password")),
        "missing required password must explain which field is missing: {:?}",
        rt.state.error_banner
    );
    assert!(commands(&sent).is_empty());

    // Filling required fields (leaving optional `database` empty) enables Save and sends `values`
    // map omitting the empty optional field.
    rt.update(|s, _| {
        s.secret_field_inputs.insert(
            ("sec-analytics".to_owned(), "password".to_owned()),
            TextEdit::new("s3cr3t"),
        );
    });
    settle(&mut rt);
    assert!(rt.state.can_submit_secret_request(&key));
    click(&mut rt, "secret-save/sec-analytics");

    let mut expected = BTreeMap::new();
    expected.insert("user".to_owned(), "default".to_owned());
    expected.insert("password".to_owned(), "s3cr3t".to_owned());
    assert!(
        commands(&sent).iter().any(|cmd| matches!(
            cmd,
            ClientCommand::AnswerSecretRequest { key: k, answer: SecretRequestAnswer::Fields(vals) }
                if k == &key && vals == &expected
        )),
        "must submit SecretRequestAnswer::Fields omitting empty optional field"
    );

    // Raw server reason code `fields_mismatch` maps to plain human copy and keeps inputs for retry.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished {
            key: key.clone(),
            result: Err("fields_mismatch".to_owned()),
        });
    });
    settle(&mut rt);
    let err = rt.state.error_banner.as_deref().unwrap_or_default();
    assert!(
        err.contains("different fields") && !err.contains("fields_mismatch"),
        "raw error code must be translated to human explanation: {err:?}"
    );
    assert!(
        rt.state
            .secret_field_inputs
            .contains_key(&("sec-analytics".to_owned(), "password".to_owned())),
        "failed submission must keep typed fields for retry"
    );

    // Re-submit and succeed -> wipes field buffers and marks saved.
    click(&mut rt, "secret-save/sec-analytics");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished {
            key: key.clone(),
            result: Ok(()),
        });
    });
    settle(&mut rt);
    assert!(rt.state.error_banner.is_none());
    assert!(
        !rt.state
            .secret_field_inputs
            .keys()
            .any(|(rid, _)| rid == "sec-analytics"),
        "successful submission must wipe secret field buffers"
    );
    assert!(matches!(
        &rt.state.timelines[&tid][0],
        TimelineItem::SecretRequest(req) if req.status == "saved"
    ));
}

#[test]
fn multi_field_secret_request_interactive_focus_reveal_paste_and_escape_safety() {
    let raw_item = serde_json::json!({
        "type": "secret_request",
        "id": "sec-replay",
        "status": "waiting",
        "secretStatus": "pending",
        "label": "Logins for staging replay",
        "reason": "Analytics DB: read recent sample events from staging.events (read only).",
        "delivery": "file",
        "fields": [
            { "name": "db_user", "label": "Database user", "placeholder": "read-only user name", "secret": false },
            { "name": "db_password", "label": "Database password", "secret": true },
            { "name": "api_url", "label": "Staging API URL (optional)", "placeholder": "https://...", "secret": true, "optional": true }
        ]
    });
    let parsed = TimelineItem::from_turn_item_value(&raw_item, &[]).expect("secret_request parses");

    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("active thread");
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == tid) {
        t.status = "running".to_owned();
    }
    state.timelines.insert(
        tid.clone(),
        vec![
            TimelineItem::UserMessage {
                id: "u1".to_owned(),
                message_id: "u1".to_owned(),
                text: "run replay".to_owned(),
                attachments: vec![],
                timestamp: String::new(),
                automation: None,
            },
            parsed,
        ],
    );
    let mut rt = runtime(state);
    forget(&sent);

    // All three fields render with distinct stacked non-overlapping bounding boxes.
    let r0 = rect_of(&rt, "secret-field-input/sec-replay/db_user").expect("field 0 rect");
    let r1 =
        rect_of(&rt, "secret-field-input/sec-replay/db_password").expect("field 1 rect");
    let r2 = rect_of(&rt, "secret-field-input/sec-replay/api_url").expect("field 2 rect");
    assert!(r0.2 > 200.0 && r1.2 > 200.0 && r2.2 > 200.0, "fields fill card width");
    assert!(r0.3 >= 24.0 && r1.3 >= 24.0 && r2.3 >= 24.0, "fields have non-zero height");
    assert!(r0.1 + r0.3 < r1.1 && r1.1 + r1.3 < r2.1, "fields stack cleanly without overlap");

    // Electron-parity header & non-duplicate optional badge + eye icons only on masked fields.
    assert!(says(&rt, "Agent access for 24h"));
    assert!(
        !rt.elements()
            .into_iter()
            .any(|e| e.text.as_deref() == Some("(optional)")),
        "already-labelled optional field must not duplicate tag"
    );
    assert!(!shows(&rt, "secret-reveal/sec-replay/db_user"));
    assert!(shows(&rt, "secret-reveal/sec-replay/db_password"));
    assert!(shows(&rt, "secret-reveal/sec-replay/api_url"));

    // Clicking field 0 registers focus in `is_any_text_input_focused()`, typing goes to field 0,
    // and Enter advances focus to field 1.
    click(&mut rt, "secret-field-input/sec-replay/db_user");
    assert!(rt.state.is_secret_input_focused());
    assert!(rt.state.is_any_text_input_focused());
    type_into_focused(&mut rt, "readonly");
    assert_eq!(
        rt.state.secret_field_inputs[&("sec-replay".to_owned(), "db_user".to_owned())].text,
        "readonly"
    );
    assert!(rt.state.composer.text.is_empty());

    press(&mut rt, Key::Enter);
    type_into_focused(&mut rt, "pass123");
    assert_eq!(
        rt.state.secret_field_inputs[&("sec-replay".to_owned(), "db_password".to_owned())]
            .text,
        "pass123"
    );

    // Eye reveal button toggles visibility without dropping typed text or losing input focus.
    assert!(!rt.state.is_secret_field_revealed("sec-replay", "db_password"));
    click(&mut rt, "secret-reveal/sec-replay/db_password");
    assert!(rt.state.is_secret_field_revealed("sec-replay", "db_password"));
    assert_eq!(
        rt.state.secret_field_inputs[&("sec-replay".to_owned(), "db_password".to_owned())]
            .text,
        "pass123"
    );

    // Pressing Escape while typing in a secret field blurs it and NEVER stops the running agent.
    press(&mut rt, Key::Escape);
    assert!(!rt.state.is_secret_input_focused());
    assert!(
        !commands(&sent)
            .iter()
            .any(|cmd| matches!(cmd, ClientCommand::StopThread(_))),
        "Escape inside a secret input must not stop the active agent run"
    );

    // Pasting while no input is focused routes into the next empty secret field (`api_url`)
    // instead of leaking the secret into the chat composer.
    rt.paste("https://api.secret.example");
    settle(&mut rt);
    assert_eq!(
        rt.state.secret_field_inputs[&("sec-replay".to_owned(), "api_url".to_owned())].text,
        "https://api.secret.example"
    );
    assert!(
        rt.state.composer.text.is_empty(),
        "pasted secret must never leak into chat composer"
    );

    // When answered from another device (`turn-item.updated` -> `ThreadItemUpserted`),
    // typed secret buffers and reveal state are wiped immediately.
    let mut settled_raw = raw_item;
    settled_raw["status"] = serde_json::json!("completed");
    settled_raw["secretStatus"] = serde_json::json!("saved");
    let settled_item =
        TimelineItem::from_turn_item_value(&settled_raw, &[]).expect("settled secret_request");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadItemUpserted {
            thread_id: tid.clone(),
            item: Box::new(settled_item),
            run_id: None,
        });
    });
    settle(&mut rt);
    assert!(
        !rt.state
            .secret_field_inputs
            .keys()
            .any(|(rid, _)| rid == "sec-replay"),
        "answering from another device must wipe local secret buffers"
    );
    assert!(
        !rt.state
            .secret_revealed_fields
            .iter()
            .any(|(rid, _)| rid == "sec-replay"),
        "answering from another device must clear reveal toggles"
    );
}

#[test]
fn left_rail_divider_mounts_below_toolbar_only_when_sidebar_is_visible() {
    let mut state = AppState::new_with_fixtures();
    let mut spec = state.custom.doc.spec.clone();
    spec.layout.rail = Some(crate::custom::spec::RailSide::Left);
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
    state.active_tab = WorkspaceTab::Chat;
    let mut rt = runtime(state);

    // On fresh start the Thread sidebar is visible, so the hairline divider mounts below the toolbar.
    let rail = rect_of(&rt, "nav-rail").expect("nav-rail rect");
    let div = rect_of(&rt, "rail-div").expect("rail-div mounted when rail + sidebar visible");
    assert!(
        (div.2 - 1.0).abs() < 0.5,
        "rail-div should be a 1px hairline: {div:?}"
    );
    assert!(
        (div.0 - (rail.0 + rail.2)).abs() <= 1.5,
        "rail-div should sit directly at nav-rail's right edge (rail={rail:?}, div={div:?})"
    );
    assert!(
        div.1 >= 47.0,
        "rail-div must start below the toolbar/traffic-light strip: {div:?}"
    );

    // Collapsing the sidebar removes the hairline divider.
    rt.update(|s, _| s.sidebar.set_open(false));
    settle(&mut rt);
    assert!(
        !shows(&rt, "rail-div"),
        "rail-div must hide when sidebar is collapsed"
    );

    // Re-opening sidebar restores it; switching to Hub (collapsed by default) or PullRequests hides it.
    rt.update(|s, _| s.sidebar.set_open(true));
    settle(&mut rt);
    assert!(shows(&rt, "rail-div"));

    rt.update(|s, _| s.switch_tab(WorkspaceTab::Master));
    settle(&mut rt);
    assert!(
        !shows(&rt, "rail-div"),
        "rail-div must hide on Hub while Hub sidebar starts collapsed"
    );

    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    assert!(
        !shows(&rt, "rail-div"),
        "rail-div must hide on tabs without a thread sidebar"
    );
}

#[test]
fn native_popup_menus_cover_workspace_card_and_pr_sort_order() {
    let (mut state, sent) = live();
    state.thread_workspace_card_open = true;
    state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("feat/alpha".to_owned()),
        ..Default::default()
    });
    state.vcs_refs = vec![
        VcsRef {
            name: "feat/alpha".to_owned(),
            current: true,
            is_default: false,
        },
        VcsRef {
            name: "main".to_owned(),
            current: false,
            is_default: true,
        },
    ];
    let mut rt = runtime(state);
    forget(&sent);

    // Editor native menu
    click(&mut rt, "card-editor-menu-toggle");
    let ed_menu = rt.popup_menu().expect("editor native popup");
    assert!(popup_has_item(ed_menu, "editor:cursor"));
    pick_popup(&mut rt, "editor:cursor");
    assert_eq!(rt.state.preferred_editor.as_deref(), Some("cursor"));
    assert!(rt.state.thread_card_menu.is_none());

    // Git native menu (checked before dispatching an in-flight branch switch).
    click(&mut rt, "card-git-toggle");
    let git_menu = rt.popup_menu().expect("git native popup");
    assert_eq!(
        popup_direct_item_ids(git_menu),
        vec!["commit", "commit_push", "commit_push_pr", "pull"]
    );
    rt.resolve_popup(None).unwrap();
    settle(&mut rt);

    // Branch searchable picker (inline so users can filter 50+ branches by typing)
    click(&mut rt, "card-branch-toggle");
    assert!(rt.find("card-branch-submenu").is_some());
    assert!(rt.find("card-branch-filter").is_some());
    assert!(rt.find("card-branch/feat/alpha").is_some());
    click(&mut rt, "card-branch/main");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::SwitchVcsRef { ref_name, .. } if ref_name == "main")),
        "picking branch from searchable picker must dispatch SwitchVcsRef"
    );

    // Actions native menu includes cascading Snooze thread submenu.
    click(&mut rt, "card-actions-toggle");
    let act_menu = rt.popup_menu().expect("actions native popup");
    assert!(popup_has_item(act_menu, "settle"));
    let snooze_sub = popup_submenu(act_menu, "Snooze thread").expect("Snooze thread submenu");
    assert!(popup_has_item(snooze_sub, "snooze:1h"));
    rt.resolve_popup(None).unwrap();
    settle(&mut rt);

    // PR sort order native menu
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    click(&mut rt, "pr-sort-btn");
    assert!(rt.state.pr_sort_menu_open);
    let sort_menu = rt.popup_menu().expect("pr sort native popup");
    assert!(popup_has_item(sort_menu, "status"));
    assert!(popup_has_item(sort_menu, "project"));
    assert!(popup_has_item(sort_menu, "newest"));
    assert!(popup_has_item(sort_menu, "updated"));
    pick_popup(&mut rt, "project");
    assert!(!rt.state.pr_sort_menu_open);
    assert_eq!(rt.state.pr_sort_order, PrSortOrder::Project);
    assert_eq!(rt.state.persisted.pr_sort_order, PrSortOrder::Project);
}

#[test]
fn pr_and_issues_filters_show_only_tracked_projects_and_allow_forks() {
    let mut state = AppState::new_with_fixtures();
    state.projects.push(ProjectShell {
        id: "proj-home".to_owned(),
        title: "home".to_owned(),
        workspace_root: "/Users/demo".to_owned(),
        ..Default::default()
    });
    state.projects.push(ProjectShell {
        id: "proj-archived".to_owned(),
        title: "legacy-app".to_owned(),
        workspace_root: "/Users/demo/src/legacy-app".to_owned(),
        archived_at: Some("2026-10-01T00:00:00Z".to_owned()),
        ..Default::default()
    });
    state.pull_requests = vec![
        // Two forks of `t3code` under tracked `proj-t3code` must NOT trip catch-all detection!
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            ..test_pr("proj-t3code", "t3tools/t3code", 10, "Upstream PR")
        },
        PullRequestEntry {
            project_title: "t3code".to_owned(),
            ..test_pr("proj-t3code", "pingdotgg/t3code", 11, "Fork PR")
        },
        // Umbrella folder reporting an untracked external repo.
        PullRequestEntry {
            project_title: "home".to_owned(),
            ..test_pr("proj-home", "acme/untracked-svc", 99, "Untracked repo PR")
        },
        // Archived project PR.
        PullRequestEntry {
            project_title: "legacy-app".to_owned(),
            ..test_pr("proj-archived", "acme/legacy-app", 42, "Archived PR")
        },
    ]
    .into();
    state.issues = vec![
        IssueEntry {
            project_id: "proj-t3code".to_owned(),
            project_title: "t3code".to_owned(),
            tracker: "github".to_owned(),
            scope: "t3tools/t3code".to_owned(),
            key: "t3tools/t3code#5".to_owned(),
            display_key: "#5".to_owned(),
            title: "Tracked issue".to_owned(),
            url: "https://github.com/t3tools/t3code/issues/5".to_owned(),
            ..Default::default()
        },
        IssueEntry {
            project_id: "proj-home".to_owned(),
            project_title: "home".to_owned(),
            tracker: "github".to_owned(),
            scope: "acme/untracked-svc".to_owned(),
            key: "acme/untracked-svc#8".to_owned(),
            display_key: "#8".to_owned(),
            title: "Untracked issue".to_owned(),
            url: "https://github.com/acme/untracked-svc/issues/8".to_owned(),
            ..Default::default()
        },
    ]
    .into();
    state.switch_tab(WorkspaceTab::PullRequests);

    assert!(
        !state.is_pr_catch_all_project_id_in_env("", "proj-t3code"),
        "forks sharing short repo name `t3code` must not be misclassified as catch-all"
    );

    let mut rt = mount_sized(state, 1400.0, 900.0);
    // Tracked fork PRs appear; untracked and archived PRs do not.
    assert!(rt.find("pr-row/t3tools/t3code-10").is_some());
    assert!(rt.find("pr-row/pingdotgg/t3code-11").is_some());
    assert!(rt.find("pr-row/acme/untracked-svc-99").is_none());
    assert!(rt.find("pr-row/acme/legacy-app-42").is_none());

    rt.click("pr-proj-chip-btn");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("pr-proj-filter/proj-t3code").is_some());
    assert!(rt.find("pr-proj-filter/proj-connect").is_some());
    assert!(rt.find("pr-proj-filter/proj-home").is_none());
    assert!(rt.find("pr-proj-filter/proj-archived").is_none());
    assert!(rt.find("pr-proj-filter/repo:acme/untracked-svc").is_none());
    rt.click("pr-proj-dropdown-close");
    rt.frame(2.0 / 60.0);

    // Issues subtab also restricts Projects and visible rows to tracked projects.
    rt.click("pr-subtab-issues");
    rt.frame(3.0 / 60.0);
    assert!(says(&rt, "Tracked issue"));
    assert!(!says(&rt, "Untracked issue"));
    rt.click("pr-proj-chip-btn");
    rt.frame(4.0 / 60.0);
    assert!(rt.find("pr-proj-filter/proj-t3code").is_some());
    assert!(rt.find("pr-proj-filter/repo:acme/untracked-svc").is_none());
}

#[test]
fn pr_list_up_down_navigation_and_calm_ordering_without_bouncing() {
    let mut state = AppState::new_with_fixtures();
    state.pr_viewers.insert("github.com".to_owned(), "alice".to_owned());
    let mk = |pid: &str, repo: &str, num: u64, created: &str, updated: &str| PullRequestEntry {
        project_title: if pid == "proj-t3code" { "t3code" } else { "connect" }.to_owned(),
        created_at: created.to_owned(),
        updated_at: updated.to_owned(),
        author: Some(Box::new(crate::protocol::PullRequestActor {
            login: "alice".to_owned(),
            name: None,
        })),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        mergeability: "mergeable".to_owned(),
        ..test_pr(pid, repo, num, &format!("PR #{num}"))
    };

    // Ready-to-merge PRs:
    // - #100 (created 01:00, updated 09:00 — newest update, oldest creation)
    // - #101 + #102 stacked together (stack #101, created 02:00 & 03:00)
    // - #103 (created 04:00, updated 04:00 — newest creation, oldest update)
    let mut pr101 = mk("proj-t3code", "t3tools/t3code", 101, "2026-12-20T02:00:00Z", "2026-12-20T02:00:00Z");
    pr101.stack = Some(Box::new(PullRequestStackMembership {
        number: 101,
        position: 1,
        size: 2,
        base: "main".to_owned(),
    }));
    let mut pr102 = mk("proj-t3code", "t3tools/t3code", 102, "2026-12-20T03:00:00Z", "2026-12-20T03:00:00Z");
    pr102.stack = Some(Box::new(PullRequestStackMembership {
        number: 101,
        position: 2,
        size: 2,
        base: "pr-101".to_owned(),
    }));
    let pr100 = mk("proj-connect", "t3tools/connect", 100, "2026-12-20T01:00:00Z", "2026-12-20T09:00:00Z");
    let pr103 = mk("proj-t3code", "t3tools/t3code", 103, "2026-12-20T04:00:00Z", "2026-12-20T04:00:00Z");

    // Conflicting PR #200 shares Your move with the mergeable PRs.
    let mut pr200 = mk("proj-t3code", "t3tools/t3code", 200, "2026-12-20T05:00:00Z", "2026-12-20T05:00:00Z");
    pr200.mergeability = "conflicting".to_owned();

    state.pull_requests = vec![pr100, pr102, pr101, pr103, pr200].into();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = runtime(state);

    let flat_nums = |s: &AppState| -> Vec<u64> {
        crate::ui::prs_issues_view::open_pr_sections(s)
            .into_iter()
            .flat_map(|(_, prs)| prs.into_iter().map(|p| p.number))
            .collect()
    };

    // Your move sorts by creation time, keeping stack #101 and #102 together in base-to-tip order.
    assert_eq!(flat_nums(&rt.state), vec![200, 103, 101, 102, 100]);

    // Volatile `updated_at` tick on #100 must NOT move it in Status mode!
    rt.update(|s, _| {
        if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 100) {
            p.updated_at = "2026-12-24T23:59:59Z".to_owned();
        }
    });
    settle(&mut rt);
    assert_eq!(
        flat_nums(&rt.state),
        vec![200, 103, 101, 102, 100],
        "updated_at tick must never shuffle PR rows in Status mode"
    );

    // A partial refresh reporting unknown mergeability should preserve the conflict on #200.
    let mut refreshed = rt.state.pull_requests.to_vec();
    if let Some(p) = refreshed.iter_mut().find(|p| p.number == 200) {
        p.mergeability = "unknown".to_owned();
        p.created_at.clear();
    }
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PullRequestsLoaded {
            result: PullRequestListResult {
                entries: refreshed,
                viewers: s.pr_viewers.clone(),
                ..PullRequestListResult::default()
            },
            merge: false,
            refresh_epoch: 0,
            next_page: None,
        });
    });
    settle(&mut rt);
    let p200 = rt.state.pull_requests.iter().find(|p| p.number == 200).unwrap();
    assert_eq!(p200.mergeability, "conflicting");
    assert_eq!(p200.created_at, "2026-12-20T05:00:00Z");
    assert_eq!(flat_nums(&rt.state), vec![200, 103, 101, 102, 100]);

    // Up / Down arrows step smoothly through the displayed PR list order.
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("t3tools/t3code#200"));
    press(&mut rt, Key::Down);
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("t3tools/t3code#103"));
    press(&mut rt, Key::Down);
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("t3tools/t3code#101"));
    press(&mut rt, Key::Up);
    assert_eq!(rt.state.pr_page_key.as_deref(), Some("t3tools/t3code#103"));

    // Project mode groups alphabetically (`connect` before `t3code`); Updated mode puts #100 first.
    rt.update(|s, _| s.set_pr_sort_order(PrSortOrder::Project));
    settle(&mut rt);
    assert_eq!(flat_nums(&rt.state), vec![100, 200, 103, 101, 102]);

    rt.update(|s, _| s.set_pr_sort_order(PrSortOrder::Updated));
    settle(&mut rt);
    assert_eq!(flat_nums(&rt.state)[0], 100);
}

#[test]
fn new_project_and_unlinked_local_thread_never_inherit_random_linked_pr() {
    // 1. Active thread in a project with an empty workspace_root must NOT borrow projects[0]'s cwd.
    let mut state = AppState::new_with_fixtures();
    state.projects.push(ProjectShell {
        id: "proj-brand-new".to_owned(),
        title: "brand-new".to_owned(),
        ..Default::default()
    });
    state.threads.push(test_thread("thr-brand-new", "proj-brand-new", "Fresh thread"));
    state.select_thread("thr-brand-new".to_owned());
    assert_eq!(
        state.active_workspace_cwd(),
        None,
        "thread whose project has no workspace_root must never fall back to projects[0]"
    );

    // 2. Unlinked local thread on a project whose root checkout happens to have another thread's
    //    PR checked out must suppress `vcs_pull_request()` and never show a linked PR section.
    let mut state = AppState::new_with_fixtures();
    let proj_id = state.projects[0].id.clone();
    let mut owner = test_thread("thr-pr-owner", &proj_id, "Stream owner thread");
    owner.pull_requests.push(ThreadPullRequestLink {
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("open".to_owned()),
            title: Some("fix(stream): ack dynamic subscription".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", 3892)
    });
    let fresh = test_thread("thr-fresh-local", &proj_id, "Brand new local thread");
    state.threads.push(owner);
    state.threads.push(fresh);
    state.select_thread("thr-fresh-local".to_owned());
    state.thread_workspace_card_open = true;
    state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("fix/stream-dynamic-snapshot".to_owned()),
        pr: Some(VcsPrSummary {
            number: 3892,
            title: "fix(stream): ack dynamic subscription".to_owned(),
            url: "https://github.com/acme/orders-core-rs/pull/3892".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    });

    assert!(
        state.vcs_pull_request().is_none(),
        "unlinked local thread must suppress vcs.status.pr already linked to another thread"
    );

    let rt = mount_sized(state, 1440.0, 900.0);
    assert!(
        rt.find("card-linked-prs").is_none(),
        "unlinked thread must never show a Pull request section"
    );
    assert!(
        says(&rt, "Commit, push & PR"),
        "unlinked local thread must fall back to Commit, push & PR in Row 5"
    );
    assert!(
        !says(&rt, "PR #3892"),
        "unlinked local thread must not display another thread's PR in Row 5"
    );

    // 3. Even when no other thread links vcs.status.pr, workspace_card still must NOT inject
    //    `vcs_status.pr` into the linked `Pull request` section (Row 5 shows branch PR only).
    let mut state2 = AppState::new_with_fixtures();
    let proj_id2 = state2.projects[0].id.clone();
    state2
        .threads
        .push(test_thread("thr-solo-local", &proj_id2, "Solo local thread"));
    state2.select_thread("thr-solo-local".to_owned());
    state2.thread_workspace_card_open = true;
    state2.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("feat/unlinked-branch".to_owned()),
        pr: Some(VcsPrSummary {
            number: 4001,
            title: "Unlinked branch PR".to_owned(),
            url: "https://github.com/t3tools/t3code/pull/4001".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    });
    let rt2 = mount_sized(state2, 1440.0, 900.0);
    assert!(
        rt2.find("card-linked-prs").is_none(),
        "vcs.status.pr must never fabricate a linked Pull request section"
    );
    assert!(
        says(&rt2, "PR #4001") && says(&rt2, "Open"),
        "Row 5 still displays the checked-out branch PR when unowned elsewhere"
    );
}

#[test]
fn draft_hero_base_picker_searches_by_pr_number_and_supports_keyboard() {
    let (mut state, sent) = live();
    let proj_id = state.projects[0].id.clone();
    state.pull_requests = vec![
        PullRequestEntry {
            head_branch: "fix/stream-dynamic-snapshot".to_owned(),
            base_branch: "main".to_owned(),
            ..test_pr(&proj_id, "t3tools/t3code", 3892, "Ack dynamic subscription")
        },
        PullRequestEntry {
            head_branch: "perf/batch-byte-search".to_owned(),
            base_branch: "main".to_owned(),
            ..test_pr(&proj_id, "t3tools/t3code", 3841, "Batch byte search")
        },
    ]
    .into();

    let mut rt = runtime(state);
    rt.update(|s, _| {
        s.set_new_thread_worktree(true);
        s.start_new_draft_thread();
        s.vcs_refs = vec![
            VcsRef {
                name: "main".to_owned(),
                current: true,
                is_default: true,
            },
            VcsRef {
                name: "fix/stream-dynamic-snapshot".to_owned(),
                current: false,
                is_default: false,
            },
            VcsRef {
                name: "perf/batch-byte-search".to_owned(),
                current: false,
                is_default: false,
            },
        ];
    });
    settle(&mut rt);
    let draft_id = rt.state.selected_thread.clone().expect("draft thread");
    assert!(rt.state.draft_thread_uses_worktree(&draft_id));
    forget(&sent);

    // Open searchable base-branch & #PR popover.
    click(&mut rt, "draft-hero-base-branch-btn");
    assert!(rt.state.draft_hero_base.open);
    assert!(shows(&rt, "draft-hero-base-search"));
    assert!(shows(&rt, "draft-hero-base-pr/3892"));

    // Typing `#3892` filters to PR #3892 and puts it first; Enter selects its head branch!
    type_into_focused(&mut rt, "#3892");
    assert!(shows(&rt, "draft-hero-base-pr/3892"));
    assert!(!shows(&rt, "draft-hero-base-pr/3841"));
    press(&mut rt, Key::Enter);
    assert!(!rt.state.draft_hero_base.open);
    assert_eq!(
        rt.state.draft_thread_base_ref.get(&draft_id).map(String::as_str),
        Some("fix/stream-dynamic-snapshot")
    );

    // Re-open, type query, Escape dismisses & clears search.
    click(&mut rt, "draft-hero-base-branch-btn");
    type_into_focused(&mut rt, "batch");
    assert!(shows(&rt, "draft-hero-base-opt/perf/batch-byte-search"));
    press(&mut rt, Key::Escape);
    assert!(!rt.state.draft_hero_base.open);
    assert!(rt.state.draft_hero_base.search.text.is_empty());

    // When a project has no cached PRs yet, opening the base picker fetches open PRs on demand.
    rt.update(|s, _| s.pull_requests.clear());
    settle(&mut rt);
    forget(&sent);
    click(&mut rt, "draft-hero-base-branch-btn");
    assert!(
        commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { state, project_id, merge: true, .. }
                if state == "open" && project_id.as_deref() == Some(proj_id.as_str())
        )),
        "opening base picker with no cached PRs must fetch open PRs for the project"
    );
}

#[test]
fn workspace_card_suppresses_merged_and_unrelated_local_branch_prs() {
    // 1. Merged or closed vcs.status.pr is never surfaced as an open Branch PR.
    let mut state = AppState::new_with_fixtures();
    let proj_id = state.projects[0].id.clone();
    let mut review_thr = test_thread("thr-pr-4089-review", &proj_id, "PR #4089 Review");
    review_thr.pull_requests.push(ThreadPullRequestLink {
        source: "agent".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("merged".to_owned()),
            title: Some("refactor(router): hide local items".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", 4089)
    });
    review_thr.pull_requests.push(ThreadPullRequestLink {
        source: "stack".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("open".to_owned()),
            title: Some("fix(router): keep local items out".to_owned()),
            mergeability: Some("conflicting".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", 4090)
    });
    state.threads.push(review_thr);
    state.select_thread("thr-pr-4089-review".to_owned());
    state.thread_workspace_card_open = true;
    state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("fix/stream-dynamic-snapshot".to_owned()),
        pr: Some(VcsPrSummary {
            number: 3892,
            title: "fix(stream): ack dynamic subscription".to_owned(),
            url: "https://github.com/acme/orders-core-rs/pull/3892".to_owned(),
            state: "merged".to_owned(),
        }),
        ..Default::default()
    });
    assert!(
        state.vcs_pull_request().is_none(),
        "merged branch PR on local checkout must be suppressed"
    );

    // 2. Even if vcs.status.pr is still open (and unowned elsewhere), a local-checkout thread that
    //    already links other PRs must not inherit the unrelated project-root branch PR.
    state.vcs_status.as_mut().unwrap().pr.as_mut().unwrap().state = "open".to_owned();
    assert!(
        state.vcs_pull_request().is_none(),
        "local thread linking #4089/#4090 must not show unrelated project-root branch PR #3892"
    );
    let rt = mount_sized(state, 1440.0, 900.0);
    assert!(rt.find("card-branch-pr").is_none());
    assert!(!says(&rt, "Branch PR #3892"));
    assert!(says(&rt, "Commit, push & PR"));
    assert!(says(&rt, "Pull requests") && !says(&rt, "Linked pull requests"));
    assert!(says(&rt, "#4090") && says(&rt, "#4089"));

    // 3. When the local thread links the same open PR that the project root is on, it IS shown.
    let mut same_local = AppState::new_with_fixtures();
    let proj_id = same_local.projects[0].id.clone();
    let mut local_owner = test_thread("thr-local-4090", &proj_id, "PR #4090");
    local_owner.pull_requests.push(ThreadPullRequestLink {
        source: "agent".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("open".to_owned()),
            title: Some("fix(router): keep local items out".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", 4090)
    });
    same_local.threads.push(local_owner);
    same_local.select_thread("thr-local-4090".to_owned());
    same_local.thread_workspace_card_open = true;
    same_local.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("fix/multi-output-local-items".to_owned()),
        pr: Some(VcsPrSummary {
            number: 4090,
            title: "fix(router): keep local items out".to_owned(),
            url: "https://github.com/acme/orders-core-rs/pull/4090".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    });
    assert_eq!(same_local.vcs_pull_request().map(|p| p.number), Some(4090));
    let rt_same = mount_sized(same_local, 1440.0, 900.0);
    assert!(rt_same.find("card-branch-pr").is_some());
    assert!(says(&rt_same, "PR #4090") && says(&rt_same, "Commit & push"));

    // 4. Stale open vcs.status.pr whose live PR summary is merged/closed is suppressed even in a
    //    worktree, while a genuinely open worktree branch PR beside linked PRs is still shown, and
    //    a stack-dismissed branch PR is suppressed.
    let mut wt_state = AppState::new_with_fixtures();
    let proj_id = wt_state.projects[0].id.clone();
    let mut wt_thr = test_thread("thr-wt-stack", &proj_id, "Stacked worktree");
    wt_thr.worktree_path = Some("/tmp/wt/stacked".into());
    wt_thr.pull_requests.push(ThreadPullRequestLink {
        source: "created".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("merged".to_owned()),
            title: Some("Base PR".to_owned()),
            ..Default::default()
        })),
        ..test_pr_link("acme/orders-core-rs", 4089)
    });
    wt_state.threads.push(wt_thr);
    wt_state.select_thread("thr-wt-stack".to_owned());
    wt_state.thread_workspace_card_open = true;
    wt_state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("fix/multi-output-local-items".to_owned()),
        pr: Some(VcsPrSummary {
            number: 4090,
            title: "Stacked PR".to_owned(),
            url: "https://github.com/acme/orders-core-rs/pull/4090".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    });
    assert_eq!(wt_state.vcs_pull_request().map(|p| p.number), Some(4090));
    let mut rt_wt = mount_sized(wt_state, 1440.0, 900.0);
    assert!(says(&rt_wt, "Branch PR #4090") && says(&rt_wt, "Linked pull request"));

    // Live PR feed reports #4090 as merged -> suppressed even while vcs.status.pr still says open.
    rt_wt.update(|s, _| {
        s.pull_requests.push(PullRequestEntry {
            state: "merged".to_owned(),
            ..test_pr(&proj_id, "acme/orders-core-rs", 4090, "Stacked PR")
        });
    });
    settle(&mut rt_wt);
    assert!(rt_wt.state.vcs_pull_request().is_none());
    assert!(rt_wt.find("card-branch-pr").is_none());
    assert!(says(&rt_wt, "Commit, push & PR"));

    // Dismissing a branch PR suppresses it even when open in a worktree.
    rt_wt.update(|s, _| {
        s.pull_requests.clear();
        let thr = s.threads.iter_mut().find(|t| t.id == "thr-wt-stack").unwrap();
        thr.pull_requests.push(ThreadPullRequestLink {
            source: "stack-dismissed".to_owned(),
            ..test_pr_link("acme/orders-core-rs", 4090)
        });
    });
    settle(&mut rt_wt);
    assert!(rt_wt.state.vcs_pull_request().is_none());

    // 5. Another thread's derived `stack` link must not steal an unlinked local thread's branch PR.
    let mut stack_state = AppState::new_with_fixtures();
    let proj_id = stack_state.projects[0].id.clone();
    let mut bystander = test_thread("thr-bystander", &proj_id, "Bystander");
    bystander.pull_requests.push(ThreadPullRequestLink {
        source: "stack".to_owned(),
        ..test_pr_link("acme/orders-core-rs", 4090)
    });
    stack_state.threads.push(bystander);
    stack_state
        .threads
        .push(test_thread("thr-fresh-4090", &proj_id, "Fresh local"));
    stack_state.select_thread("thr-fresh-4090".to_owned());
    stack_state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("fix/multi-output-local-items".to_owned()),
        pr: Some(VcsPrSummary {
            number: 4090,
            title: "Stacked PR".to_owned(),
            url: "https://github.com/acme/orders-core-rs/pull/4090".to_owned(),
            state: "open".to_owned(),
        }),
        ..Default::default()
    });
    assert_eq!(stack_state.vcs_pull_request().map(|p| p.number), Some(4090));
}

#[test]
fn workspace_card_editor_row_uses_matching_icon_for_finder_and_editors() {
    assert_eq!(crate::ui::theme::editor_icon("file-manager").name, "t3-folder");
    assert_eq!(crate::ui::theme::editor_icon("zed").name, "t3-editor-zed");
    assert_eq!(crate::ui::theme::editor_icon("antigravity").name, "t3-antigravity");
    assert_eq!(crate::ui::theme::editor_icon("cursor").name, "t3-code-editor");
    assert_eq!(crate::ui::theme::editor_icon("vscode").name, "t3-code-editor");

    let mut state = AppState::new_with_fixtures();
    state.thread_workspace_card_open = true;
    state.preferred_editor = Some("file-manager".to_owned());
    let mut rt = mount_sized(state, 1440.0, 900.0);
    assert!(says(&rt, "Open in Finder"));

    rt.update(|s, _| s.preferred_editor = Some("zed".to_owned()));
    settle(&mut rt);
    assert!(says(&rt, "Open in Zed"));
}

#[test]
fn probe_local_remote_editors_detects_macos_bundles_toolbox_and_path() {
    let dir = std::env::temp_dir().join(format!("r3-probe-editors-{}", uuid::Uuid::new_v4()));
    let apps = dir.join("Applications");
    let toolbox = dir.join("toolbox");
    let bin = dir.join("bin");
    let sbin = dir.join("sbin");
    std::fs::create_dir_all(apps.join("Zed.app/Contents")).unwrap();
    std::fs::create_dir_all(apps.join("RustRover 2025.1.app/Contents")).unwrap();
    std::fs::create_dir_all(apps.join("Visual Studio Code - Insiders.app/Contents")).unwrap();
    std::fs::create_dir_all(&toolbox).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&sbin).unwrap();

    let make_exec = |path: &std::path::Path| {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    };
    make_exec(&toolbox.join("goland"));
    make_exec(&bin.join("code"));
    make_exec(&bin.join("zeditor"));
    make_exec(&sbin.join("zed"));

    let mac_found = crate::app::probe_local_remote_editors_in(
        std::slice::from_ref(&apps),
        Some(&toolbox),
        std::slice::from_ref(&bin),
        true,
    );
    assert_eq!(
        mac_found,
        vec![
            "zed".to_owned(),
            "vscode".to_owned(),
            "vscode-insiders".to_owned(),
            "goland".to_owned(),
            "rustrover".to_owned(),
        ]
    );
    assert!(!mac_found.iter().any(|e| e == "file-manager"));

    let linux_found = crate::app::probe_local_remote_editors_in(
        &[],
        None,
        std::slice::from_ref(&bin),
        false,
    );
    assert_eq!(linux_found, vec!["zed".to_owned(), "vscode".to_owned()]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remote_workspace_card_replaces_finder_with_local_ssh_editors_and_fallbacks() {
    use crate::app::types::OPENED_EXTERNAL_URLS;
    use crate::app::{ConnectionState, RemoteOpenHost, RemoteOpenState};
    use crate::protocol::RemoteOpenTarget;
    use crate::ssh::ActiveSshTunnelInfo;

    let _ = OPENED_EXTERNAL_URLS.take();
    let (mut state, sent) = live();
    state.thread_workspace_card_open = true;
    state.environment.environment_id = "env-mac-studio".to_owned();
    state.environment.label = "Build Studio".to_owned();
    state.connection = ConnectionState::Connected {
        base_url: "https://workstation.tailnet.ts.net:3773".to_owned(),
        ws_live: true,
    };
    // Remote server only reports Finder (`file-manager`), and user even had it preferred locally.
    state.available_editors = vec!["file-manager".to_owned()];
    state.preferred_editor = Some("file-manager".to_owned());
    state.local_remote_editors = vec!["zed".to_owned(), "cursor".to_owned(), "vscode".to_owned()];
    state.remote_open_targets = vec![RemoteOpenTarget {
        kind: "tailscale".to_owned(),
        host: "workstation.tailnet.ts.net".to_owned(),
        username: Some("alice".to_owned()),
    }];
    let expected_cwd = state.active_workspace_cwd().expect("fixture cwd");

    let mut rt = runtime(state);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    forget(&sent);

    // 1. Remote machine with SSH target must never offer "Open in Finder"; shows local SSH editor.
    assert!(!says(&rt, "Open in Finder"));
    assert!(says(&rt, "Open in Zed"));

    // Clicking opens a local zed://ssh/... deep link without sending shell.openInEditor to remote.
    click(&mut rt, "card-open-editor");
    let opened = OPENED_EXTERNAL_URLS.take();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].starts_with("zed://ssh/alice@workstation.tailnet.ts.net/"));
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::OpenInEditor { .. })),
        "remote open must launch locally via SSH URL instead of server RPC"
    );

    // Editor dropdown lists local remote-capable editors, SSH hint, and remote utilities—no Finder.
    click(&mut rt, "card-editor-menu-toggle");
    let ed_menu = rt.popup_menu().expect("remote editor popup");
    assert!(!popup_has_item(ed_menu, "editor:file-manager"));
    assert!(popup_has_item(ed_menu, "editor:zed"));
    assert!(popup_has_item(ed_menu, "editor:cursor"));
    assert!(popup_has_item(ed_menu, "ssh-hint"));
    assert!(popup_has_item(ed_menu, "copy-path"));
    assert!(popup_has_item(ed_menu, "copy-ssh"));
    assert!(popup_has_item(ed_menu, "open-terminal"));

    pick_popup(&mut rt, "editor:cursor");
    let opened_cursor = OPENED_EXTERNAL_URLS.take();
    assert_eq!(opened_cursor.len(), 1);
    assert!(opened_cursor[0].starts_with("cursor://vscode-remote/ssh-remote+alice%40workstation.tailnet.ts.net/"));
    assert!(opened_cursor[0].ends_with("?windowId=_blank"));
    assert!(says(&rt, "Open in Cursor"));

    // Copy SSH command places a safe login-shell ssh command on the clipboard.
    click(&mut rt, "card-editor-menu-toggle");
    pick_popup(&mut rt, "copy-ssh");
    let ssh_cmd = clipboard.content().unwrap().text().to_owned();
    assert!(ssh_cmd.starts_with("ssh -t -- alice@workstation.tailnet.ts.net "));
    assert!(ssh_cmd.contains(&expected_cwd));

    // 2. Active SSH tunnel overrides remoteOpenTargets even when base_url is loopback.
    rt.update(|s, _| {
        s.connection = ConnectionState::Connected {
            base_url: "http://127.0.0.1:41234".to_owned(),
            ws_live: true,
        };
        s.active_ssh_tunnel = Some(ActiveSshTunnelInfo {
            destination: "admin@studio-box".to_owned(),
            ssh_port: Some(2222),
            local_port: 41234,
            remote_port: 3773,
            forwards: Vec::new(),
        });
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.remote_open_state(),
        RemoteOpenState::RemoteLinks(RemoteOpenHost {
            kind: "ssh-alias".to_owned(),
            host: "studio-box".to_owned(),
            username: Some("admin".to_owned()),
            ssh_port: Some(2222),
        })
    );
    click(&mut rt, "card-editor-menu-toggle");
    pick_popup(&mut rt, "copy-ssh");
    let tunnel_cmd = clipboard.content().unwrap().text().to_owned();
    assert!(tunnel_cmd.starts_with("ssh -p 2222 -t -- admin@studio-box "));

    // 3. Remote with no SSH route falls back to "Copy workspace path" and explains why in the menu.
    rt.update(|s, _| {
        s.active_ssh_tunnel = None;
        s.remote_open_targets.clear();
        s.connection = ConnectionState::Connected {
            base_url: "https://relay.example.com:3773".to_owned(),
            ws_live: true,
        };
    });
    settle(&mut rt);
    assert_eq!(rt.state.remote_open_state(), RemoteOpenState::RemoteUnavailable);
    assert!(!says(&rt, "Open in Finder"));
    assert!(says(&rt, "Copy workspace path"));

    click(&mut rt, "card-open-editor");
    assert_eq!(clipboard.content().unwrap().text(), expected_cwd);

    click(&mut rt, "card-editor-menu-toggle");
    let no_ssh_menu = rt.popup_menu().expect("remote unavailable popup");
    assert!(popup_has_item(no_ssh_menu, "no-ssh"));
    assert!(popup_has_item(no_ssh_menu, "copy-path"));
    assert!(popup_has_item(no_ssh_menu, "open-terminal"));
    assert!(!popup_has_item(no_ssh_menu, "editor:file-manager"));
    rt.resolve_popup(None).unwrap();
    settle(&mut rt);
}

#[test]
fn workspace_card_hides_git_rows_for_non_repo_and_scratch_threads() {
    let mut state = AppState::new_with_fixtures();
    state.thread_workspace_card_open = true;
    state.vcs_status = Some(VcsStatus {
        is_repo: false,
        ..Default::default()
    });
    let mut rt = mount_sized(state, 1440.0, 900.0);

    assert!(rt.find("card-branch-toggle").is_none());
    assert!(rt.find("card-git-toggle").is_none());
    assert!(rt.find("card-changes-btn").is_none());
    assert!(rt.find("card-open-editor").is_some());

    // Switching to a Git repo restores all Git controls.
    rt.update(|s, _| {
        s.vcs_status = Some(VcsStatus {
            is_repo: true,
            ref_name: Some("main".to_owned()),
            ..Default::default()
        });
    });
    settle(&mut rt);
    assert!(rt.find("card-branch-toggle").is_some());
    assert!(rt.find("card-git-toggle").is_some());
    assert!(rt.find("card-changes-btn").is_some());

    // Scratch / "No project" thread hides Git controls even when vcs_status has not loaded yet.
    rt.update(|s, _| {
        s.vcs_status = None;
        let active_proj_id = s.active_thread().unwrap().project_id.clone();
        let proj = s.projects.iter_mut().find(|p| p.id == active_proj_id).unwrap();
        proj.workspace_root = "/managed/scratch".to_owned();
        s.scratch_workspace_root = Some("/managed/scratch".to_owned());
    });
    settle(&mut rt);
    assert!(rt.find("card-branch-toggle").is_none());
    assert!(rt.find("card-git-toggle").is_none());
    assert!(rt.find("card-changes-btn").is_none());
}

#[test]
fn workspace_card_shows_parent_lineage_and_subagents_and_navigates() {
    let mut state = AppState::new_with_fixtures();
    state.thread_workspace_card_open = true;
    let parent_id = state.active_thread().unwrap().id.clone();
    let proj_id = state.active_thread().unwrap().project_id.clone();

    let mut sub_working = test_thread("thr-card-sub-run", &proj_id, "Inspect remote auth");
    sub_working.status = "running".to_owned();
    sub_working.lineage = Some(Box::new(crate::protocol::ThreadLineage {
        relationship_to_parent: Some("subagent".to_owned()),
        parent_thread_id: Some(parent_id.clone()),
        root_thread_id: Some(parent_id.clone()),
        ..Default::default()
    }));
    let mut sub_done = test_thread("thr-card-sub-done", &proj_id, "Summarize logs");
    sub_done.status = "idle".to_owned();
    sub_done.lineage = Some(Box::new(crate::protocol::ThreadLineage {
        relationship_to_parent: Some("subagent".to_owned()),
        parent_thread_id: Some(parent_id.clone()),
        root_thread_id: Some(parent_id.clone()),
        ..Default::default()
    }));
    state.threads.push(sub_working);
    state.threads.push(sub_done);

    let mut rt = mount_sized(state, 1440.0, 900.0);
    assert!(rt.find("card-lineage-hdr").is_some());
    assert!(says(&rt, "Subagents"));
    assert!(says(&rt, "1 running"));
    assert!(rt.find("card-subagent/thr-card-sub-run").is_some());
    assert!(rt.find("card-subagent/thr-card-sub-done").is_some());

    // Clicking a subagent opens it in the right panel.
    click(&mut rt, "card-subagent/thr-card-sub-done");
    assert!(rt.state.is_right_panel_open());

    // Viewing the child thread directly shows its Parent thread row and navigates back on click.
    rt.update(|s, _| {
        s.select_thread("thr-card-sub-done".to_owned());
        s.thread_workspace_card_open = true;
    });
    settle(&mut rt);
    assert!(says(&rt, "Parent thread"));
    let parent_key = format!("card-parent/{parent_id}");
    assert!(rt.find(&parent_key).is_some());
    click(&mut rt, &parent_key);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(parent_id.as_str()));
}

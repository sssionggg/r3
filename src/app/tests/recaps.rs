#![forbid(unsafe_code)]

use super::harness::{
    TICK, apply_scene, connected, forget, live, mount, mount_sized, rect_of, shows_text, test_pr,
    test_thread, visible_texts,
};
use super::*;
use jiff::Zoned;
use rune::PowerEvent::{DidWake, ScreenLocked, ScreenUnlocked, WillSleep};

fn local(when: &str) -> Zoned {
    format!("{when}:00+08:00[Asia/Kuala_Lumpur]")
        .parse()
        .unwrap()
}

fn wake(s: &mut AppState, sleep: &str, wake: &str) {
    s.recap_power_at(WillSleep, local(sleep));
    s.recap_power_at(DidWake { user: true }, local(wake));
}

#[test]
fn recap_waits_for_a_long_overnight_return_and_ignores_automatic_wakes() {
    let mut s = connected();
    s.open_modal(ActiveModal::Settings);
    wake(&mut s, "2026-12-20T19:00", "2026-12-21T00:30");
    assert!(s.recaps.notice.is_none());
    wake(&mut s, "2026-12-21T02:00", "2026-12-21T05:15");
    assert!(s.recaps.notice.is_none());
    wake(&mut s, "2026-12-21T09:00", "2026-12-21T14:00");
    assert!(s.recaps.notice.is_none());
    assert!(s.persisted.recap_wake_days.is_empty());

    s.recap_power_at(ScreenLocked, local("2026-12-22T02:15"));
    s.recap_power_at(WillSleep, local("2026-12-22T02:20"));
    s.recap_power_at(DidWake { user: false }, local("2026-12-22T07:00"));
    s.recap_power_at(WillSleep, local("2026-12-22T07:01"));
    assert!(s.recaps.notice.is_none());
    s.recap_power_at(DidWake { user: true }, local("2026-12-22T09:00"));
    assert!(s.recaps.notice.take().unwrap().weekly);
    assert_eq!(s.active_modal, ActiveModal::Settings);
    s.recap_power_at(ScreenUnlocked, local("2026-12-22T09:01"));
    assert!(s.recaps.notice.is_none());

    let saved = serde_json::to_string(&s.persisted).unwrap();
    let mut s = connected();
    s.persisted = serde_json::from_str(&saved).unwrap();
    wake(&mut s, "2026-12-22T02:00", "2026-12-22T09:00");
    assert!(s.recaps.notice.is_none());
    wake(&mut s, "2026-12-23T01:30", "2026-12-23T08:00");
    assert!(!s.recaps.notice.take().unwrap().weekly);
    wake(&mut s, "2026-12-27T22:00", "2026-12-28T08:00");
    assert!(s.recaps.notice.take().unwrap().weekly);
    s.toggle_wake_recaps();
    wake(&mut s, "2026-12-28T23:00", "2026-12-29T08:00");
    assert!(s.recaps.notice.is_none());
}

#[test]
fn recap_uses_local_mornings_and_the_last_complete_calendar_week() {
    let report = RecapReport::new(RecapKind::Daily, local("2027-01-01T02:15"));
    assert_eq!(report.first.to_string(), "2026-12-30");
    let report = RecapReport::new(RecapKind::Weekly, local("2027-01-04T05:00"));
    assert_eq!(report.first.to_string(), "2026-12-28");
    assert_eq!(report.last.to_string(), "2027-01-03");
    let report = RecapReport::new(RecapKind::Daily, local("2027-01-01T08:00"));
    let mut s = AppState::new(false);
    let thread = |id: &str, at: &str| ThreadShell {
        created_at: at.into(),
        ..test_thread(id, "", "")
    };
    let mut late = thread("late", "2027-01-01T02:30:00+08:00");
    late.latest_visible_message = Some(Box::new(crate::protocol::LatestVisibleMessage {
        role: "assistant".into(),
        text: "Next day's activity".into(),
        updated_at: "2027-01-01T08:00:00+08:00".into(),
    }));
    s.threads = vec![
        thread("too early", "2026-12-30T20:59:59Z"),
        thread("start", "2026-12-30T21:00:00Z"),
        late.clone(),
        thread("end", "2026-12-31T21:00:00Z"),
        ThreadShell {
            delegated_from: true,
            ..thread("child", "2026-12-31T12:00:00Z")
        },
        thread("draft", "2026-12-31T14:00:00Z"),
    ]
    .into();
    s.archived_threads.push(late);
    s.draft_threads.insert("draft".into());
    let rows = report.activity(&s);
    assert_eq!(
        rows.iter()
            .map(|r| r.thread.id.as_str())
            .collect::<Vec<_>>(),
        ["late", "start"]
    );
    assert_eq!(rows[0].preview, None);
}

#[test]
fn recap_measures_elapsed_rest_even_across_daylight_saving() {
    let mut s = connected();
    s.recap_power_at(
        WillSleep,
        "2026-03-08T01:30-05[America/New_York]".parse().unwrap(),
    );
    s.recap_power_at(
        DidWake { user: true },
        "2026-03-08T05:30-04[America/New_York]".parse().unwrap(),
    );
    assert!(s.recaps.notice.is_none());
    s.recap_power_at(
        ScreenLocked,
        "2026-11-01T01:30-04[America/New_York]".parse().unwrap(),
    );
    s.recap_power_at(
        ScreenUnlocked,
        "2026-11-01T05:00-05[America/New_York]".parse().unwrap(),
    );
    assert!(s.recaps.notice.is_some());
}

#[test]
fn recap_ignores_late_usage_and_preserves_the_chart() {
    let mut s = connected();
    let id = Uuid::new_v4();
    let mut report = RecapReport::new(RecapKind::Weekly, local("2026-12-22T07:30"));
    report.usage = RecapUsage::Loading(id);
    s.recaps.report = Some(report);
    let summary = UsageSummary {
        time_zone: "Asia/Kuala_Lumpur".into(),
        since_day: "2026-12-14".into(),
        until_day: "2026-12-20".into(),
        ..Default::default()
    };
    s.apply_event(ClientEvent::RecapUsageLoaded {
        id: Uuid::new_v4(),
        summary: None,
    });
    assert!(matches!(
        s.recaps.report.as_ref().unwrap().usage,
        RecapUsage::Loading(_)
    ));
    s.apply_event(ClientEvent::RecapUsageLoaded {
        id,
        summary: Some(Box::new(summary)),
    });
    assert!(matches!(
        s.recaps.report.as_ref().unwrap().usage,
        RecapUsage::Ready(_)
    ));
    assert_eq!(s.usage_summary.until_day, "2026-12-18");
    assert!(s.usage_cache.is_empty());
    s.apply_event(ClientEvent::Disconnected);
    assert!(s.recaps.report.is_none());
}

#[test]
fn recap_opens_from_wake_and_usage_and_routes_to_pending_work() {
    let mut s = connected();
    wake(&mut s, "2026-12-19T01:00", "2026-12-19T08:00");
    let mut rt = mount_sized(s, 940.0, 620.0);
    rt.on_key = Some(handle_key);
    assert!(rt.find("wake-recap").is_some());
    rt.click("wake-open-daily-recap");
    rt.frame(0.02);
    assert!(rt.find("wake-recap").is_none());
    assert!(rt.find("recap-ahead").is_some());
    rt.click("recap-next/thr-ws-backpressure");
    rt.frame(0.02);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-ws-backpressure")
    );
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Usage));
    rt.frame(0.02);
    rt.click("usage-open-weekly-recap");
    rt.frame(0.02);
    assert!(rt.find("weekly-activity").is_some());
    rt.update(|s, _| {
        s.recaps.report.as_mut().unwrap().usage =
            RecapUsage::Ready(Box::new((*s.usage_summary).clone()))
    });
    rt.frame(0.02);
    assert!(rt.find("weekly-tokens").is_some());
    rt.click("recap-daily");
    rt.frame(0.02);
    assert!(rt.find("recap-yesterday").is_some());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.02);
    assert!(rt.find("usage-chart-canvas").is_some());
    assert_eq!(rt.state.active_modal, ActiveModal::None);
}

#[test]
fn weekly_recap_counts_distinct_sessions_and_does_not_price_unknown_models() {
    let mut s = connected();
    s.open_modal(ActiveModal::Recap(RecapKind::Weekly));
    s.usage_hidden_providers.insert("codex".to_owned());
    // A fixed week, so the fixture threads fall inside it whenever this runs.
    let report = s.recaps.report.insert(RecapReport::new(
        RecapKind::Weekly,
        local("2026-12-22T08:30"),
    ));
    let summary: UsageSummary = serde_json::from_value(serde_json::json!({
        "sinceDay": report.first.to_string(),
        "untilDay": report.last.to_string(),
        "sources": [{"distinctSessions": 1, "fingerprint": {"provider":"codex"}}],
        "accessRequests": [{"paths": []}],
        "buckets": [
            {"day": report.first.to_string(), "provider": "codex", "model": "Unknown",
             "sessions": 1, "records": 1, "unpricedRecords": 1,
             "totals":{"uncachedInputTokens":100,"outputTokens":5,"reasoningTokens":4}},
            {"day": report.last.to_string(), "provider": "codex", "model": "Unknown",
             "sessions": 1, "records": 1, "unpricedRecords": 1,
             "totals":{"cachedInputTokens":10, "cacheCreationTokens":1}}
        ]
    }))
    .unwrap();
    report.usage = RecapUsage::Ready(Box::new(summary));
    let mut rt = Runtime::new(s, view, (940.0, 620.0), Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(shows_text(&rt, "116 tokens in 1 session"));
    assert!(shows_text(&rt, "2 of 7"));
    assert!(shows_text(&rt, "1-day streak"));
    assert!(shows_text(&rt, "Priced only"));
    assert!(shows_text(&rt, "—"));
    assert!(!shows_text(&rt, "$0.00"));
    assert!(shows_text(&rt, "Some sources are unavailable. Costs reflect reported or estimated API prices."));
}

#[test]
fn recaps_wait_for_full_data_then_reveal_and_cache_for_reopen() {
    let (mut s, sent) = live();
    if let Some(perms) = s.auth_session.permissions.as_mut() {
        perms.push("diagnostics:read".to_owned());
    }
    let now = local("2026-12-22T08:30");

    // 1. Weekly recap holds a centered loading view until usage arrives, then reveals full data.
    s.active_modal = ActiveModal::Recap(RecapKind::Weekly);
    s.load_recap(RecapKind::Weekly, now.clone());
    let weekly_id = match s.recaps.report.as_ref().unwrap().usage {
        RecapUsage::Loading(id) => id,
        _ => panic!("weekly recap should start loading usage when connected"),
    };
    let weekly_summary = UsageSummary {
        time_zone: "Asia/Kuala_Lumpur".into(),
        since_day: "2026-12-14".into(),
        until_day: "2026-12-20".into(),
        buckets: s.usage_summary.buckets.clone(),
        ..Default::default()
    };

    let mut rt = mount_sized(s, 1100.0, 960.0);
    assert!(rt.find("recap-loading").is_some(), "weekly recap must show loading gate");
    assert!(shows_text(&rt, "Loading weekly recap…"));
    assert!(rt.find("weekly-hero").is_none(), "partial weekly hero stays hidden while loading");
    assert!(rt.find("weekly-totals").is_none(), "partial weekly totals stay hidden while loading");

    rt.update(|s, _| {
        s.apply_event(ClientEvent::RecapUsageLoaded {
            id: weekly_id,
            summary: Some(Box::new(weekly_summary.clone())),
        });
    });
    rt.frame(0.02);
    assert!(rt.find("recap-loading").is_none(), "loading gate clears once usage arrives");
    assert!(rt.find("weekly-hero").is_some());
    assert!(rt.find("weekly-totals").is_some());
    assert!(rt.find("weekly-tokens").is_some());

    // Drain initial commands, then reopen Weekly recap: cached usage must reveal instantly.
    forget(&sent);
    rt.update(|s, _| {
        s.close_modals();
        s.active_modal = ActiveModal::Recap(RecapKind::Weekly);
        s.load_recap(RecapKind::Weekly, now.clone());
    });
    rt.frame(0.04);
    assert!(rt.find("recap-loading").is_none(), "reopening cached weekly recap must be instant");
    assert!(rt.find("weekly-hero").is_some());
    assert!(
        sent.try_recv().is_err(),
        "cached weekly recap must not re-request usage"
    );

    // 2. Daily update waits for both usage and initial empty-list PR load, then caches usage.
    rt.update(|s, _| {
        s.pull_requests.clear();
        s.pr_refresh_expected_batches = 1;
        s.pr_refresh_received_batches = 0;
        s.active_modal = ActiveModal::Recap(RecapKind::Daily);
        s.load_recap(RecapKind::Daily, now.clone());
    });
    let daily_id = match rt.state.recaps.report.as_ref().unwrap().usage {
        RecapUsage::Loading(id) => id,
        _ => panic!("daily recap should start loading usage"),
    };
    rt.frame(0.06);
    assert!(rt.find("recap-loading").is_some(), "daily update must show loading gate");
    assert!(shows_text(&rt, "Loading daily update…"));
    assert!(rt.find("daily-hero").is_none(), "partial daily hero stays hidden while loading");

    // Usage arrives while PRs are still loading on an empty list -> still holds loading gate.
    let daily_summary = UsageSummary {
        time_zone: "Asia/Kuala_Lumpur".into(),
        since_day: "2026-12-21".into(),
        until_day: "2026-12-21".into(),
        buckets: Vec::new(),
        ..Default::default()
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RecapUsageLoaded {
            id: daily_id,
            summary: Some(Box::new(daily_summary.clone())),
        });
    });
    rt.frame(0.08);
    assert!(
        rt.find("recap-loading").is_some(),
        "daily update must still wait while initial empty PR list is loading"
    );

    // PR load settles -> full daily update reveals all at once.
    rt.update(|s, _| {
        s.pr_refresh_received_batches = s.pr_refresh_expected_batches;
    });
    rt.frame(0.10);
    assert!(rt.find("recap-loading").is_none());
    assert!(rt.find("daily-hero").is_some());
    assert!(rt.find("recap-projects").is_some());

    // 3. Failure / unavailable never leaves the dialog stuck on the loading spinner.
    rt.update(|s, _| {
        s.active_modal = ActiveModal::Recap(RecapKind::Weekly);
        let req = Uuid::new_v4();
        s.recaps.report.as_mut().unwrap().kind = RecapKind::Weekly;
        s.recaps.report.as_mut().unwrap().usage = RecapUsage::Loading(req);
        s.apply_event(ClientEvent::RecapUsageLoaded {
            id: req,
            summary: None,
        });
    });
    rt.frame(0.12);
    assert!(rt.find("recap-loading").is_none(), "failed fetch must exit loading gate");
    assert!(rt.find("recap-retry").is_some(), "failed weekly fetch offers retry");
}

#[test]
fn daily_recap_renders_project_hubs_pr_status_counts_and_single_line_titles() {
    use crate::protocol::{Prompt, PullRequestEntry, RunInterval, ThreadActivity};

    let mut s = connected();
    s.threads[0].title = "2 ideas i have:\n- daily update after r3 went to sleep".into();
    s.threads[0].updated_at = "2026-12-21T15:00:00+08:00".into();

    let day_start = "2026-12-21T09:00:00+08:00"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    let mut act = ThreadActivity::default();
    act.prompts.insert(
        "p1".into(),
        Prompt {
            at_ms: day_start,
            words: 42,
            mobile: Some(true),
        },
    );
    act.prompts.insert(
        "p2".into(),
        Prompt {
            at_ms: day_start + 10 * 60_000,
            words: 30,
            mobile: Some(false),
        },
    );
    act.runs.insert(
        "r1".into(),
        RunInterval {
            start_ms: day_start,
            end_ms: day_start + 120 * 60_000,
        },
    );
    let tid = s.threads[0].id.clone();
    s.recent_activity
        .environments
        .entry(s.environment.environment_id.clone())
        .or_default()
        .insert(tid, act);

    s.pull_requests.clear();
    s.pull_requests.push(PullRequestEntry {
        state: "merged".into(),
        additions: 320,
        deletions: 45,
        updated_at: "2026-12-21T14:00:00+08:00".into(),
        merged_at: Some("2026-12-21T14:00:00+08:00".into()),
        ..test_pr("proj-t3code", "acme/orders-core-rs", 4201, "Ship fast daily recap")
    });
    s.pull_requests.push(PullRequestEntry {
        state: "closed".into(),
        updated_at: "2026-12-21T16:00:00+08:00".into(),
        closed_at: Some("2026-12-21T16:00:00+08:00".into()),
        ..test_pr("proj-t3code", "acme/orders-core-rs", 4202, "Abandon stale experiment")
    });
    s.pull_requests.push(PullRequestEntry {
        checks_state: Some("failing".into()),
        updated_at: "2026-12-22T08:00:00+08:00".into(),
        ..test_pr("proj-t3code", "acme/orders-core-rs", 4203, "Fix failing CI check")
    });
    s.pull_requests.push(PullRequestEntry {
        viewer_review_requested: true,
        updated_at: "2026-12-22T08:30:00+08:00".into(),
        ..test_pr("proj-connect", "acme/connect", 99, "Review relay handshake")
    });

    let mut report = RecapReport::new(RecapKind::Daily, local("2026-12-22T09:00"));
    report.measure_day(&s);
    report.usage = RecapUsage::Ready(Box::new(
        serde_json::from_value(serde_json::json!({
            "sinceDay": "2026-12-21",
            "untilDay": "2026-12-21",
            "buckets": [{
                "day": "2026-12-21",
                "provider": "antigravity",
                "model": "gemini-4-neon",
                "sessions": 4,
                "records": 10,
                "costUsd": 42.50,
                "totals": {
                    "uncachedInputTokens": 100000,
                    "cachedInputTokens": 900000,
                    "outputTokens": 50000
                }
            }]
        }))
        .unwrap(),
    ));
    let counts = report.pr_status_counts(&s);
    assert_eq!(counts.open(), 2);
    assert_eq!(counts.fix, 1);
    assert_eq!(counts.review, 1);
    assert_eq!(counts.merged_yesterday, 1);
    assert_eq!(counts.closed_yesterday, 1);
    assert_eq!(report.hourly_work.len(), 24);
    assert_eq!(report.work.ratio(), Some(12.0));

    s.active_modal = ActiveModal::Recap(RecapKind::Daily);
    s.recaps.report = Some(report);

    let mut rt = mount_sized(s, 1100.0, 900.0);
    assert!(rt.find("daily-hero").is_some());
    assert!(rt.find("daily-stat-threads").is_some());
    assert!(rt.find("daily-stat-agent").is_some());
    assert!(rt.find("daily-leverage-pill").is_some());
    assert!(rt.find("daily-stat-tokens").is_some());
    assert!(rt.find("daily-stat-shipped").is_some());
    assert!(rt.find("daily-rhythm").is_some());
    assert!(rt.find("recap-project/proj-t3code").is_some());
    assert!(rt.find("recap-project/proj-connect").is_some());
    assert!(
        rt.find("recap-project/proj-t3code").unwrap().1
            < rt.find("recap-project/proj-connect").unwrap().1,
        "busiest / urgent project card must render above quieter projects"
    );
    assert!(rt.find("recap-project-prs/proj-t3code").is_some());
    assert!(shows_text(&rt, "12.0×"));
    assert!(shows_text(&rt, "2 open"));
    assert!(shows_text(&rt, "1 merged · 1 closed"));
    assert!(shows_text(&rt, "$42.50 · 90% cached"));
    assert!(shows_text(&rt, "1 fix"));
    assert!(shows_text(&rt, "1 merged"));
    assert!(shows_text(&rt, "1 closed"));
    // Multiline thread title must be collapsed onto a single line without embedded newlines.
    assert!(shows_text(
        &rt,
        "2 ideas i have: - daily update after r3 went to sleep"
    ));
    assert!(!visible_texts(&rt)
        .iter()
        .any(|t| t.contains("2 ideas i have:") && t.contains('\n')));

    // Clicking a project's PR pill strip routes to the Pull Requests tab filtered to that project.
    rt.click("recap-project-prs/proj-t3code");
    rt.frame(0.02);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    assert!(rt.state.pr_filter_project_ids.contains("proj-t3code"));
}

#[test]
fn daily_recap_moves_umbrella_home_project_multi_repo_prs_to_other_repositories() {
    use crate::protocol::{ProjectShell, PullRequestEntry};

    let mut s = connected();
    // Simulate a home/umbrella folder project (e.g. `/Users/demo`, parent of `/Users/demo/code/t3code`)
    // receiving unmatched PRs across multiple external GitHub repositories.
    s.projects.push(ProjectShell {
        id: "proj-home".into(),
        title: "demo".into(),
        workspace_root: "/Users/demo".into(),
        ..Default::default()
    });
    s.pull_requests.clear();
    s.pull_requests.push(PullRequestEntry {
        checks_state: Some("failing".into()),
        updated_at: "2026-12-22T08:00:00+08:00".into(),
        ..test_pr("proj-t3code", "t3tools/t3code", 101, "Real workspace PR")
    });
    s.pull_requests.push(PullRequestEntry {
        viewer_review_requested: true,
        updated_at: "2026-12-22T08:15:00+08:00".into(),
        ..test_pr("proj-home", "acme/payments-api", 519, "External payments-api PR")
    });
    s.pull_requests.push(PullRequestEntry {
        viewer_review_requested: true,
        updated_at: "2026-12-22T08:20:00+08:00".into(),
        ..test_pr("proj-home", "acme/legacy-svn", 25105, "External legacy PR")
    });

    let mut report = RecapReport::new(RecapKind::Daily, local("2026-12-22T09:00"));
    report.measure_day(&s);
    s.active_modal = ActiveModal::Recap(RecapKind::Daily);
    s.recaps.report = Some(report);

    let rt = mount_sized(s, 1100.0, 900.0);
    assert!(
        rt.find("recap-project/proj-home").is_none(),
        "umbrella/home folder carrying multi-repo PRs must not render as a project card"
    );
    assert!(rt.find("recap-project/proj-t3code").is_some());
    assert!(rt.find("recap-project/__other_repos__").is_some());
    assert!(
        rt.find("recap-project/proj-t3code").unwrap().1
            < rt.find("recap-project/__other_repos__").unwrap().1,
        "real projects must appear above Other repositories"
    );
    assert!(shows_text(&rt, "Other repositories"));
    assert!(shows_text(&rt, "To review  ·  acme/payments-api#519"));
}

#[test]
fn daily_update_groups_what_needs_you_and_scrolls_each_side_alone() {
    let mut s = connected();
    s.open_modal(ActiveModal::Recap(RecapKind::Daily));
    s.recaps.report = Some(RecapReport::new(
        RecapKind::Daily,
        local("2026-12-19T08:30"),
    ));
    let base = s
        .threads
        .iter()
        .find(|t| t.id == "thr-rune-port")
        .unwrap()
        .clone();
    for i in 0..14 {
        s.threads.push(ThreadShell {
            id: format!("extra-{i}"),
            title: format!("Extra {i}"),
            status: if i < 9 { "failed" } else { "completed" }.into(),
            ..base.clone()
        });
    }
    s.thread_completed_unseen.insert("extra-13".into());
    s.scheduled_tasks[0].next_run_at = Some("2026-12-19T09:00:00+08:00".into());
    let mut rt = mount_sized(s, 940.0, 620.0);
    for heading in [
        "Saturday, December 19",
        "YESTERDAY",
        "WHAT’S AHEAD",
        "DAY RHYTHM",
    ] {
        assert!(shows_text(&rt, heading), "missing {heading}");
    }
    assert!(rt.find("daily-hero").is_some());
    assert!(rt.find("recap-projects").is_some());
    assert!(rt.find("recap-next/extra-13").is_some(), "unread completion shown");
    assert!(rt.find("recap-next/extra-12").is_none(), "finished and read omitted");

    let (dx, dy, dw, dh) = rect_of(&rt, "recap-dialog-card")
        .or_else(|| rect_of(&rt, "daily-hero"))
        .unwrap();
    assert!(
        (0.0..620.0).contains(&dy),
        "daily update opens inside the smallest window"
    );
    let top = |rt: &Runtime<AppState>, key: &str| rect_of(rt, key).unwrap().1;
    let hero_before = top(&rt, "daily-hero");
    rt.wheel(dx + dw * 0.5, (dy + dh * 0.5).min(560.0), -220.0);
    for _ in 0..30 {
        rt.frame(TICK);
    }
    assert!(
        top(&rt, "daily-hero") < hero_before,
        "daily update body scrolls smoothly under the pointer"
    );
}

#[test]
fn wake_banner_counts_what_the_daily_update_lists() {
    let mut s = connected();
    let done = s
        .threads
        .iter_mut()
        .find(|t| t.id == "thr-rune-port")
        .unwrap();
    done.status = "completed".into();
    s.thread_completed_unseen.insert("thr-rune-port".into());
    wake(&mut s, "2026-12-19T01:00", "2026-12-19T08:00");
    let rt = mount(s);
    assert!(shows_text(&rt, "3 things need you"));
    assert!(shows_text(&rt, "1 ready to read  ·  3 threads yesterday"));
}

#[test]
fn weekly_recap_charts_each_day_and_says_when_a_week_was_quiet() {
    let mut s = connected();
    apply_scene(&mut s, "weekly-recap");
    let report = s.recaps.report.as_ref().unwrap();
    assert_eq!(report.days.len(), 7);
    assert_eq!(
        report.days.iter().map(|d| d.agent_ms).sum::<i64>(),
        report.work.agent_ms
    );
    let mut rt = mount_sized(s, 940.0, 620.0);
    assert!(shows_text(&rt, "December 14 – 20"));
    assert!(rt.find("weekly-chart-readout").is_none());
    // Thursday is the fourth of seven days.
    let (x, y, w, h) = rect_of(&rt, "weekly-chart").unwrap();
    rt.pointer_move(x + w * 3.5 / 7.0, y + h * 0.5);
    rt.frame(0.02);
    assert_eq!(rt.state.recaps.report.as_ref().unwrap().hover_day, Some(3));
    assert!(shows_text(&rt, "Thu, Dec 17"));
    assert!(shows_text(&rt, "3h 00m"));
    assert!(shows_text(&rt, "9h 45m"));
    rt.pointer_move(1.0, 1.0);
    rt.frame(0.04);
    assert!(rt.find("weekly-chart-readout").is_none());

    rt.update(|s, _| {
        s.threads.clear();
        s.archived_threads.clear();
        s.recaps.report = Some(RecapReport::new(
            RecapKind::Weekly,
            local("2027-01-04T08:30"),
        ));
    });
    rt.frame(0.06);
    assert!(shows_text(&rt, "December 28 – January 3"));
    assert!(shows_text(&rt, "No thread activity last week"));
    assert!(rt.find("weekly-hero").is_none());
    assert!(rt.find("weekly-totals").is_none());
}

#[test]
fn weekly_share_copies_and_saves_the_preview_only() {
    let mut s = connected();
    apply_scene(&mut s, "weekly-recap");
    let mut rt = mount_sized(s, 940.0, 620.0);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    assert!(shows_text(&rt, "Weekly recap"));
    assert!(shows_text(&rt, "12h 30m"));
    assert!(shows_text(&rt, "45h 00m"));
    assert!(shows_text(&rt, "3.6×"));
    rt.click("weekly-share-open");
    rt.frame(0.01);
    let until = Instant::now() + Duration::from_secs(30);
    while !rt.state.recaps.poll_share() {
        assert!(matches!(
            rt.state.recaps.report.as_ref().unwrap().share,
            Some(SharePreview::Rendering(_))
        ));
        assert!(Instant::now() < until, "rendering timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    rt.update(|_, _| {});
    rt.frame(0.025);
    assert!(rt.find("weekly-share-image").is_some());
    assert!(rt.find("weekly-share-x").is_some());
    assert!(rt.find("weekly-activity").is_none());
    assert!(clipboard.content().is_none());
    rt.click("weekly-share-copy");
    rt.frame(0.025);
    let contents = clipboard.content().unwrap();
    assert!(contents.text().is_empty());
    let copied = contents.image().unwrap();
    // X shows a 16:9 image whole.
    assert_eq!(copied.size(), (1600, 900));
    let decoded =
        rune_codecs::png::decode_rgba8(copied.png(), rune_codecs::DecodeLimits::default()).unwrap();
    let Some(SharePreview::Ready(image)) = &rt.state.recaps.report.as_ref().unwrap().share else {
        panic!()
    };
    assert!(decoded.pixels == image.preview.rgba());
    rt.click("weekly-share-save");
    rt.frame(0.025);
    rt.resolve_file_dialog(None).unwrap();
    rt.frame(0.025);
    rt.click("weekly-share-save");
    let path = std::env::temp_dir().join(format!("r3-test-{}.png", Uuid::new_v4()));
    rt.frame(0.025);
    rt.resolve_file_dialog(Some(path.clone())).unwrap();
    rt.frame(0.025);
    let saved = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(saved, copied.png());
    assert!(rt.find("share-time").is_some());
    rt.click("share-tokens");
    rt.frame(0.025);
    assert!(!rt.state.recaps.report.as_ref().unwrap().share_time);
    rt.click("weekly-share-back");
    rt.frame(0.025);
    assert!(rt.find("weekly-activity").is_some());
    assert!(rt.state.recaps.report.as_ref().unwrap().share.is_none());
}

#[test]
fn weekly_work_uses_authored_prompts_and_sums_concurrent_runs_once() {
    let mut s = connected();
    let project: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "messages":[
            {"id":"a","role":"user","createdBy":"user","creationSource":"web","createdAt":"2026-12-13T16:00:00Z","text":"private content"},
            {"id":"b","role":"user","createdBy":"user","creationSource":"mobile","createdAt":"2026-12-13T16:15:00Z","text":"from   my\nphone"},
            {"id":"c","role":"user","createdBy":"user","creationSource":"web","createdAt":"2026-12-14T16:00:00Z","text":"second day"},
            {"id":"d","role":"user","createdBy":"user","creationSource":"web","createdAt":"2026-12-20T15:59:00Z","text":"Sunday"},
            {"id":"next","role":"user","createdBy":"user","creationSource":"mobile","createdAt":"2026-12-20T16:00:00Z","text":"next Monday"},
            {"id":"bot","role":"user","createdBy":"agent","createdAt":"2026-12-14T00:00:00Z"},
            {"id":"task","role":"user","createdBy":"user","scheduledTaskId":"auto","createdAt":"2026-12-14T00:00:00Z"},
            {"id":"fork","threadId":"other","role":"user","createdBy":"user","createdAt":"2026-12-14T00:00:00Z"},
            {"id":"legacy","role":"user","createdAt":"2026-12-14T00:00:00Z"}
        ],
        "runs":[
            {"id":"r1","status":"completed","startedAt":"2026-12-13T15:30:00Z","completedAt":"2026-12-13T16:30:00Z"},
            {"id":"r2","status":"interrupted","startedAt":"2026-12-20T15:55:00Z","completedAt":"2026-12-20T16:30:00Z"},
            {"id":"queued","status":"cancelled","requestedAt":"2026-12-14T00:00:00Z","completedAt":"2026-12-14T01:00:00Z"},
            {"id":"reversed","status":"completed","startedAt":"2026-12-14T00:01:00Z","completedAt":"2026-12-14T00:00:00Z"},
            {"id":"rollback","status":"rolled_back","startedAt":"2026-12-14T00:00:00Z","completedAt":"2026-12-17T01:00:00Z"}
        ]
    })).unwrap();
    let data = crate::protocol::ThreadActivity::from_projection("a", &project);
    assert_eq!((data.prompts.len(), data.runs.len()), (5, 2));
    let mut copy = data.clone();
    assert!(!copy.merge(data.clone()));
    let history = s
        .recent_activity
        .environments
        .entry(s.environment.environment_id.clone())
        .or_default();
    history.insert("a".into(), data);
    let second = serde_json::from_value(serde_json::json!({
        "messages":[{"id":"e","role":"user","createdBy":"user","creationSource":"web","createdAt":"2026-12-13T16:05:00Z","text":"also here"}],
        "runs":[{"id":"r3","status":"completed","startedAt":"2026-12-13T16:05:00Z","completedAt":"2026-12-13T16:15:00Z"}]
    })).unwrap();
    history.insert(
        "b".into(),
        crate::protocol::ThreadActivity::from_projection("b", &second),
    );
    s.threads = vec![
        ThreadShell {
            latest_run_id: Some("r1".into()),
            latest_run_started_at: Some("2026-12-13T15:30:00Z".into()),
            latest_run_completed_at: Some("2026-12-13T16:30:00Z".into()),
            ..test_thread("a", "", "")
        },
        test_thread("b", "", ""),
    ]
    .into();
    let encoded = serde_json::to_string(&s.recent_activity).unwrap();
    assert!(!encoded.contains("private content"));
    s.recent_activity = serde_json::from_str(&encoded).unwrap();
    let mut report = RecapReport::new(RecapKind::Weekly, local("2026-12-22T08:30"));
    report.measure_week(&s);
    let w = report.work;
    assert_eq!((w.prompts, w.mobile, w.words), (5, Some(1), 10));
    assert_eq!((w.days, w.streak), (3, 2));
    assert_eq!(w.human_ms, 15 * 60_000);
    assert_eq!(w.agent_ms, 45 * 60_000);
    assert_eq!(w.ratio(), Some(3.0));
    assert_eq!(report.activity(&s).len(), 2);
    s.environment.environment_id = "other".into();
    s.threads[0].latest_run_id = None;
    report.measure_week(&s);
    assert_eq!(report.work, WorkStats::default());
    assert_eq!(report.work.ratio(), None);
}

#[test]
fn weekly_work_ignores_locally_inferred_completion_times() {
    let mut s = connected();
    let observed = "2026-12-15T08:00:00Z".to_owned();
    s.threads = vec![ThreadShell {
        latest_run_id: Some("overnight".into()),
        latest_run_started_at: Some("2026-12-14T23:00:00Z".into()),
        latest_run_completed_at: Some(Box::<str>::from(observed.as_str())),
        ..test_thread("sleep", "", "")
    }]
    .into();
    s.observed_completed_at.insert("sleep".into(), observed);
    let mut report = RecapReport::new(RecapKind::Weekly, local("2026-12-22T08:30"));
    report.measure_week(&s);
    assert_eq!(report.work.agent_ms, 0);
    s.threads[0].latest_run_completed_at = Some("2026-12-14T23:07:00Z".into());
    report.measure_week(&s);
    assert_eq!(report.work.agent_ms, 7 * 60_000);
}

#[test]
fn weekly_work_keeps_missing_devices_and_isolated_prompt_time_unknown() {
    let mut s = connected();
    let thread = s.threads.iter().find(|t| t.is_listed()).unwrap();
    let projection = serde_json::from_value(serde_json::json!({
        "messages":[
            {"id":"m1","role":"user","createdBy":"user","createdAt":"2026-12-14T09:00:00Z"},
            {"id":"m2","role":"user","createdBy":"user","createdAt":"2026-12-14T09:15:01Z","creationSource":"web"}
        ],
        "runs":[{"id":"run","status":"completed","startedAt":"2026-12-14T09:00:00Z","completedAt":"2026-12-14T09:03:00Z"}]
    })).unwrap();
    let activity = crate::protocol::ThreadActivity::from_projection(&thread.id, &projection);
    s.recent_activity
        .environments
        .entry(s.environment.environment_id.clone())
        .or_default()
        .insert(thread.id.clone(), activity);
    let mut report = RecapReport::new(RecapKind::Weekly, local("2026-12-22T08:30"));
    report.measure_week(&s);
    assert_eq!(report.work.prompts, 2);
    assert_eq!(report.work.mobile, None);
    assert_eq!(report.work.human_ms, 0);
    assert_eq!(report.work.ratio(), None);
}

#[test]
fn usage_activity_tracks_the_selected_window_even_without_provider_data() {
    use crate::protocol::{Prompt, RunInterval, ThreadActivity};
    let mut s = connected();
    s.switch_tab(WorkspaceTab::Usage);
    s.usage_summary = std::sync::Arc::new(UsageSummary::default());
    let now = jiff::Timestamp::now().as_millisecond();
    let mut activity = ThreadActivity::default();
    for age in [0, 4, 20, 80, 95] {
        let start_ms = now - age * 86_400_000 - 3_600_000;
        for i in 0..2 {
            activity.prompts.insert(
                format!("{age}-{i}"),
                Prompt {
                    at_ms: start_ms + i * 300_000,
                    words: 2,
                    mobile: Some(i == 0),
                },
            );
        }
        activity.runs.insert(
            age.to_string(),
            RunInterval {
                start_ms,
                end_ms: start_ms + 900_000,
            },
        );
    }
    let event = |activity| ClientEvent::RecapActivity {
        environment_id: "demo-local".into(),
        thread_id: "thr-rune-port".into(),
        activity,
    };
    s.apply_event(event(activity));
    assert_eq!(
        s.recent_activity.environments["demo-local"]["thr-rune-port"]
            .prompts
            .len(),
        8
    );

    let mut rt = mount_sized(s, 1110.0, 840.0);
    rt.click("usage-metric-activity");
    rt.frame(0.02);
    assert!(rt.find("usage-provider-filters").is_none());
    assert!(rt.find("activity-totals").is_some());
    assert!(rt.find("activity-breakdown").is_some());
    assert!(shows_text(&rt, "3.0×"));
    assert!(shows_text(&rt, "Time by day"));
    let (x, y, w, h) = rect_of(&rt, "usage-chart-canvas").unwrap();
    rt.pointer_move(x + w * 0.5, y + h * 0.5);
    rt.frame(0.02);
    assert!(rt.find("usage-chart-readout").is_some());

    for (key, periods, groups) in [
        ("usage-win-24h", 24, 1),
        ("usage-win-7d", 7, 2),
        ("usage-win-30d", 30, 3),
        ("usage-win-90d", 90, 4),
    ] {
        rt.click(key);
        rt.frame(0.02);
        let activity = rt.state.usage_activity.get().unwrap();
        assert_eq!(activity.periods.len(), periods);
        assert_eq!(activity.total.prompts, groups * 2);
        assert_eq!(activity.total.mobile, Some(groups));
        assert_eq!(activity.total.words, groups * 4);
        assert_eq!(activity.total.human_ms, groups as i64 * 300_000);
        assert_eq!(activity.total.agent_ms, groups as i64 * 900_000);
        assert_eq!(activity.worktrees, 1);
        assert_eq!(shows_text(&rt, "Time by hour"), periods == 24);
    }

    let mut next = ThreadActivity::default();
    next.prompts.insert(
        "later".into(),
        Prompt {
            at_ms: now,
            words: 3,
            mobile: Some(false),
        },
    );
    rt.update(|s, _| s.apply_event(event(next)));
    rt.frame(0.02);
    assert_eq!(rt.state.usage_activity.get().unwrap().total.prompts, 9);
    rt.click("usage-metric-cost");
    rt.frame(0.02);
    assert!(rt.find("usage-activity").is_none());
    assert!(rt.find("usage-empty-refresh").is_some());
}

#[test]
fn usage_activity_splits_time_at_local_midnight_and_hourly_window_edges() {
    use crate::protocol::{ThreadActivity, UsageWindowBounds};
    let mut s = connected();
    let projection = serde_json::from_value(serde_json::json!({
        "messages":[
            {"id":"a","role":"user","createdBy":"user","createdAt":"2026-03-08T04:55:00Z"},
            {"id":"b","role":"user","createdBy":"user","createdAt":"2026-03-08T05:05:00Z"}
        ],
        "runs":[
            {"id":"cross","status":"completed","startedAt":"2026-03-08T04:50:00Z","completedAt":"2026-03-09T04:10:00Z"}
        ]
    })).unwrap();
    s.recent_activity
        .environments
        .entry("demo-local".to_owned())
        .or_default()
        .insert(
            "thr-rune-port".into(),
            ThreadActivity::from_projection("thr-rune-port", &projection),
        );
    let mut bounds = UsageWindowBounds {
        since_day: "2026-03-07".into(),
        until_day: "2026-03-08".into(),
        time_zone: "America/New_York".into(),
        resolution: "day".into(),
        ..Default::default()
    };
    let daily = UsageActivity::for_window(&s, &bounds).unwrap();
    assert_eq!(daily.periods.len(), 2);
    assert_eq!((daily.total.days, daily.total.streak), (2, 2));
    assert_eq!(daily.periods[0].stats.human_ms, 5 * 60_000);
    assert_eq!(daily.periods[1].stats.human_ms, 5 * 60_000);
    assert_eq!(daily.periods[0].stats.agent_ms, 10 * 60_000);
    assert_eq!(daily.periods[1].stats.agent_ms, 23 * 3_600_000);
    bounds.resolution = "hour".into();
    bounds.since_time = Some("2026-03-08T04:02:00Z".into());
    bounds.until_time = Some("2026-03-09T04:02:00Z".into());
    let hourly = UsageActivity::for_window(&s, &bounds).unwrap();
    assert_eq!(hourly.periods.len(), 24);
    assert_eq!(hourly.periods[0].stats.human_ms, 7 * 60_000);
    assert_eq!(hourly.periods[1].stats.human_ms, 3 * 60_000);
    assert_eq!(hourly.periods[0].stats.agent_ms, 12 * 60_000);
    assert_eq!(hourly.total.agent_ms, 23 * 3_600_000 + 12 * 60_000);
}

#[test]
fn usage_activity_uses_current_sessions_and_fits_small_windows() {
    let mut s = connected();
    apply_scene(&mut s, "usage-activity");
    let mut stale = (*s.usage_summary).clone();
    stale.since_day = "2026-11-19".into();
    stale.sources.clear();
    s.apply_event(ClientEvent::UsageSummaryLoaded(Box::new(stale)));
    assert_eq!(s.usage_summary.distinct_sessions(), 47);
    let rt = mount_sized(s, 700.0, 820.0);
    assert!(shows_text(&rt, "47"));
    assert!(shows_text(&rt, "3.6×"));
    for key in [
        "usage-refresh",
        "usage-metric-toggle",
        "usage-window-toggle",
        "usage-chart-canvas",
    ] {
        let (x, _, w, _) = rect_of(&rt, key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(x >= 0.0 && x + w <= 700.0, "{key} overflows the window");
    }
}

#[test]
fn wake_recap_survives_offline_wake_and_same_env_reconnect_and_refreshes_threads() {
    let reconnect_event = |s: &AppState| ClientEvent::Connected {
        base_url: "http://localhost".into(),
        descriptor: Box::new(s.environment.clone()),
        bearer_token: String::new(),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: true,
    };

    // 1. Overnight wake while Offline: morning return is queued and delivered once Connected +
    //    ShellLoaded bring the environment back online (not discarded by `!connection.is_live()`).
    let mut s = connected();
    s.connected_via_t3_connect = true;
    s.recap_power_at(WillSleep, local("2026-12-23T01:30"));
    s.connection = ConnectionState::Offline {
        label: "Demo".into(),
        detail: "Network unavailable".into(),
    };
    s.recap_power_at(DidWake { user: true }, local("2026-12-23T11:30"));
    assert!(s.recaps.notice.is_none(), "offline wake defers until live");
    s.apply_event(reconnect_event(&s));
    s.threads = vec![ThreadShell {
        created_at: "2026-12-22T10:00:00+08:00".into(),
        updated_at: "2026-12-22T15:00:00+08:00".into(),
        ..test_thread("thr-yesterday", "", "")
    }]
    .into();
    s.on_recap_shell_loaded(local("2026-12-23T11:30"));
    let notice = s.recaps.notice.as_ref().expect("deferred wake notice must appear once live");
    assert_eq!(notice.threads, 1);
    assert!(notice.weekly);
    assert_eq!(s.persisted.recap_wake_days["demo-local"], "2026-12-23");

    // 2. Wake while still Connected followed immediately by same-environment reconnect (e.g.
    //    expired T3 Connect DPoP token renewed by WakeProbe): notice must NOT be wiped, and a
    //    subsequent ShellLoaded refreshes its thread count.
    let mut s = connected();
    s.connected_via_t3_connect = true;
    s.threads.clear();
    wake(&mut s, "2026-12-23T01:30", "2026-12-23T11:30");
    assert_eq!(s.recaps.notice.as_ref().expect("immediate notice").threads, 0);
    s.apply_event(reconnect_event(&s));
    assert!(
        s.recaps.notice.is_some(),
        "same-environment reconnect must not wipe an active wake notice"
    );
    s.threads = vec![
        ThreadShell {
            created_at: "2026-12-22T14:00:00+08:00".into(),
            updated_at: "2026-12-22T14:00:00+08:00".into(),
            ..test_thread("thr-a", "", "")
        },
        ThreadShell {
            created_at: "2026-12-23T01:15:00+08:00".into(),
            updated_at: "2026-12-23T01:15:00+08:00".into(),
            ..test_thread("thr-b", "", "")
        },
    ]
    .into();
    s.on_recap_shell_loaded(local("2026-12-23T11:31"));
    assert_eq!(
        s.recaps.notice.as_ref().expect("notice refreshed").threads,
        2,
        "ShellLoaded should refresh overnight thread count on an active wake notice"
    );

    // 3. Dark wake triggering a same-environment reconnect overnight must preserve `away_since`.
    let mut s = connected();
    s.connected_via_t3_connect = true;
    s.recap_power_at(WillSleep, local("2026-12-23T01:30"));
    s.recap_power_at(DidWake { user: false }, local("2026-12-23T06:00"));
    s.apply_event(reconnect_event(&s));
    s.recap_power_at(WillSleep, local("2026-12-23T06:01"));
    assert!(s.recaps.notice.is_none());
    s.recap_power_at(DidWake { user: true }, local("2026-12-23T11:30"));
    assert!(
        s.recaps.notice.is_some(),
        "overnight reconnect during dark wake must not clear sleep start time"
    );
}

#[test]
fn wake_recap_triggers_on_morning_cold_launch_and_overnight_focus_return() {
    // 1. Fresh morning launch using persisted `last_active_epoch_secs` from the prior workday.
    let mut s = connected();
    s.persisted.last_active_epoch_secs = Some(local("2026-12-23T01:30").timestamp().as_second());
    s.on_recap_shell_loaded(local("2026-12-23T11:30"));
    assert!(
        s.recaps.notice.is_some(),
        "cold launch after an overnight break should offer the daily update once"
    );
    s.recaps.notice = None;
    s.on_recap_shell_loaded(local("2026-12-23T12:00"));
    assert!(s.recaps.notice.is_none(), "must not re-offer on the same day");

    // 2. Same-workday restart (<4h or same day) never triggers a morning launch recap.
    let mut s = connected();
    s.persisted.last_active_epoch_secs = Some(local("2026-12-23T08:00").timestamp().as_second());
    s.on_recap_shell_loaded(local("2026-12-23T13:00"));
    assert!(s.recaps.notice.is_none());

    // 3. Returning focus after an overnight display-only sleep (no WillSleep/ScreenLocked).
    let mut s = connected();
    s.recap_focus_at(false, local("2026-12-23T01:30"));
    s.recap_focus_at(true, local("2026-12-23T11:30"));
    assert!(
        s.recaps.notice.is_some(),
        "focusing after an overnight away gap should offer the daily update"
    );

    // 4. When WillSleep IS recorded later than window unfocus, trust the actual sleep start time
    //    so a <4h sleep does not falsely trigger from an earlier unfocus.
    let mut s = connected();
    s.recap_focus_at(false, local("2026-12-22T23:00"));
    s.recap_power_at(WillSleep, local("2026-12-23T02:00"));
    s.recap_focus_at(true, local("2026-12-23T05:15"));
    assert!(
        s.recaps.notice.is_none(),
        "3h15m actual sleep must not trigger even if the window lost focus earlier"
    );
}

#[test]
fn wake_recap_defers_unfocused_wake_catches_focused_idle_and_recovers_missing_timestamp() {
    // 1. Overnight wake while r3 is unfocused must NOT burn `recap_wake_days` unseen;
    //    it waits until the user actually focuses r3.
    let mut s = connected();
    s.window_focused = false;
    s.recap_power_at(WillSleep, local("2026-12-24T03:04"));
    s.recap_power_at(DidWake { user: true }, local("2026-12-24T10:07"));
    assert!(
        s.recaps.notice.is_none(),
        "background wake must wait until window is focused"
    );
    assert!(
        s.persisted.recap_wake_days.is_empty(),
        "unfocused wake must not burn today's wake day before the user sees r3"
    );
    s.window_focused = true;
    s.recap_focus_at(true, local("2026-12-24T10:15"));
    assert!(
        s.recaps.notice.is_some(),
        "focusing r3 must deliver the deferred background wake notice"
    );
    assert_eq!(s.persisted.recap_wake_days["demo-local"], "2026-12-24");

    // 2. Staying focused overnight with no WillSleep or unfocus event still triggers on first
    //    morning interaction.
    let mut s = connected();
    s.recap_activity_at(local("2026-12-24T03:04"));
    assert!(s.recaps.notice.is_none());
    s.recap_activity_at(local("2026-12-24T10:07"));
    assert!(
        s.recaps.notice.is_some(),
        "overnight idle gap while window remained focused must offer the daily update"
    );

    // 3. Cold morning launch when `last_active_epoch_secs` was lost (e.g. process killed without
    //    clean quit) still offers today's update when `recap_wake_days` is from an earlier day.
    let mut s = connected();
    s.persisted
        .recap_wake_days
        .insert("demo-local".into(), "2026-12-23".into());
    s.persisted.last_active_epoch_secs = None;
    s.on_recap_shell_loaded(local("2026-12-24T10:10"));
    assert!(
        s.recaps.notice.is_some(),
        "missing last_active_epoch_secs must still trigger on a new workday"
    );

    // 4. Losing focus before initial ShellLoaded must not overwrite yesterday's persisted timestamp.
    let mut s = connected();
    let yesterday = local("2026-12-24T03:04").timestamp().as_second();
    s.persisted.last_active_epoch_secs = Some(yesterday);
    s.window_focused = false;
    s.recap_focus_at(false, local("2026-12-24T10:05"));
    assert_eq!(
        s.persisted.last_active_epoch_secs,
        Some(yesterday),
        "pre-connect focus loss must not clobber yesterday's timestamp"
    );
    s.on_recap_shell_loaded(local("2026-12-24T10:06"));
    assert!(s.recaps.notice.is_none(), "still unfocused");
    s.window_focused = true;
    s.recap_focus_at(true, local("2026-12-24T10:07"));
    assert!(s.recaps.notice.is_some(), "delivered on focus");
}

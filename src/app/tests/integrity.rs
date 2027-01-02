#![forbid(unsafe_code)]

//! Usage, pull requests, issues and automations say what the server said: no numbers of another
//! range, no merge that didn't happen, no form lost to a failure, and nothing loading for good.

use std::sync::mpsc::Receiver;

use serde_json::json;

pub(super) use super::harness::{click, commands, live, settle};
use super::harness::{apply_scene, forget, mount_sized, says};
use super::*;
use crate::app::automations::parse_interval_minutes;
use crate::client::ClientCommand;
use crate::protocol::{
    IssueEntry, IssueListResult, IssueState, MergeOutcome, PullRequestActivity,
    PullRequestDiffResult, PullRequestListResult, UsageBucket, WorkflowQuestion,
    WorkflowRunsSnapshot,
};
use crate::ui::pr_detail_view::PrGate;

pub(super) const PR: &str = "t3tools/t3code#3795";
pub(super) const OTHER_PR: &str = "pingdotgg/t3code#415";

pub(super) fn on_tab(tab: WorkspaceTab) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.switch_tab(tab);
    (runtime(state), sent)
}

pub(super) fn runtime(state: AppState) -> Runtime<AppState> {
    let mut rt = mount_sized(state, 1360.0, 900.0);
    settle(&mut rt);
    rt
}

pub(super) fn apply(rt: &mut Runtime<AppState>, event: ClientEvent) {
    rt.update(move |s, _| s.apply_event(event));
    settle(rt);
}

/// Whether some text on screen contains `part`.
pub(super) fn reads(rt: &Runtime<AppState>, part: &str) -> bool {
    says(rt, part)
}
// Usage

pub(super) fn usage_for(state: &AppState, cost: f64) -> UsageSummary {
    let bounds = &state.usage_bounds;
    UsageSummary {
        since_day: bounds.since_day.clone(),
        until_day: bounds.until_day.clone(),
        time_zone: bounds.time_zone.clone(),
        buckets: vec![UsageBucket {
            day: bounds.until_day.clone(),
            provider: "codex".to_owned(),
            model: "gpt-6".to_owned(),
            cost_usd: cost,
            sessions: 1,
            ..UsageBucket::default()
        }],
        ..UsageSummary::default()
    }
}

/// Usage with 30 days of it loaded.
fn usage_page() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.usage_summary = std::sync::Arc::new(UsageSummary::default());
    state.usage_window = UsageWindow::Days30;
    state.usage_metric = UsageMetric::Cost;
    state.switch_tab(WorkspaceTab::Usage);
    (runtime(state), sent)
}

fn fail_usage(rt: &mut Runtime<AppState>, error: &str) {
    let bounds = rt.state.usage_bounds.clone();
    apply(
        rt,
        ClientEvent::UsageSummaryFailed {
            bounds: Box::new(bounds),
            error: error.to_owned(),
        },
    );
}

#[test]
fn usage_that_fails_to_load_says_so_and_tries_again() {
    let (mut rt, sent) = usage_page();
    assert_eq!(rt.state.usage_load(), UsageLoad::Loading);
    assert!(rt.find("usage-loading").is_some());
    assert!(!says(&rt, "$0.00"), "nothing is known yet, so nothing costs $0.00");

    fail_usage(&mut rt, "The usage reader crashed");
    assert!(!rt.state.usage_loading);
    assert!(rt.find("usage-loading").is_none());
    assert!(rt.find("usage-error").is_some());
    assert!(says(&rt, "The usage reader crashed"));
    assert!(!says(&rt, "$0.00"));

    forget(&sent);
    click(&mut rt, "usage-retry");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadUsageSummary { recap_id: None, .. }))
    );
    assert_eq!(rt.state.usage_load(), UsageLoad::Loading);

    let summary = usage_for(&rt.state, 12.5);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(summary)));
    assert!(rt.find("usage-error").is_none());
    assert!(says(&rt, "$12.50"));
}

#[test]
fn numbers_of_the_last_range_are_marked_until_the_new_one_loads() {
    let (mut rt, _sent) = usage_page();
    let month = usage_for(&rt.state, 30.0);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(month.clone())));
    assert!(rt.find("usage-stale").is_none());
    assert!(rt.find("usage-loading-indicator").is_none());
    let hero_y_before = rt.find("usage-hero").expect("usage hero before switch").1;
    let scroll_y_before = rt.find("usage-scroll").expect("usage scroll before switch").1;

    click(&mut rt, "usage-win-7d");
    assert_eq!(rt.state.usage_load(), UsageLoad::Stale(UsageWindow::Days30));
    assert!(rt.find("usage-stale").is_some());
    assert!(rt.find("usage-loading-indicator").is_some());
    assert!(says(&rt, "Showing 30 days until 7 days loads…"));
    let hero_y_loading = rt.find("usage-hero").expect("usage hero while loading").1;
    let scroll_y_loading = rt.find("usage-scroll").expect("usage scroll while loading").1;
    assert!(
        (hero_y_loading - hero_y_before).abs() < 0.5
            && (scroll_y_loading - scroll_y_before).abs() < 0.5,
        "loading state must not shift usage layout vertically: scroll {scroll_y_before} -> {scroll_y_loading}, hero {hero_y_before} -> {hero_y_loading}"
    );

    // The month answers late. It belongs to no range on screen.
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(month)));
    assert_eq!(rt.state.usage_load(), UsageLoad::Stale(UsageWindow::Days30));

    // A week that can't load doesn't leave the month's numbers under its name.
    fail_usage(&mut rt, "Too slow");
    assert!(rt.find("usage-stale").is_none());
    assert!(rt.find("usage-loading-indicator").is_none());
    assert!(says(&rt, "Couldn’t load usage for 7 days"));
    assert!(!says(&rt, "$30.00"));

    // The month is still there to go back to, also when it can't be brought up to date.
    click(&mut rt, "usage-win-30d");
    assert!(says(&rt, "$30.00"));
    fail_usage(&mut rt, "Too slow");
    assert!(says(&rt, "$30.00"));
    assert!(rt.find("usage-refresh-error").is_some());
}

#[test]
fn usage_loading_does_not_shift_layout_at_wrapped_header_widths() {
    let (mut state, _sent) = live();
    state.usage_summary = std::sync::Arc::new(UsageSummary::default());
    state.usage_window = UsageWindow::Days30;
    state.usage_metric = UsageMetric::Cost;
    state.switch_tab(WorkspaceTab::Usage);
    let mut rt = super::harness::mount_sized(state, 960.0, 760.0);
    let month = usage_for(&rt.state, 30.0);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(month)));

    let scroll_y_idle = rt.find("usage-scroll").expect("usage scroll idle").1;
    let hero_y_idle = rt.find("usage-hero").expect("usage hero idle").1;

    click(&mut rt, "usage-win-7d");
    assert!(rt.find("usage-loading-indicator").is_some());
    assert!(rt.find("usage-stale").is_some());

    let scroll_y_loading = rt.find("usage-scroll").expect("usage scroll loading").1;
    let hero_y_loading = rt.find("usage-hero").expect("usage hero loading").1;
    assert!(
        (scroll_y_loading - scroll_y_idle).abs() < 0.5
            && (hero_y_loading - hero_y_idle).abs() < 0.5,
        "wrapped header + stale notice must not push usage layout down while loading: \
         scroll {scroll_y_idle} -> {scroll_y_loading}, hero {hero_y_idle} -> {hero_y_loading}"
    );
}

/// Usage of a priced model, and of `free` models of another provider that have no price.
fn unpriced_usage(state: &AppState, free: usize) -> UsageSummary {
    let mut usage = usage_for(state, 30.0);
    usage.buckets[0].records = 4;
    usage.buckets[0].cache_savings_usd = 7.0;
    for i in 0..free {
        let mut bucket = usage.buckets[0].clone();
        bucket.provider = "opencode".to_owned();
        bucket.model = format!("house-model-{i}");
        bucket.cost_usd = 0.0;
        bucket.cache_savings_usd = 0.0;
        bucket.totals.output_tokens = 100;
        bucket.unpriced_records = bucket.records;
        usage.buckets.push(bucket);
    }
    usage
}

#[test]
fn a_cost_says_how_many_models_it_leaves_out() {
    let (mut rt, _sent) = usage_page();
    let all_priced = unpriced_usage(&rt.state, 0);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(all_priced)));
    assert!(reads(&rt, "$30.00") && !reads(&rt, "Priced only") && !reads(&rt, "unpriced"));

    let partly = unpriced_usage(&rt.state, 2);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(partly.clone())));
    let is_said = |rt: &Runtime<AppState>, line: &str| {
        rt.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some(line))
    };
    assert!(reads(&rt, "$30.00") && rt.find("usage-priced-only").is_some());
    assert!(is_said(&rt, "Priced only · 2 unpriced"));
    assert!(is_said(&rt, "Cache savings: Priced only · 2 unpriced") && reads(&rt, "$7.00"));
    // The provider without prices has no cost, which isn't the same as costing nothing.
    assert!(is_said(&rt, "—") && is_said(&rt, "200 tokens · 2 unpriced"));
    assert!(!reads(&rt, "$0.00"));

    // Tokens are complete, so only the costs beside them say so.
    click(&mut rt, "usage-metric-tokens");
    assert!(rt.find("usage-priced-only").is_none());
    assert!(reads(&rt, "of tokens · 2 unpriced") && !reads(&rt, "$0.00"));
    click(&mut rt, "usage-metric-cost");

    // A model that lost the price of some of its records is in the sum, if not whole.
    let mut some_records = unpriced_usage(&rt.state, 0);
    some_records.buckets[0].unpriced_records = 1;
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(some_records)));
    assert!(is_said(&rt, "Priced only") && reads(&rt, "$30.00"));

    let mut unknown = partly;
    unknown.buckets.remove(0);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(unknown)));
    assert!(is_said(&rt, "Priced only · 2 unpriced"));
    assert!(!reads(&rt, "$"), "nothing here has a price");
}

#[test]
fn usage_hero_summary_stays_clear_of_chart_axis() {
    let (mut rt, _sent) = usage_page();
    let bounds = rt.state.usage_bounds.clone();
    let mut summary = UsageSummary {
        since_day: bounds.since_day.clone(),
        until_day: bounds.until_day.clone(),
        time_zone: bounds.time_zone.clone(),
        buckets: vec![
            UsageBucket {
                day: bounds.until_day.clone(),
                provider: "antigravity".to_owned(),
                model: "gemini-4".to_owned(),
                cost_usd: 1_970.69,
                t3_cost_usd: Some(1_950.00),
                records: 10,
                sessions: 302,
                totals: crate::protocol::UsageTokenTotals {
                    cached_input_tokens: 5_000_000_000,
                    output_tokens: 510_000_000,
                    ..Default::default()
                },
                ..UsageBucket::default()
            },
            UsageBucket {
                day: bounds.until_day.clone(),
                provider: "antigravity".to_owned(),
                model: "gemini-unpriced".to_owned(),
                cost_usd: 0.0,
                records: 2,
                unpriced_records: 2,
                totals: crate::protocol::UsageTokenTotals {
                    output_tokens: 100_000,
                    ..Default::default()
                },
                ..UsageBucket::default()
            },
            UsageBucket {
                day: bounds.until_day.clone(),
                provider: "claude".to_owned(),
                model: "claude-opus".to_owned(),
                cost_usd: 805.38,
                t3_cost_usd: Some(800.00),
                records: 5,
                sessions: 104,
                totals: crate::protocol::UsageTokenTotals {
                    cached_input_tokens: 1_000_000_000,
                    ..Default::default()
                },
                ..UsageBucket::default()
            },
            UsageBucket {
                day: bounds.until_day.clone(),
                provider: "codex".to_owned(),
                model: "gpt-6".to_owned(),
                cost_usd: 424.69,
                t3_cost_usd: Some(411.98),
                records: 4,
                sessions: 103,
                totals: crate::protocol::UsageTokenTotals {
                    cached_input_tokens: 543_000_000,
                    ..Default::default()
                },
                ..UsageBucket::default()
            },
            UsageBucket {
                day: bounds.until_day.clone(),
                provider: "githubCopilot".to_owned(),
                model: "gpt-5".to_owned(),
                cost_usd: 12_345.67,
                t3_cost_usd: Some(12_000.00),
                records: 4,
                sessions: 12_345,
                totals: crate::protocol::UsageTokenTotals {
                    cached_input_tokens: 123_000_000_000,
                    ..Default::default()
                },
                ..UsageBucket::default()
            },
        ],
        ..UsageSummary::default()
    };
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(summary.clone())));

    assert!(reads(&rt, "$15,546.43"));
    assert!(reads(&rt, "12,854 sessions · estimated at API prices"));
    assert!(reads(&rt, "$15,161.98 in T3 Code"));
    assert!(reads(&rt, "Priced only · 1 unpriced"));

    let assert_no_overlap = |rt: &Runtime<AppState>, label: &str| {
        let left = super::harness::rect_of(rt, "usage-hero-left")
            .unwrap_or_else(|| panic!("{label}: usage-hero-left mounted"));
        let left_right = left.0 + left.2;
        let left_bottom = left.1 + left.3;
        let ticks: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("usage-y-tick/"))
            })
            .collect();
        assert!(!ticks.is_empty(), "{label}: chart y-axis ticks should be mounted");

        let hero_texts: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                !e.exiting
                    && e.text.is_some()
                    && e.rect[0] >= left.0 - 0.5
                    && e.rect[0] < left_right
                    && e.rect[1] >= left.1 - 0.5
                    && e.rect[1] < left_bottom + 0.5
            })
            .collect();
        assert!(!hero_texts.is_empty(), "{label}: hero summary texts should be mounted");

        for el in &hero_texts {
            let right = el.rect[0] + el.rect[2];
            assert!(
                right <= left_right + 0.5,
                "{label}: hero text {:?} overflows usage-hero-left ({right} > {left_right})",
                el.text
            );
            for tick in &ticks {
                let h_overlap = el.rect[0] < tick.rect[0] + tick.rect[2]
                    && right > tick.rect[0];
                let v_overlap = el.rect[1] < tick.rect[1] + tick.rect[3]
                    && el.rect[1] + el.rect[3] > tick.rect[1];
                assert!(
                    !(h_overlap && v_overlap),
                    "{label}: hero text {:?} ({:?}) overlaps y-tick {:?} ({:?})",
                    el.text,
                    el.rect,
                    tick.text,
                    tick.rect,
                );
            }
        }
    };

    assert_no_overlap(&rt, "cost");

    // Tokens mode has provider sublines with share + cost + unpriced count.
    click(&mut rt, "usage-metric-tokens");
    assert_no_overlap(&rt, "tokens");

    // Very large session counts still wrap inside the fixed hero summary width.
    click(&mut rt, "usage-metric-cost");
    summary.buckets[0].sessions = 999_999;
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(summary)));
    assert_no_overlap(&rt, "large-sessions");
}

#[test]
fn a_range_picked_offline_is_not_shown_with_another_ones_numbers() {
    let (mut rt, _sent) = usage_page();
    let month = usage_for(&rt.state, 30.0);
    apply(&mut rt, ClientEvent::UsageSummaryLoaded(Box::new(month)));
    rt.update(|s, _| s.connection = ConnectionState::Disconnected);
    click(&mut rt, "usage-win-90d");
    assert!(matches!(rt.state.usage_load(), UsageLoad::Failed(_)));
    assert!(!says(&rt, "$30.00"));
}

#[test]
fn limits_show_every_provider_whatever_cost_and_tokens_hide() {
    let (mut state, _sent) = live();
    state.usage_metric = UsageMetric::Limits;
    state.switch_tab(WorkspaceTab::Usage);
    let with_limits: Vec<(String, String)> = state
        .providers
        .iter()
        .filter(|p| p.usage_limits.as_ref().is_some_and(|l| !l.windows.is_empty()))
        .map(|p| (p.instance_id.clone(), p.driver.to_ascii_lowercase()))
        .collect();
    assert!(!with_limits.is_empty());
    for (instance, driver) in with_limits {
        state.usage_hidden_providers.extend([instance, driver]);
    }
    let rt = runtime(state);
    assert!(rt.find("usage-limits-empty").is_none());
    assert!(rt.find("usage-limits-list").is_some());
}

#[test]
fn limits_that_fail_to_load_stop_loading() {
    let (mut state, sent) = live();
    for provider in &mut state.providers {
        provider.usage_limits = None;
    }
    state.usage_metric = UsageMetric::Limits;
    state.switch_tab(WorkspaceTab::Usage);
    state.refresh_provider_limits();
    let mut rt = runtime(state);
    assert!(rt.find("usage-limits-loading").is_some());
    apply(&mut rt, ClientEvent::ProviderLimitsRefreshed(Err("No answer".to_owned())));
    assert!(rt.find("usage-limits-loading").is_none());
    assert!(rt.find("usage-limits-error").is_some());
    forget(&sent);
    click(&mut rt, "usage-retry");
    assert!(commands(&sent).iter().any(|c| matches!(c, ClientCommand::RefreshProviderLimits)));
}

#[test]
fn the_weekly_recap_names_models_like_usage_does() {
    let mut state = AppState::new_with_fixtures();
    apply_scene(&mut state, "weekly-recap");
    assert_eq!(state.model_name_for_slug("claude-opus-4-6"), "Claude Opus 4.6");
    let rt = runtime(state);
    let on_receipt = |name: &str| {
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(name)))
    };
    assert!(on_receipt("Claude Opus 4.6"));
    assert!(!on_receipt("claude-opus-4-6"));
}

// Pull requests

/// What a server says about an open pull request that `viewer` may do.
pub(super) fn detail(key: &str, viewer: serde_json::Value) -> Box<PullRequestDetail> {
    let (repository, number) = key.split_once('#').expect("a key");
    let detail = json!({
        "provider": "github",
        "repository": repository,
        "number": number.parse::<u64>().expect("a number"),
        "title": "A change",
        "state": "open",
        "headBranch": "change",
        "baseBranch": "main",
        "headSha": "abc123",
        "mergeability": "mergeable",
        "capabilities": {
            "actions": ["merge", "ready"],
            "mergeMethods": ["merge", "squash", "rebase"],
        },
        "mergeCapabilities": { "merge": false, "squash": false, "rebase": true },
        "viewerPermissions": viewer,
    });
    Box::new(serde_json::from_value(detail).expect("a pull request"))
}

pub(super) fn may_all() -> serde_json::Value {
    json!({
        "actions": ["merge", "ready"],
        "verdicts": ["comment", "approve"],
        "comment": true,
        "resolve": true,
    })
}

pub(super) fn open(state: &mut AppState, key: &str) {
    let entry = state
        .pull_requests
        .iter()
        .find(|p| format!("{}#{}", p.repository, p.number) == key)
        .cloned()
        .expect("a listed pull request");
    state.open_thread_pr(Some("thr-rune-port".to_owned()), make_link(&entry));
}

pub(super) fn make_link(entry: &PullRequestEntry) -> ResolvedThreadPr {
    crate::ui::prs_issues_view::make_resolved_pr_link(entry)
}

/// The drawer with `PR` in it.
pub(super) fn drawer(viewer: serde_json::Value) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.selected_thread = Some("thr-rune-port".to_owned());
    open(&mut state, PR);
    let mut rt = runtime(state);
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: detail(PR, viewer) },
    );
    apply(
        &mut rt,
        ClientEvent::PullRequestActivityLoaded {
            key: PR.to_owned(),
            activity: PullRequestActivity::default(),
        },
    );
    forget(&sent);
    (rt, sent)
}

pub(super) fn active(rt: &Runtime<AppState>) -> &OpenPullRequestView {
    rt.state.active_pr_view.as_ref().expect("an open pull request")
}

fn gate(rt: &Runtime<AppState>) -> PrGate {
    PrGate::of(&rt.state, active(rt))
}

pub(super) fn merges(sent: &Receiver<ClientCommand>) -> Vec<Option<String>> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::RunPullRequestAction { action, merge_method, .. }
                if action == "merge" =>
            {
                Some(merge_method)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_drawer_asks_before_it_merges_with_a_method_the_repository_allows() {
    let (mut rt, sent) = drawer(may_all());
    assert_eq!(active(&rt).merge_method, "squash", "what a view starts with is not allowed here");

    click(&mut rt, "pr-page-merge");
    assert!(merges(&sent).is_empty(), "the first press only asks");
    click(&mut rt, "pr-page-merge-cancel");
    click(&mut rt, "pr-page-merge");
    assert!(merges(&sent).is_empty(), "cancelling starts over");
    click(&mut rt, "pr-page-merge");
    assert_eq!(merges(&sent), [Some("rebase".to_owned())]);
    assert_eq!(active(&rt).action_busy.as_deref(), Some("merge"));
}

#[test]
fn merge_methods_are_those_that_host_and_repository_share() {
    let (mut state, _sent) = live();
    open(&mut state, PR);
    let gate = |state: &mut AppState, settings: serde_json::Value| {
        let mut loaded = detail(PR, may_all());
        loaded.merge_capabilities = serde_json::from_value(settings).expect("settings");
        state.apply_event(ClientEvent::PullRequestDetailLoaded {
            key: PR.to_owned(),
            detail: loaded,
        });
        let view = state.active_pr_view.as_ref().expect("a view");
        PrGate::of(state, view)
    };
    let some = gate(&mut state, json!({ "merge": true, "squash": false, "rebase": true }));
    assert_eq!(some.merge_methods, ["merge", "rebase"]);
    assert_eq!(some.merge_method.as_deref(), Some("merge"));
    assert!(some.merge_ready());

    // The host has no fast-forward, whatever the repository's settings say.
    let none = gate(
        &mut state,
        json!({ "merge": false, "squash": false, "rebase": false, "fast-forward": true }),
    );
    assert!(none.merge_methods.is_empty());
    assert_eq!(none.merge_method, None);
    assert!(!none.merge_ready());

    let unsaid = gate(&mut state, json!(null));
    assert_eq!(unsaid.merge_methods, ["merge", "squash", "rebase"]);
    assert_eq!(unsaid.merge_method.as_deref(), Some("squash"));
}

#[test]
fn a_reader_may_do_nothing_and_a_silent_server_leaves_it_open() {
    let (mut rt, sent) = drawer(json!({ "actions": [], "verdicts": [] }));
    let allowed = gate(&rt);
    assert!(!allowed.can_merge && !allowed.can_approve && !allowed.can_mark_ready);
    rt.update(|s, _| {
        s.confirm_or_merge_active_pr();
        s.confirm_or_merge_active_pr();
        s.approve_active_pr();
        s.mark_active_pr_ready();
    });
    assert!(commands(&sent).is_empty(), "nothing the viewer may not do leaves the app");
    assert!(active(&rt).action_busy.is_none());

    let (rt, _sent) = drawer(json!(null));
    let allowed = gate(&rt);
    assert!(allowed.can_merge && allowed.can_approve && allowed.can_mark_ready);
}

#[test]
fn a_merge_that_only_queued_keeps_the_pull_request_open() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::PullRequests);
    let entry = state.pull_requests.iter().find(|p| p.number == 415).cloned().expect("listed");
    state.open_pull_request_entry(&entry);
    let mut rt = runtime(state);
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: OTHER_PR.to_owned(),
            detail: detail(OTHER_PR, may_all()),
        },
    );
    let ask = |rt: &mut Runtime<AppState>| {
        rt.update(|s, _| {
            s.confirm_or_merge_active_pr();
            s.confirm_or_merge_active_pr();
        });
        assert_eq!(active(rt).action_busy.as_deref(), Some("merge"));
    };
    let finish = |rt: &mut Runtime<AppState>, outcome: MergeOutcome| {
        let message = outcome.notice(415);
        apply(
            rt,
            ClientEvent::PullRequestActionDone {
                key: OTHER_PR.to_owned(),
                message,
                summary: None,
                merge: Some(outcome),
            },
        );
    };
    let state_of = |rt: &Runtime<AppState>| {
        rt.state.pull_requests.iter().find(|p| p.number == 415).map(|p| p.state.clone())
    };

    ask(&mut rt);
    finish(&mut rt, MergeOutcome::Requested);
    assert_eq!(state_of(&rt).as_deref(), Some("open"));
    assert_eq!(active(&rt).key, OTHER_PR, "the next one waits until this one is merged");
    assert!(active(&rt).action_busy.is_none());
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.starts_with("Merge requested"), "{notice}");

    ask(&mut rt);
    finish(&mut rt, MergeOutcome::Queued(Some(2)));
    assert_eq!(state_of(&rt).as_deref(), Some("open"));
    let allowed = gate(&rt);
    assert_eq!(allowed.merge_pending, Some("In merge queue"));
    assert!(!allowed.merge_ready(), "it is already on its way");

    // The queue lets it go, and this time it goes in.
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: OTHER_PR.to_owned(),
            detail: detail(OTHER_PR, may_all()),
        },
    );
    ask(&mut rt);
    finish(&mut rt, MergeOutcome::Merged);
    assert_eq!(state_of(&rt).as_deref(), Some("merged"));
    assert_ne!(active(&rt).key, OTHER_PR, "the next open pull request comes up");
}

#[test]
fn an_action_that_fails_can_be_tried_again() {
    let (mut rt, sent) = drawer(may_all());
    click(&mut rt, "pr-page-merge");
    click(&mut rt, "pr-page-merge");
    assert_eq!(merges(&sent).len(), 1);
    apply(
        &mut rt,
        ClientEvent::PullRequestActionFailed {
            key: PR.to_owned(),
            error: "The connection dropped before the server confirmed the change.".to_owned(),
        },
    );
    assert!(active(&rt).action_busy.is_none());
    assert!(rt.state.error_banner.is_some());
    click(&mut rt, "pr-page-merge");
    click(&mut rt, "pr-page-merge");
    assert_eq!(merges(&sent).len(), 1);
}

#[test]
fn refresh_reads_the_whole_pull_request_from_its_host() {
    let (mut rt, sent) = drawer(may_all());
    rt.update(|s, _| s.ensure_active_pr_diff_loaded());
    let diff = PullRequestDiffResult::default();
    apply(&mut rt, ClientEvent::PullRequestDiffLoaded { key: PR.to_owned(), diff });
    forget(&sent);

    rt.update(|s, _| s.refresh_active_pr());
    let asked = commands(&sent);
    assert!(asked.iter().any(|c| matches!(
        c,
        ClientCommand::LoadPullRequestDetail { fresh: true, include_activity: true, .. }
    )));
    assert!(
        asked.iter().any(|c| matches!(c, ClientCommand::LoadPullRequestDiff { fresh: true, .. }))
    );
}

#[test]
fn a_pull_request_that_did_not_load_says_why_and_tries_again() {
    let (mut state, sent) = live();
    state.selected_thread = Some("thr-rune-port".to_owned());
    open(&mut state, PR);
    let mut rt = runtime(state);
    let failed = |error: &str| ClientEvent::PullRequestDetailFailed {
        key: PR.to_owned(),
        error: error.to_owned(),
    };
    apply(&mut rt, failed("The host is down"));
    assert!(says(&rt, "The host is down"));
    forget(&sent);
    click(&mut rt, "pr-view-retry");
    assert!(
        commands(&sent).iter().any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { .. }))
    );

    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: detail(PR, may_all()) },
    );
    rt.update(|s, _| s.ensure_active_pr_diff_loaded());
    click(&mut rt, "pr-page-tab/files");
    apply(
        &mut rt,
        ClientEvent::PullRequestDiffFailed {
            key: PR.to_owned(),
            error: "The diff is too big".to_owned(),
        },
    );
    assert!(says(&rt, "The diff is too big"));
    forget(&sent);
    click(&mut rt, "pr-files-retry");
    assert!(commands(&sent).iter().any(|c| matches!(c, ClientCommand::LoadPullRequestDiff { .. })));
}

#[test]
fn a_new_connection_loads_what_the_last_one_was_asked_for() {
    let (mut state, sent) = live();
    let listed = state.pull_requests.clone();
    open(&mut state, OTHER_PR);
    open(&mut state, PR);
    state.ensure_active_pr_diff_loaded();
    assert!(state.active_pr_view.as_ref().is_some_and(|v| v.loading));
    forget(&sent);
    state.apply_event(ClientEvent::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        bearer_token: String::new(),
        descriptor: Box::new(state.environment.clone()),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    });
    let asked = commands(&sent);
    let details =
        asked.iter().filter(|c| matches!(c, ClientCommand::LoadPullRequestDetail { .. })).count();
    assert_eq!(details, 1, "only the open one loads again right away");
    assert!(asked.iter().any(|c| matches!(c, ClientCommand::LoadPullRequestDiff { .. })));

    state.pull_requests = listed;
    open(&mut state, OTHER_PR);
    assert!(
        commands(&sent).iter().any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { .. })),
        "the other one loads once it opens"
    );
}

#[test]
fn long_diffs_and_conversations_say_what_they_leave_out() {
    let (mut rt, _sent) = drawer(may_all());
    let comments: Vec<_> = (0..95)
        .map(|n| {
            json!({
                "id": format!("c{n}"),
                "kind": "comment",
                "body": format!("Comment number {n}"),
                "createdAt": format!("2026-12-18T{:02}:{:02}:00Z", n / 60, n % 60),
            })
        })
        .collect();
    let activity = json!({ "comments": comments, "commentCount": 95 });
    apply(
        &mut rt,
        ClientEvent::PullRequestActivityLoaded {
            key: PR.to_owned(),
            activity: serde_json::from_value(activity).expect("an activity"),
        },
    );
    assert!(rt.find("pr-comments-more").is_some());
    rt.update(|s, _| s.show_more_pr_comments());
    settle(&mut rt);
    assert!(rt.find("pr-comments-more").is_some(), "80 of 95 show");
    rt.update(|s, _| s.show_more_pr_comments());
    settle(&mut rt);
    assert!(rt.find("pr-comments-more").is_none());

    let hunk = |at: usize| {
        format!("@@ -{at},0 +{at},60 @@\n{}", "+let x = 1;\n".repeat(60))
    };
    let patch = format!(
        "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n{}{}{}",
        hunk(1),
        hunk(100),
        hunk(200)
    );
    apply(
        &mut rt,
        ClientEvent::PullRequestDiffLoaded {
            key: PR.to_owned(),
            diff: PullRequestDiffResult {
                patch,
                truncated: true,
                ..PullRequestDiffResult::default()
            },
        },
    );
    click(&mut rt, "pr-page-tab/files");
    click(&mut rt, "pr-file-toggle/0");
    assert!(rt.find(&format!("pr-diff/{PR}")).is_some(), "full DiffView renders in right panel");
    assert!(
        rt.find("pr-page-diff-rest").is_some(),
        "host-truncated diff offers See the rest link once"
    );
}

fn listed(entries: Vec<PullRequestEntry>, refresh_epoch: u64) -> ClientEvent {
    ClientEvent::PullRequestsLoaded {
        result: PullRequestListResult { entries, ..PullRequestListResult::default() },
        merge: true,
        refresh_epoch,
        next_page: None,
    }
}

#[test]
fn a_list_that_fails_to_load_ends_the_wait_without_dropping_rows() {
    let (mut rt, sent) = on_tab(WorkspaceTab::PullRequests);
    rt.update(|s, _| s.refresh_prs_and_issues());
    let before = rt.state.pull_requests.len();
    assert!(before > 0 && rt.state.pull_requests_loading());
    let lists = |sent: &Receiver<ClientCommand>, epoch: u64| {
        commands(sent)
            .iter()
            .filter(|c| {
                matches!(c, ClientCommand::LoadPullRequests { refresh_epoch, .. } if *refresh_epoch == epoch)
            })
            .count()
    };

    let epoch = rt.state.pr_refresh_epoch;
    let batches = lists(&sent, epoch);
    apply(
        &mut rt,
        ClientEvent::PullRequestsFailed { refresh_epoch: epoch, error: "Rate limited".to_owned() },
    );
    for _ in 1..batches {
        apply(&mut rt, listed(Vec::new(), epoch));
    }
    assert!(!rt.state.pull_requests_loading());
    assert_eq!(rt.state.pull_requests.len(), before, "a list that failed may still hold them");

    // Every list answers, and none has any.
    rt.update(|s, _| s.refresh_prs_and_issues());
    let epoch = rt.state.pr_refresh_epoch;
    for _ in 0..lists(&sent, epoch) {
        apply(&mut rt, listed(Vec::new(), epoch));
    }
    assert!(!rt.state.pull_requests_loading());
    assert!(rt.state.pull_requests.is_empty());
    assert!(rt.find("pr-queue-empty").is_some());
    assert!(!says(&rt, "Loading pull requests…"));

    // Nothing to keep, and every list fails.
    rt.update(|s, _| s.refresh_prs_and_issues());
    settle(&mut rt);
    assert!(says(&rt, "Loading pull requests…"));
    let epoch = rt.state.pr_refresh_epoch;
    for _ in 0..lists(&sent, epoch) {
        let error = "Rate limited".to_owned();
        apply(&mut rt, ClientEvent::PullRequestsFailed { refresh_epoch: epoch, error });
    }
    assert!(!says(&rt, "Loading pull requests…"));
    assert!(says(&rt, "Rate limited"));
    assert!(rt.find("pr-queue-retry").is_some());
}

#[test]
fn a_reply_being_written_stays_with_its_thread() {
    let (mut state, _sent) = live();
    open(&mut state, PR);
    let write = |state: &mut AppState, thread: &str, text: &str| {
        state.open_pr_reply(thread);
        state.pr_reply = TextEdit::new(text);
    };
    write(&mut state, "T1", "Good point");
    write(&mut state, "T2", "Not yet");
    state.open_pr_reply("T1");
    assert_eq!(state.pr_reply.text, "Good point");

    state.close_modals();
    state.switch_tab(WorkspaceTab::Usage);
    state.switch_tab(WorkspaceTab::Chat);
    open(&mut state, OTHER_PR);
    assert_eq!(state.pr_reply_thread(), None);
    state.open_pr_reply("T1");
    assert_eq!(state.pr_reply.text, "", "a thread of another pull request");

    open(&mut state, PR);
    assert!(state.has_pr_reply_draft(PR, "T1") && state.has_pr_reply_draft(PR, "T2"));
    state.open_pr_reply("T1");
    assert_eq!(state.pr_reply.text, "Good point");
    state.discard_pr_reply();
    state.open_pr_reply("T1");
    assert_eq!(state.pr_reply.text, "");
    state.open_pr_reply("T2");
    assert_eq!(state.pr_reply.text, "Not yet");
}

#[test]
fn the_project_filter_closes_when_the_user_moves_on() {
    let (mut rt, _sent) = on_tab(WorkspaceTab::PullRequests);
    rt.update(|s, _| s.toggle_pr_project_menu());
    settle(&mut rt);
    click(&mut rt, "pr-proj-dropdown-backdrop");
    assert!(!rt.state.pr_project_menu_open);

    rt.update(|s, _| {
        s.toggle_pr_project_menu();
        s.switch_tab(WorkspaceTab::Usage);
        s.switch_tab(WorkspaceTab::PullRequests);
    });
    assert!(!rt.state.pr_project_menu_open);
}

#[test]
fn a_quick_action_names_its_thread_after_what_it_does() {
    let title = |action| {
        crate::ui::prs_issues_view::pr_quick_action_thread_title(Some(action), 7, "Add a cart")
    };
    assert_eq!(title("Quick fix"), "Quick fix Add a cart");
    assert_eq!(title("Fix review"), "Fix review Add a cart");
    assert_eq!(title("Review PR"), "Review Add a cart");
}

// Issues

pub(super) fn issue(project: &str, key: &str, category: &str) -> IssueEntry {
    IssueEntry {
        project_id: project.to_owned(),
        project_title: project.to_owned(),
        tracker: "github".to_owned(),
        scope: "acme/shop".to_owned(),
        key: key.to_owned(),
        display_key: format!("#{key}"),
        title: format!("Issue {key}"),
        state: IssueState { category: category.to_owned(), name: category.to_owned() },
        ..IssueEntry::default()
    }
}

fn issue_loads(sent: &Receiver<ClientCommand>) -> Vec<(String, Option<String>)> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::LoadIssues { state, project_id, .. } => Some((state, project_id)),
            _ => None,
        })
        .collect()
}

pub(super) fn issues_page(issues: Vec<IssueEntry>) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut rt, sent) = on_tab(WorkspaceTab::PullRequests);
    rt.update(move |s, _| {
        s.set_pr_issues_subtab(1);
        s.set_pr_filter_state("open");
        s.issues = issues.into();
    });
    settle(&mut rt);
    forget(&sent);
    (rt, sent)
}

#[test]
fn all_projects_asks_for_the_issues_of_all_projects() {
    let (mut rt, sent) = issues_page(vec![issue("proj-t3code", "1", "open")]);
    rt.update(|s, _| s.toggle_pr_filter_project("proj-t3code".to_owned()));
    assert_eq!(issue_loads(&sent), [("open".to_owned(), Some("proj-t3code".to_owned()))]);
    rt.update(|s, _| s.clear_pr_filter_projects());
    assert_eq!(issue_loads(&sent), [("open".to_owned(), None)]);
    rt.update(|s, _| s.clear_pr_filter_projects());
    assert!(issue_loads(&sent).is_empty(), "nothing changed");
}

#[test]
fn issues_follow_the_state_filter_before_the_server_answers() {
    let (mut rt, _sent) =
        issues_page(vec![issue("proj-t3code", "1", "open"), issue("proj-t3code", "2", "closed")]);
    let shown = |rt: &Runtime<AppState>| {
        crate::ui::prs_issues_view::shown_issues(&rt.state)
            .iter()
            .map(|i| i.key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(&rt), ["1"]);
    rt.update(|s, _| s.set_pr_filter_state("closed"));
    settle(&mut rt);
    assert!(rt.state.issues_loading());
    assert_eq!(shown(&rt), ["2"]);
}

#[test]
fn an_empty_issue_list_says_why_it_is_empty() {
    let (mut rt, _sent) = issues_page(Vec::new());
    assert!(says(&rt, "Loading issues…"));
    let epoch = rt.state.issue_refresh_epoch;
    let error = "The tracker is down".to_owned();
    apply(&mut rt, ClientEvent::IssuesFailed { refresh_epoch: epoch, error });
    assert!(!says(&rt, "Loading issues…"));
    assert!(says(&rt, "The tracker is down"));
    click(&mut rt, "issues-retry");
    assert!(says(&rt, "Loading issues…"));

    let epoch = rt.state.issue_refresh_epoch;
    let result = IssueListResult { entries: vec![issue("proj-t3code", "1", "open")] };
    apply(&mut rt, ClientEvent::IssuesLoaded { result, merge: true, refresh_epoch: epoch });
    assert!(rt.find("issues-empty").is_none());
    rt.update(|s, _| s.pr_search_query = TextEdit::new("no such words"));
    settle(&mut rt);
    assert!(rt.find("issues-empty").is_some());
    assert!(!says(&rt, "Connect GitHub, GitLab, or Linear"));
}

#[test]
fn an_issue_of_an_unknown_project_starts_no_thread() {
    let (mut state, sent) = live();
    let threads = state.threads.len();
    forget(&sent);
    state.launch_thread_from_prompt("proj-gone", "Issue 1".to_owned(), "Fix it".to_owned());
    assert!(state.error_banner.is_some());
    assert_eq!(state.threads.len(), threads);
    assert!(commands(&sent).is_empty(), "nothing starts in the project picked before");
}

// Automations

fn new_task(minutes: &str) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut rt, sent) = on_tab(WorkspaceTab::Automations);
    let minutes = minutes.to_owned();
    rt.update(move |s, tx| {
        s.new_task_form_open = true;
        s.new_task.title = TextEdit::new("Nightly lint");
        s.new_task.prompt = TextEdit::new("Run the linter");
        s.new_task.minutes = TextEdit::new(minutes);
        s.new_task.project_id = Some("proj-connect".to_owned());
        tx.scroll_into_view("sched-create-btn");
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.scroll_into_view("sched-create-btn"));
    settle(&mut rt);
    forget(&sent);
    (rt, sent)
}

fn created(sent: &Receiver<ClientCommand>) -> Vec<u64> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SaveScheduledTask(task) => {
                Some(task.schedule["everyMs"].as_u64().unwrap() / 60_000)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn an_interval_is_read_as_typed_or_refused() {
    assert_eq!(parse_interval_minutes("90"), Ok(90));
    assert_eq!(parse_interval_minutes(" 1 "), Ok(1));
    assert_eq!(parse_interval_minutes("525600"), Ok(525_600));
    for wrong in ["", "  ", "0", "-5", "1.5", "1h", "soon", "525601", "99999999999999999999999"] {
        assert!(parse_interval_minutes(wrong).is_err(), "{wrong:?} is no interval");
        let (mut rt, sent) = new_task(wrong);
        assert!(rt.find("sched-new-error").is_some(), "{wrong:?} says what is wrong");
        click(&mut rt, "sched-create-btn");
        rt.update(|s, _| s.save_scheduled_task());
        assert!(created(&sent).is_empty(), "{wrong:?} makes no task");
    }
}

#[test]
fn a_new_task_stays_in_its_form_until_the_server_has_it() {
    let (mut rt, sent) = new_task("90");
    click(&mut rt, "sched-create-btn");
    assert_eq!(created(&sent), [90]);
    assert!(rt.state.new_task.saving);
    click(&mut rt, "sched-create-btn");
    assert!(created(&sent).is_empty(), "once is enough");

    apply(&mut rt, ClientEvent::ScheduledTaskSaved(Err("The model is gone".to_owned())));
    let state = &rt.state;
    assert!(state.new_task_form_open && !state.new_task.saving);
    assert_eq!(state.new_task.title.text, "Nightly lint");
    assert_eq!(state.new_task.prompt.text, "Run the linter");
    assert_eq!(state.new_task.minutes.text, "90");
    assert_eq!(state.new_task.project_id.as_deref(), Some("proj-connect"));
    assert!(says(&rt, "The model is gone"));

    click(&mut rt, "sched-create-btn");
    assert_eq!(created(&sent), [90]);
    apply(&mut rt, ClientEvent::ScheduledTaskSaved(Ok(())));
    assert!(!rt.state.new_task_form_open);
    assert_eq!(rt.state.new_task.title.text, "");
    assert_eq!(rt.state.new_task.project_id, None);
}

fn asks(run: &str) -> WorkflowRunsSnapshot {
    WorkflowRunsSnapshot {
        questions: vec![WorkflowQuestion {
            run_id: run.to_owned(),
            name: "deploy".to_owned(),
            request: json!({
                "title": "Deploy to production?",
                "choices": ["Deploy", "Reject"],
                "choiceDetails": [
                    { "value": "Deploy", "description": "Ships the build" },
                    { "value": "Reject", "requireReason": true },
                ],
                "data": { "body": "All **checks** passed." },
                "links": [{ "label": "Build log", "url": "https://ci.example.com/1" }],
            }),
            asked_at: String::new(),
        }],
        ..WorkflowRunsSnapshot::default()
    }
}

#[test]
fn a_choice_that_needs_a_reason_is_sent_with_one() {
    let (mut rt, sent) = on_tab(WorkspaceTab::Automations);
    apply(&mut rt, ClientEvent::WorkflowsLoaded(asks("run-1")));
    assert!(says(&rt, "Ships the build"));
    assert!(rt.find("wf-link/run-1/deploy/0").is_some());
    forget(&sent);
    let answers = |sent: &Receiver<ClientCommand>| {
        commands(sent)
            .into_iter()
            .filter_map(|c| match c {
                ClientCommand::AnswerWorkflowQuestion { choice, reason, .. } => {
                    Some((choice, reason))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    click(&mut rt, "wf-choice/run-1/deploy/1");
    assert!(answers(&sent).is_empty(), "it asks for the reason first");
    let field = workflow_reason_key("run-1", "deploy");
    assert!(rt.find(&field).is_some());
    let answer = |rt: &mut Runtime<AppState>| {
        rt.update(|s, _| {
            s.answer_workflow_question("run-1".into(), "deploy".into(), "Reject".into());
        });
        settle(rt);
    };
    answer(&mut rt);
    assert!(answers(&sent).is_empty(), "a blank reason is none");

    let id = ("run-1".to_owned(), "deploy".to_owned());
    let key = id.clone();
    rt.update(move |s, _| {
        s.workflow_replies.get_mut(&key).expect("a reply").reason = TextEdit::new("  Too risky ");
    });
    settle(&mut rt);
    click(&mut rt, "wf-reason-send/run-1/deploy");
    assert_eq!(answers(&sent), [("Reject".to_owned(), Some("Too risky".to_owned()))]);

    // The reason survives a failure and a list that comes in meanwhile.
    apply(&mut rt, ClientEvent::WorkflowsLoaded(asks("run-1")));
    apply(
        &mut rt,
        ClientEvent::WorkflowQuestionAnswered {
            run_id: "run-1".to_owned(),
            name: "deploy".to_owned(),
            result: Err("The run is locked".to_owned()),
        },
    );
    assert_eq!(rt.state.workflow_replies[&id].reason.text, "  Too risky ");
    assert!(says(&rt, "The run is locked"));
    click(&mut rt, "wf-reason-back/run-1/deploy");
    click(&mut rt, "wf-choice/run-1/deploy/0");
    assert_eq!(answers(&sent), [("Deploy".to_owned(), None)], "no reason where none is asked");
    apply(
        &mut rt,
        ClientEvent::WorkflowQuestionAnswered {
            run_id: "run-1".to_owned(),
            name: "deploy".to_owned(),
            result: Ok(()),
        },
    );
    assert!(rt.state.workflows.questions.is_empty());
}

#[test]
fn workflows_are_loading_until_the_server_says_there_are_none() {
    let (mut state, _sent) = live();
    state.reset_automations(false);
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = runtime(state);
    let none = "No workflow has run on this server yet.";
    assert!(says(&rt, "Loading workflow runs…") && !says(&rt, none));
    apply(&mut rt, ClientEvent::WorkflowsFailed("Workflows are off".to_owned()));
    assert!(says(&rt, "Workflows are off") && !says(&rt, none));
    apply(&mut rt, ClientEvent::WorkflowsLoaded(WorkflowRunsSnapshot::default()));
    assert!(says(&rt, none));
}

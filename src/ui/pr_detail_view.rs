#![forbid(unsafe_code)]

use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::diff::FileStatus;
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
    Markdown, Placement, TextArea,
};

use crate::app::{AppState, OpenPullRequestView, PrViewTab, open_external_url};
use crate::protocol::{
    CheckOutcome, PullRequestCheck, PullRequestComment, PullRequestEntry,
    PullRequestMergeQueueEntry, PullRequestReviewThread, ResolvedThreadPr, ReviewVerdict,
    ThreadShell,
    auto_merge_badge_label, format_relative_time, parse_iso8601_utc_ms,
};
use crate::ui::pr_review::{more_button, reopen_button};
use crate::ui::prs_issues_view::{
    PrLane, PrSmartAction, folded, make_resolved_pr_link, pr_quick_action_thread_title,
    resolve_pr_smart_action,
};
use crate::ui::theme::{
    AccentBadge as _, Button, ICON_ALERT_TRIANGLE, ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN,
    ICON_CHEVRON_RIGHT, ICON_CLOSE, ICON_COMPOSE, ICON_FILE, ICON_PR_MERGED, ICON_SPARK,
    SCROLL_FADE, TabStop as _, centered_status, check_box, count_label, diff_stat, faint_meta,
    group_digits, group_label, h_hairline, icon_tooltip, loading_spinner, meta_font,
    meta_medium_font, mono_tiny, num, pr_look, refresh_icon_button, sentence_case, small_button,
    status_dot, status_label,
};

fn render_thread_pr_switcher(
    s: &AppState,
    thread: Option<&ThreadShell>,
    thread_id: &str,
    active_key: &str,
    prs: &[ResolvedThreadPr],
    k: &Kit,
) -> El {
    let c = &k.c;
    // Order Open PRs first (highest PR number first), then Merged, then Closed so current open
    // PRs aren't buried behind dozens of historical merged PRs on long-lived threads.
    let mut ordered: Vec<&ResolvedThreadPr> = prs.iter().collect();
    ordered.sort_by_key(|pr| {
        let rank = match pr.state.as_deref() {
            None => 0u8,
            Some(st) if st.eq_ignore_ascii_case("open") => 0u8,
            Some(st) if st.eq_ignore_ascii_case("merged") => 1u8,
            _ => 2u8,
        };
        (rank, std::cmp::Reverse(pr.number))
    });

    let mut strip = row()
        .key("pr-view-switcher")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .pb(8.0)
        .gap(5.0)
        .center_y()
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(SCROLL_FADE)
        .scroll_margin(SCROLL_FADE);

    let mut seen_keys = std::collections::HashSet::with_capacity(ordered.len());
    for pr in ordered {
        let key = pr.key();
        if !seen_keys.insert(key.to_ascii_lowercase()) {
            continue;
        }
        let is_active = key == active_key;
        let (pr_icon, health_color, health_label) =
            crate::ui::timeline::pr_health_visual(s, thread, pr, k);
        let tid = thread_id.to_owned();
        let pr_clone = pr.clone();
        let tip = if let Some(t) = pr.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            format!("#{} · {health_label} — {t}", pr.number)
        } else {
            format!("PR #{} · {health_label}", pr.number)
        };
        let pill = row()
            .role("button")
            .tab_stop(k)
            .label(format!("Switch to {} #{} ({health_label})", pr.repository, pr.number))
            .h(24.0)
            .px(8.0)
            .gap(4.5)
            .radius(6.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if is_active {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.layer_02)
            .border(
                1.0,
                if is_active {
                    c.border_strong
                } else {
                    c.border_weak
                },
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_thread_pr(Some(tid.clone()), pr_clone.clone());
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(pr_icon, 11.0).color(health_color).shrink_by(0.0))
            .child(
                text(format!("#{}", pr.number))
                    .font(if is_active {
                        k.ty.small_medium.mono()
                    } else {
                        k.ty.small.mono()
                    })
                    .color(if is_active {
                        c.text_base
                    } else {
                        health_color
                    })
                    .shrink_by(0.0),
            );
        strip = strip.child(icon_tooltip(
            pill,
            format!("pr-switch/{key}"),
            tip,
            None,
            Placement::Bottom,
        ));
    }

    strip
}

pub(crate) fn view_title(view: &OpenPullRequestView) -> &str {
    view.detail
        .as_ref()
        .map(|d| d.title.as_str())
        .or(view.fallback_title.as_deref())
        .unwrap_or("Pull request")
}

pub(crate) fn view_state(view: &OpenPullRequestView) -> &str {
    view.detail
        .as_ref()
        .map(|d| d.state.as_str())
        .or(view.fallback_state.as_deref())
        .unwrap_or("open")
}

/// The list's entry for `view`, or one made from its detail when the list doesn't have it.
pub(crate) fn view_entry(s: &AppState, view: &OpenPullRequestView) -> PullRequestEntry {
    let mut entry = s
        .pull_requests_for_env(view.environment_id.as_deref())
        .iter()
        .find(|p| p.number == view.number && p.repository.eq_ignore_ascii_case(&view.repository))
        .cloned()
        .unwrap_or_else(|| PullRequestEntry {
            project_id: view.project_id.clone(),
            host: view.host.clone().unwrap_or_default(),
            repository: view.repository.clone(),
            number: view.number,
            title: view_title(view).to_owned(),
            url: view.url.clone(),
            state: view_state(view).to_owned(),
            ..PullRequestEntry::default()
        });
    // Always overlay fresh live fields from `view.detail` so the PR detail header and smart
    // action button never stay stuck on stale list-cache values (e.g. outdated Conflicts).
    if let Some(d) = view.detail.as_ref() {
        if !d.title.is_empty() {
            entry.title = d.title.clone();
        }
        if !d.url.is_empty() {
            entry.url = d.url.clone();
        }
        if !d.state.is_empty() {
            entry.state = d.state.clone();
        }
        entry.is_draft = d.is_draft;
        if d.author.is_some() {
            entry.author = d.author.clone().map(Box::new);
        }
        if !d.head_branch.is_empty() {
            entry.head_branch = d.head_branch.clone();
        }
        if !d.base_branch.is_empty() {
            entry.base_branch = d.base_branch.clone();
        }
        if let Some(state) = checks_state(&d.checks) {
            entry.checks_state = Some(state);
        }
        entry.review_decision = d.review_decision.clone();
        if !d.mergeability.is_empty() {
            entry.mergeability = d.mergeability.clone();
        }
        entry.rebase_required = d.rebase_required;
        entry.additions = d.additions as u32;
        entry.deletions = d.deletions as u32;
        if d.auto_merge_enabled.is_some() {
            entry.auto_merge_enabled = d.auto_merge_enabled;
        }
        entry.auto_merge_method = d.auto_merge_method.clone();
        entry.merge_queue = d.merge_queue.clone().map(Box::new);
    }
    entry
}

/// The one word a list gives for all of a pull request's checks, or `None` without any.
fn checks_state(checks: &[PullRequestCheck]) -> Option<String> {
    let any = |is: fn(CheckOutcome) -> bool| checks.iter().any(|check| is(check.outcome()));
    let state = if checks.is_empty() {
        return None;
    } else if any(CheckOutcome::needs_attention) {
        "failing"
    } else if any(|outcome| outcome == CheckOutcome::Pending) {
        "pending"
    } else {
        "passing"
    };
    Some(state.to_owned())
}

/// What the site that hosts the pull request is called.
pub(crate) fn host_name(view: &OpenPullRequestView) -> String {
    let provider = view.detail.as_ref().map(|d| d.provider.as_str()).filter(|p| !p.is_empty());
    let host = view
        .host
        .clone()
        .filter(|h| !h.is_empty())
        .or_else(|| url::Url::parse(&view.url).ok()?.host_str().map(str::to_owned))
        .unwrap_or_default();
    let known = |name: &str| match name {
        _ if name.contains("github") => Some("GitHub"),
        _ if name.contains("gitlab") => Some("GitLab"),
        _ if name.contains("bitbucket") => Some("Bitbucket"),
        _ if name.contains("azure") || name.contains("visualstudio") => Some("Azure DevOps"),
        _ if name.contains("codeberg") => Some("Codeberg"),
        _ if name.contains("forgejo") => Some("Forgejo"),
        _ if name.contains("gitea") => Some("Gitea"),
        _ => None,
    };
    match provider.and_then(known).or_else(|| known(&host.to_ascii_lowercase())) {
        Some(name) => name.to_owned(),
        None if host.is_empty() => "its host".to_owned(),
        None => host,
    }
}

/// What the viewer may do to an open pull request right now.
pub(crate) struct PrGate {
    pub can_approve: bool,
    /// What a review may say, in the order it is offered. Empty when it can't be reviewed.
    pub verdicts: Vec<ReviewVerdict>,
    pub can_comment_lines: bool,
    /// Whether a comment can go on several lines at once.
    pub range_comments: bool,
    pub can_close: bool,
    pub can_reopen: bool,
    pub can_mark_ready: bool,
    pub can_merge: bool,
    pub can_enable_auto_merge: bool,
    pub can_disable_auto_merge: bool,
    pub prefer_auto_merge: bool,
    pub auto_merge_enabled: Option<bool>,
    pub auto_merge_method: Option<String>,
    pub merge_queue: Option<PullRequestMergeQueueEntry>,
    /// The methods that both the host and the repository's settings allow.
    pub merge_methods: Vec<String>,
    /// The one a merge uses, or `None` when no method is allowed.
    pub merge_method: Option<String>,
    /// What stands in for the merge button while a merge that was asked for is under way.
    pub merge_pending: Option<&'static str>,
    pub is_draft: bool,
    pub conflicting: bool,
    pub unresolved_threads_block_merge: bool,
    pub approved: bool,
    pub stack_position: Option<(usize, usize)>,
    pub stack_merge_count: Option<usize>,
    pub stack_base: Option<String>,
    pub stack_merge_blocked: Option<String>,
}

impl PrGate {
    pub fn is_merge_queued(&self) -> bool {
        self.merge_queue.is_some()
    }

    pub fn is_auto_merge_armed(&self) -> bool {
        self.merge_queue.is_some() || self.auto_merge_enabled == Some(true)
    }

    pub fn queued_or_auto_merge_label(&self) -> String {
        auto_merge_badge_label(self.merge_queue.as_ref(), self.auto_merge_method.as_deref())
    }

    pub fn of(s: &AppState, view: &OpenPullRequestView) -> Self {
        let env_id = view.environment_id.as_deref();
        let detail = view.detail.as_ref();
        let list_entry = s
            .pull_requests_for_env(env_id)
            .iter()
            .find(|p| p.number == view.number && p.repository.eq_ignore_ascii_case(&view.repository));
        let live = s.env_is_live(env_id);
        // Until a server's pull request loads, nothing says what may be done to it.
        let can_operate = s.env_can(env_id, "orchestration:operate") && (detail.is_some() || !live);
        let caps = detail.and_then(|d| d.capabilities.as_ref());
        let perms = detail.and_then(|d| d.viewer_permissions.as_ref());
        // Respect explicit `viewerPermissions` from the server strictly (matching Electron's
        // `canPerformPullRequestAction`): an empty `verdicts`/`actions` list means NO verdicts/
        // actions are permitted (e.g. GitHub forbids approving your own PR). Only default-allow
        // when `viewer_permissions` is absent (older server or offline fixture).
        let may = |action: &str| {
            can_operate
                && caps.is_none_or(|c| c.actions.iter().any(|a| a == action))
                && perms.is_none_or(|p| p.actions.iter().any(|a| a == action))
        };
        let may_explicit = |action: &str| {
            can_operate
                && caps.is_some_and(|c| c.actions.iter().any(|a| a == action))
                && perms.is_none_or(|p| p.actions.iter().any(|a| a == action))
        };
        let is_own_pr = {
            let author = match detail {
                Some(d) => d.author.as_ref(),
                None => list_entry.and_then(|e| e.author.as_deref()),
            }
            .map(|a| a.login.trim())
            .filter(|l| !l.is_empty());
            let host = view
                .host
                .as_deref()
                .or_else(|| list_entry.map(|e| e.host.as_str()))
                .unwrap_or("")
                .trim();
            let viewers = s.pr_viewers_for_env(env_id);
            let viewer = (!host.is_empty())
                .then(|| {
                    viewers
                        .iter()
                        .find(|(h, _)| h.eq_ignore_ascii_case(host))
                        .map(|(_, v)| v.as_str())
                })
                .flatten()
                .or_else(|| {
                    (viewers.len() == 1)
                        .then(|| viewers.values().next().map(String::as_str))
                        .flatten()
                })
                .map(str::trim)
                .filter(|v| !v.is_empty());
            match (author, viewer) {
                (Some(a), Some(v)) => a.eq_ignore_ascii_case(v),
                _ => false,
            }
        };
        let can_approve = can_operate
            && match perms {
                Some(p) => p.verdicts.iter().any(|v| v == "approve"),
                None => !live || !is_own_pr,
            };
        let review = caps.and_then(|c| c.review.as_ref());
        let state = view_state(view);
        let is_open = state.eq_ignore_ascii_case("open");
        let verdicts: Vec<ReviewVerdict> = ReviewVerdict::ALL
            .into_iter()
            .filter(|verdict| is_open && can_operate && match (*verdict, perms) {
                (ReviewVerdict::Approve, _) => can_approve,
                (_, None) => !live,
                (_, Some(perms)) => {
                    let says = |list: &[String]| list.iter().any(|v| v == verdict.wire());
                    says(&perms.verdicts) && review.is_some_and(|r| says(&r.verdicts))
                }
            })
            .collect();
        let can_comment_lines = !verdicts.is_empty()
            && (!live
                || (review.is_some_and(|r| r.inline_comment)
                    && perms.is_some_and(|p| p.comment != Some(false))));
        // Without a server's word for it, only the demo's pull requests can be closed.
        let may_change = |action: &str| may_explicit(action) || (!live && can_operate);
        let merge_methods = view.allowed_merge_methods();
        let merge_method = view.effective_merge_method();
        let detail_mergeability = detail.map(|d| folded(Some(&d.mergeability))).unwrap_or_default();
        let effective_mergeability = if !detail_mergeability.is_empty() {
            detail_mergeability
        } else {
            folded(list_entry.map(|e| e.mergeability.as_str()))
        };
        let stack_position = view.stack_position(list_entry.and_then(|e| e.stack.as_deref()));
        let stack_base = view
            .stack
            .as_ref()
            .map(|st| st.base.clone())
            .or_else(|| detail.and_then(|d| d.stack.as_ref()).map(|st| st.base.clone()))
            .or_else(|| list_entry.and_then(|e| e.stack.as_ref()).map(|st| st.base.clone()))
            .filter(|b| !b.is_empty());
        let (stack_merge_count, stack_merge_blocked) = if view.supports_stack_actions() {
            match view.stack_merge_payload(live) {
                Ok(Some((_, heads))) => (Some(heads.len()), None),
                Ok(None) => (None, None),
                Err(reason) => (
                    view.stack_merge_layers().map(|layers| layers.len()),
                    Some(reason),
                ),
            }
        } else {
            (None, None)
        };
        let is_draft = detail.is_some_and(|d| d.is_draft)
            || (detail.is_none() && list_entry.is_some_and(|e| e.is_draft));
        let conflicting = matches!(effective_mergeability.as_str(), "conflicting" | "dirty");
        let unresolved_threads_block_merge =
            detail.is_some_and(|d| d.unresolved_threads_block_merge == Some(true));
        let merge_queue = detail
            .map(|d| d.merge_queue.clone())
            .unwrap_or_else(|| list_entry.and_then(|e| e.merge_queue.as_deref().cloned()));
        let auto_merge_enabled = detail
            .and_then(|d| d.auto_merge_enabled)
            .or_else(|| list_entry.and_then(|e| e.auto_merge_enabled));
        let auto_merge_method = detail
            .map(|d| d.auto_merge_method.clone())
            .unwrap_or_else(|| list_entry.and_then(|e| e.auto_merge_method.clone()));
        let merge_pending = if merge_queue.is_some() {
            Some("In merge queue")
        } else if auto_merge_enabled == Some(true) {
            Some("Auto-merge on")
        } else {
            None
        };
        let can_enable_auto_merge = may_explicit("enable-auto-merge") && merge_method.is_some();
        let can_disable_auto_merge = detail.is_some() && may("disable-auto-merge");
        let checks_pending = detail.map_or_else(
            || folded(list_entry.and_then(|e| e.checks_state.as_deref())) == "pending",
            |d| {
                d.checks.iter().any(|ck| {
                    matches!(
                        ck.outcome(),
                        CheckOutcome::Pending | CheckOutcome::ActionRequired
                    )
                })
            },
        );
        let prefer_auto_merge = auto_merge_enabled == Some(false)
            && merge_queue.is_none()
            && checks_pending
            && can_enable_auto_merge
            && !is_draft
            && !conflicting;
        Self {
            can_approve,
            verdicts,
            can_comment_lines,
            range_comments: !live || review.is_some_and(|r| r.range_comment == Some(true)),
            can_close: is_open && may_change("close"),
            can_reopen: state.eq_ignore_ascii_case("closed") && may_change("reopen"),
            can_mark_ready: may("ready"),
            can_merge: may("merge") && merge_method.is_some(),
            can_enable_auto_merge,
            can_disable_auto_merge,
            prefer_auto_merge,
            auto_merge_enabled,
            auto_merge_method,
            merge_queue,
            merge_methods,
            merge_method,
            merge_pending,
            is_draft,
            conflicting,
            unresolved_threads_block_merge,
            approved: detail.is_some_and(|d| folded(d.review_decision.as_deref()) == "approved"),
            stack_position,
            stack_merge_count,
            stack_base,
            stack_merge_blocked,
        }
    }

    /// Whether the merge button works right now.
    pub fn merge_ready(&self) -> bool {
        self.can_merge
            && !self.is_draft
            && !self.conflicting
            && !self.unresolved_threads_block_merge
            && self.merge_pending.is_none()
    }
}

pub(crate) fn merge_label(method: Option<&str>) -> &'static str {
    match method {
        Some("squash") => "Squash and merge",
        Some("rebase") => "Rebase and merge",
        Some("fast-forward") => "Fast-forward",
        _ => "Merge",
    }
}

fn merge_method_short(method: &str) -> &str {
    match method {
        "squash" => "Squash",
        "merge" => "Merge",
        "rebase" => "Rebase",
        "fast-forward" => "Fast-forward",
        other => other,
    }
}

/// Renders the live merge-queue / auto-merge status pill and optional cancel button.
pub(crate) fn queued_merge_controls(
    view: &OpenPullRequestView,
    gate: &PrGate,
    compact: bool,
    badge_key: &'static str,
    cancel_key: &'static str,
    k: &Kit,
) -> El {
    let c = &k.c;
    let label = gate.queued_or_auto_merge_label();
    let unmergeable = gate.merge_queue.as_ref().is_some_and(|mq| mq.is_unmergeable());
    let ready = gate
        .merge_queue
        .as_ref()
        .is_some_and(|mq| mq.state.eq_ignore_ascii_case("mergeable"));
    let (glyph, fg, fill, border) = if unmergeable {
        (
            &ICON_ALERT_TRIANGLE,
            c.danger.fg,
            c.danger.bg.alpha(0.18),
            c.danger.fg.alpha(if compact { 0.55 } else { 0.5 }),
        )
    } else if ready {
        (
            &ICON_PR_MERGED,
            c.success.fg,
            c.success.bg.alpha(0.18),
            c.success.fg.alpha(0.45),
        )
    } else {
        (
            &ICON_PR_MERGED,
            c.info.fg,
            c.bg_accent.alpha(0.16),
            c.bg_accent.alpha(0.45),
        )
    };
    let tip = if gate.is_merge_queued() {
        if unmergeable {
            format!("{label}: blocked in the merge queue — check failing queue checks or conflicts")
        } else {
            format!("{label}: the host will merge this automatically once queue checks pass")
        }
    } else {
        format!("{label}: the host will merge this automatically once its requirements are met")
    };
    let badge = icon_tooltip(
        row()
            .role("status")
            .label(label.clone())
            .h(if compact { 26.0 } else { 32.0 })
            .px(if compact { 9.0 } else { 10.0 })
            .gap(if compact { 5.5 } else { 6.0 })
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .fill(fill)
            .border(1.0, border)
            .child(icon(glyph, if compact { 12.5 } else { 13.5 }).color(fg).shrink_by(0.0))
            .child(text(label).font(k.ty.small_medium).color(fg).shrink_by(0.0)),
        badge_key,
        tip,
        None,
        Placement::Bottom,
    );
    let mut out = row()
        .gap(if compact { 6.0 } else { 4.0 })
        .center_y()
        .shrink_by(0.0)
        .child(badge);
    if gate.can_disable_auto_merge {
        let cancel_tip = if gate.is_merge_queued() {
            "Remove from merge queue"
        } else {
            "Disable auto-merge"
        };
        let mut cancel = IconButton::new(&ICON_CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .label(cancel_tip)
            .disabled(view.action_busy.is_some())
            .on_press(|s: &mut AppState| s.disable_active_pr_auto_merge());
        if compact {
            cancel = cancel.control_size(ControlSize::Small);
        }
        out = out.child(icon_tooltip(
            cancel.build(k),
            cancel_key,
            cancel_tip,
            None,
            Placement::Bottom,
        ));
    }
    out
}

fn lowercase_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Derives `(button_label, tooltip)` for the merge / auto-merge button, shared between the PR
/// detail drawer (`compact = true`) and the full PR page (`compact = false`).
pub(crate) fn merge_action_copy(
    view: &OpenPullRequestView,
    gate: &PrGate,
    confirming: bool,
    compact: bool,
    ready_highlight: bool,
) -> (String, String) {
    let auto_merge = gate.prefer_auto_merge;
    let full_method = merge_label(gate.merge_method.as_deref());
    let base_label = if auto_merge {
        if let Some(count) = gate
            .stack_merge_count
            .filter(|_| view.supports_stack_auto_merge())
        {
            if count > 1 {
                format!("Auto-merge stack ({count})")
            } else {
                "Auto-merge stack".to_owned()
            }
        } else {
            "Auto-merge".to_owned()
        }
    } else if let Some(count) = gate.stack_merge_count {
        if count > 1 {
            format!("Merge stack ({count})")
        } else {
            "Merge stack".to_owned()
        }
    } else if compact {
        "Merge PR".to_owned()
    } else {
        full_method.to_owned()
    };

    let label = if view.action_busy.as_deref() == Some("enable-auto-merge") {
        "Enabling…".to_owned()
    } else if view.action_busy.as_deref() == Some("merge") {
        if gate.stack_merge_count.is_some() {
            "Merging stack…".to_owned()
        } else {
            "Merging…".to_owned()
        }
    } else if let Some(pending) = gate.merge_pending {
        pending.to_owned()
    } else if confirming {
        format!("Confirm {}", lowercase_first(&base_label))
    } else {
        base_label
    };

    let tooltip = if let Some(reason) = gate.stack_merge_blocked.as_deref() {
        reason.to_owned()
    } else if auto_merge {
        format!(
            "Merge by itself on {} ({}) once checks and requirements pass",
            host_name(view),
            full_method.to_lowercase()
        )
    } else if gate.is_draft {
        "Mark PR ready for review before merging".to_owned()
    } else if gate.unresolved_threads_block_merge {
        "Resolve all threads before merging".to_owned()
    } else if let Some(count) = gate.stack_merge_count {
        let base = gate.stack_base.as_deref().unwrap_or("base");
        format!(
            "Merge stack through #{} ({}) into {base} ({})",
            view.number,
            count_label(count, "PR", "PRs"),
            full_method.to_lowercase()
        )
    } else if compact && !ready_highlight {
        "Merge pull request (still waiting on review or checks)".to_owned()
    } else if compact {
        format!("Merge this pull request on {}", host_name(view))
    } else {
        format!("{full_method} on {}", host_name(view))
    };

    (label, tooltip)
}

/// Ghost "Cancel" button paired with a pending merge confirmation.
pub(crate) fn merge_cancel_button(key: &'static str, compact: bool, busy: bool, k: &Kit) -> El {
    let mut btn = Button::new("Cancel")
        .key(key)
        .variant(ButtonVariant::Ghost)
        .disabled(busy)
        .on_press(|s: &mut AppState| s.pr_confirm_merge = None);
    if compact {
        btn = btn.control_size(ControlSize::Small);
    }
    btn.build(k)
}

/// Renders an "Open PR thread" button (`Needs you` / `Working…` / `PR thread`) opening `thr` with
/// an untouched composer.
pub(crate) fn pr_thread_button(
    thr: &ThreadShell,
    key: &'static str,
    compact: bool,
    reflect_live_state: bool,
    shortcut: Option<&'static str>,
    k: &Kit,
) -> El {
    let tid = thr.id.clone();
    let title = if thr.title.trim().is_empty() {
        "PR thread"
    } else {
        thr.title.as_str()
    };
    let active = reflect_live_state && (thr.is_working_or_waiting() || thr.needs_attention());
    let btn_lbl = if !reflect_live_state {
        "PR thread"
    } else if thr.needs_attention() {
        "Needs you"
    } else if thr.is_working_or_waiting() {
        "Working…"
    } else {
        "PR thread"
    };
    let mut btn = Button::new(btn_lbl)
        .icon(if active { &ICON_BRANCH } else { &ICON_SPARK })
        .variant(ButtonVariant::Outline)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.open_thread_with_prefill(tid.clone(), None, tx);
        });
    if compact {
        btn = btn.control_size(ControlSize::Small);
    }
    icon_tooltip(
        btn.build(k),
        key,
        format!("Open PR thread: {title}"),
        shortcut,
        Placement::Bottom,
    )
}

/// Approve / Approved button shared between the PR drawer and full PR page. Pass `""` for `key`
/// when an outer `icon_tooltip` provides the element key.
pub(crate) fn pr_approve_button(
    view: &OpenPullRequestView,
    gate: &PrGate,
    variant: ButtonVariant,
    disabled: bool,
    compact: bool,
    key: &'static str,
    k: &Kit,
) -> El {
    let label = if view.action_busy.as_deref() == Some("approve") {
        "Approving…"
    } else if gate.approved {
        "Approved"
    } else {
        "Approve"
    };
    let mut btn = Button::new(label)
        .key(key)
        .icon(&ICON_CHECK)
        .variant(variant)
        .disabled(disabled)
        .on_press(|s: &mut AppState| s.approve_active_pr());
    if compact {
        btn = btn.control_size(ControlSize::Small);
    }
    btn.build(k)
}

/// Ready-for-review button shared between the PR drawer and full PR page. Pass `""` for `key` when
/// an outer `icon_tooltip` provides the element key.
pub(crate) fn pr_ready_button(
    view: &OpenPullRequestView,
    variant: ButtonVariant,
    disabled: bool,
    compact: bool,
    key: &'static str,
    k: &Kit,
) -> El {
    let label = if view.action_busy.as_deref() == Some("ready") {
        "Marking ready…"
    } else {
        "Ready for review"
    };
    let mut btn = Button::new(label)
        .key(key)
        .variant(variant)
        .disabled(disabled)
        .on_press(|s: &mut AppState| s.mark_active_pr_ready());
    if compact {
        btn = btn.control_size(ControlSize::Small);
    }
    btn.build(k)
}

/// Monospace `"Stack {pos}/{total}"` accent badge shown in PR headers.
pub(crate) fn stack_position_badge(pos: usize, total: usize, k: &Kit) -> El {
    Badge::new(format!("Stack {pos}/{total}"))
        .tinted(BadgeVariant::Accent, k)
        .mono()
        .build(k)
        .shrink_by(0.0)
}

/// Crisp bottom-underlined tab button with optional tabular count badge, shared by the PR detail
/// drawer (`compact = true`), PR page tabs, and Pull Requests / Issues switcher (`compact = false`).
pub(crate) fn pr_tab_button(
    key: &'static str,
    label: &'static str,
    count: Option<usize>,
    active: bool,
    compact: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let a11y_label = count.map_or_else(|| label.to_owned(), |n| format!("{label}, {n}"));
    col()
        .key(key)
        .role("tab")
        .label(a11y_label)
        .a11y_selected(active)
        .tab_stop(k)
        .cursor(Cursor::Pointer)
        .shrink_by(0.0)
        .child(
            row()
                .h(if compact { 30.0 } else { 32.0 })
                .px(if compact { 8.0 } else { 10.0 })
                .gap(if compact { 5.0 } else { 6.0 })
                .radius(k.radius.sm)
                .center_y()
                .hover_fill(c.hover)
                .child(
                    text(label)
                        .font(match (compact, active) {
                            (true, true) => meta_medium_font(k),
                            (true, false) => meta_font(k),
                            (false, true) => k.ty.ui_medium,
                            (false, false) => k.ty.ui,
                        })
                        .color(if active { c.text_strong } else { c.text_muted }),
                )
                .children(count.map(|n| {
                    num(
                        group_digits(n as u64),
                        meta_font(k),
                        if active { c.text_muted } else { c.text_faint },
                    )
                })),
        )
        .child(
            el().w_full()
                .h(2.0)
                .radius(1.0)
                .fill(if active { c.bg_accent } else { Color::TRANSPARENT }),
        )
}

pub(crate) fn file_status_color(status: FileStatus, k: &Kit) -> Color {
    match status {
        FileStatus::Added => k.c.success.fg,
        FileStatus::Deleted => k.c.danger.fg,
        FileStatus::Renamed | FileStatus::Copied => k.c.warning.fg,
        FileStatus::Modified => k.c.info.fg,
    }
}

/// Summary and Expand/Collapse-all toolbar for a PR's changed files list.
pub(crate) fn pr_files_toolbar(
    view: &OpenPullRequestView,
    toolbar_key: &'static str,
    pad_x: f32,
    pad_y: f32,
    bg: Option<Color>,
    open_on_page: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let file_count = view.diff_state.files().len();
    let viewed_count = view.viewed_count();
    let all_collapsed = view.all_files_collapsed();
    let summary = format!(
        "{}  ·  {viewed_count} / {file_count} viewed",
        count_label(file_count, "file", "files"),
    );
    let toggle_label = if all_collapsed {
        "Expand all"
    } else {
        "Collapse all"
    };
    let mut bar = row()
        .key(toolbar_key)
        .w_full()
        .px(pad_x)
        .gap(if bg.is_some() { 10.0 } else { 8.0 })
        .center_y()
        .child(
            text(summary)
                .font(k.ty.small_medium)
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(el().grow(1.0))
        .children(open_on_page.then(|| {
            small_button("pr-files-open-page", "Open full diff in PRs", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState, tx: &mut Tx| s.open_active_pr_diff_on_page(None, tx))
                .build(k)
                .shrink_by(0.0)
        }))
        .child(
            small_button("pr-files-toggle-all", toggle_label, ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| {
                    if let Some(view) = s.active_pr_view.as_mut() {
                        let collapse = !view.all_files_collapsed();
                        view.set_diff_collapsed_all(collapse);
                    }
                })
                .build(k)
                .shrink_by(0.0),
        );
    if pad_y > 0.0 {
        bar = bar.py(pad_y);
    }
    if let Some(fill) = bg {
        bar = bar.fill(fill);
    }
    bar
}

/// Collapsible file header button for a PR diff file (`"pr-file-toggle/{idx}"`).
pub(crate) fn pr_file_toggle_button(
    view: &OpenPullRequestView,
    idx: usize,
    collapsed: bool,
    comment_count: usize,
    pad_l: f32,
    full_height: bool,
    k: &Kit,
) -> El {
    let Some(file) = view.diff_state.files().get(idx) else {
        return el();
    };
    let c = &k.c;
    let viewed = view.is_file_viewed(idx);
    let path = file.path().to_owned();
    let mut btn = row()
        .key(format!("pr-file-toggle/{idx}"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .pl(pad_l)
        .pr(if full_height { 8.0 } else { 10.0 })
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .role("button")
        .label(format!(
            "{} {path}",
            if collapsed { "Expand" } else { "Collapse" }
        ))
        .expanded(!collapsed)
        .on_press(move |s: &mut AppState| {
            if let Some(view) = s.active_pr_view.as_mut() {
                let next = !view.diff_state.collapsed(idx);
                view.diff_state.set_collapsed(idx, next);
            }
        });
    btn = if full_height { btn.h_full() } else { btn.py(7.0) };
    btn = btn
        .child(
            icon(
                if collapsed {
                    &ICON_CHEVRON_RIGHT
                } else {
                    &ICON_CHEVRON_DOWN
                },
                if full_height { 12.0 } else { 11.0 },
            )
            .color(c.icon_muted)
            .shrink_by(0.0),
        )
        .child(
            icon(&ICON_FILE, if full_height { 13.0 } else { 12.0 })
                .color(file_status_color(file.status, k))
                .shrink_by(0.0),
        )
        .child(
            text(path)
                .font(k.ty.small_medium.mono())
                .color(if viewed { c.text_muted } else { c.text_base })
                .truncate_head()
                .min_w(0.0)
                .shrink(),
        );
    if comment_count > 0 {
        btn = btn.child(
            Badge::new(count_label(comment_count, "comment", "comments"))
                .tinted(BadgeVariant::Accent, k)
                .build(k),
        );
    }
    btn.child(el().grow(1.0))
        .child(diff_stat(file.additions(), file.deletions(), k))
}

/// Per-file "Viewed" checkbox toggle (`"pr-file-viewed/{idx}"`).
pub(crate) fn pr_file_viewed_button(
    idx: usize,
    viewed: bool,
    pad_r: f32,
    full_height: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut btn = row()
        .key(format!("pr-file-viewed/{idx}"))
        .pl(if full_height { 10.0 } else { 8.0 })
        .pr(pad_r)
        .gap(if full_height { 6.0 } else { 5.0 })
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .role("checkbox")
        .label("Viewed")
        .checked(viewed)
        .tab_stop(k)
        .on_press(move |s: &mut AppState| {
            s.toggle_active_pr_file_viewed(idx);
        })
        .child(check_box(viewed, k))
        .child(
            text("Viewed")
                .font(k.ty.small)
                .color(if viewed { c.text_base } else { c.text_muted })
                .nowrap(),
        );
    if full_height {
        btn = btn.h_full();
    } else {
        btn = btn.py(7.0);
    }
    btn
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::ui::theme::FastHasher::new();
    s.hash(&mut h);
    h.finish()
}

pub(crate) fn pr_markdown(body: &str, text_w: f32, k: &Kit) -> El {
    crate::ui::timeline::build_scroll_wide_markdown(
        Markdown::new(body)
            .selectable(true)
            .on_link_tx(AppState::handle_markdown_link_tx)
            .on_link_hover(AppState::handle_markdown_link_hover),
        body,
        text_w,
        k,
    )
}

pub(crate) fn pr_markdown_memo(key: String, body: &str, text_w: f32, k: &Kit) -> El {
    let dark = crate::ui::theme::is_dark(k);
    let ver = (dark, text_w.to_bits(), hash_str(body), body.len());
    crate::ui::custom::memo(key, ver, || pr_markdown(body, text_w, k))
}

/// Runs the PR smart action button according to the 3-state PR thread contract:
/// 1. If the PR already has a dedicated PR action thread (`existing_pr_action`), reuse it.
/// 2. Otherwise, fork a new isolated-worktree PR thread from `fork_parent` (if a linked parent
///    thread exists) or launch a fresh isolated-worktree PR thread, and remember it for this PR.
#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_pr_agent(
    s: &mut AppState,
    tx: &mut Tx,
    pr: &PullRequestEntry,
    existing_pr_action: Option<String>,
    fork_parent: Option<String>,
    action: Option<&PrSmartAction>,
    prompt: &str,
    background: bool,
) {
    let label = action.map(|a| a.label);
    let title = pr_quick_action_thread_title(label, pr.number, &pr.title);
    let link = Some(make_resolved_pr_link(pr));
    let reusable = existing_pr_action.filter(|tid| {
        s.thread_by_id(tid)
            .is_some_and(|t| t.deleted_at.is_none() && !t.is_archived() && !t.is_side_chat())
    });
    if let Some(tid) = reusable {
        if background {
            s.send_pr_followup_in_background(
                tid,
                prompt.to_owned(),
                link,
                label.unwrap_or("PR thread"),
            );
        } else {
            s.continue_thread_for_pr(tid, prompt.to_owned(), link, tx);
        }
    } else if background {
        s.launch_pr_thread_in_background(
            fork_parent,
            pr.project_id.clone(),
            title,
            prompt.to_owned(),
            link,
            label.unwrap_or("PR thread"),
        );
    } else if let Some(parent_tid) = fork_parent.filter(|pid| s.thread_by_id(pid).is_some()) {
        s.fork_thread_for_pr(parent_tid, title, prompt.to_owned(), link, tx);
    } else {
        s.start_thread_for_pr_with_prefill(pr.project_id.clone(), title, prompt.to_owned(), link, tx);
    }
}

pub(crate) fn render_overview(
    s: &AppState,
    view: &OpenPullRequestView,
    text_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut body = col().w_full().gap(14.0);

    if let Some(detail) = view.detail.as_ref() {
        // Reviewers & labels
        if !detail.labels.is_empty() || !detail.reviewers.is_empty() {
            let mut chips = row().w_full().gap(6.0).flex_wrap().center_y();
            for lbl in &detail.labels {
                chips = chips.child(
                    Badge::new(lbl.name.clone())
                        .tinted(BadgeVariant::Subtle, k)
                        .build(k),
                );
            }
            for rev in &detail.reviewers {
                chips = chips.child(
                    Badge::new(format!("@{}", rev.login))
                        .tinted(BadgeVariant::Neutral, k)
                        .mono()
                        .build(k),
                );
            }
            body = body.child(chips);
        }

        // PR Description
        let desc = detail.body.trim();
        body = body.child(
            col()
                .w_full()
                .radius(k.radius.md)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .clip_rounded(k.radius.md)
                .child(
                    row()
                        .w_full()
                        .px(14.0)
                        .py(8.0)
                        .fill(c.layer_02.alpha(0.32))
                        .child(
                            text("Description")
                                .font(meta_medium_font(k))
                                .color(c.text_muted),
                        ),
                )
                .child(h_hairline(k))
                .child(
                    col().w_full().px(14.0).py(12.0).child(if desc.is_empty() {
                        text("No description provided.")
                            .font(k.ty.ui)
                            .color(c.text_faint)
                    } else {
                        pr_markdown_memo(format!("pr-desc-md/{}", view.key), desc, text_w, k)
                    }),
                ),
        );

        // Review guide card (shown when enabled in server settings or already loaded)
        let show_guide = s.env_review_guides_enabled(view.environment_id.as_deref())
            || view.review_guide.is_some()
            || view.review_guide_loading;
        if show_guide {
            body = body.child(render_review_guide_card(s, view, k));
        }
    } else if view.loading {
        body = body.child(
            centered_status(
                Some(loading_spinner(14.0, c.text_muted)),
                format!("Loading pull request details from {}…", host_name(view)),
                None,
                None,
                k,
            )
            .py(36.0),
        );
    } else if let Some(err) = view.error.as_deref() {
        body = body.child(load_error(
            "pr-view-retry",
            "Couldn’t load this pull request",
            err,
            AppState::refresh_active_pr,
            k,
        ));
    } else {
        body = body.child(not_loaded("Connect to a server to read this pull request.", false, k));
    }

    // Conversation & reviews
    if let Some(err) = view.activity_error.as_deref().filter(|_| view.detail.is_some()) {
        body = body.child(load_error(
            "pr-activity-retry",
            "Couldn’t load the comments",
            err,
            AppState::retry_active_pr_activity,
            k,
        ));
    }
    let comments = conversation(view);
    if !comments.is_empty() {
        let mut section = col().w_full().gap(10.0).child(
            group_label("Reviews and comments", Some(comments.len()), k),
        );
        let hidden = comments.len().saturating_sub(view.comments_shown);
        let dark = crate::ui::theme::is_dark(k);
        let width_bits = text_w.to_bits();
        for (idx, comment) in comments.iter().take(view.comments_shown).enumerate() {
            let author = comment
                .author
                .as_ref()
                .map_or("Someone", |a| a.login.as_str());
            let rel = format_relative_time(&comment.created_at);
            let txt = comment.body.trim();
            let card_ver = (
                dark,
                width_bits,
                author,
                comment.review_state.as_deref(),
                comment.path.as_deref(),
                rel.as_str(),
                hash_str(txt),
                txt.len(),
            );
            let card = crate::ui::custom::memo(format!("pr-comment/{idx}"), card_ver, || {
                let mut hdr = row()
                    .w_full()
                    .px(12.0)
                    .py(7.0)
                    .gap(7.0)
                    .center_y()
                    .fill(c.layer_02.alpha(0.32))
                    .child(text(author.to_owned()).font(meta_medium_font(k)).color(c.text_strong));
                if let Some(rs) = comment.review_state.as_deref().filter(|s| !s.is_empty()) {
                    let state = folded(Some(rs));
                    let (label, color) = match state.as_str() {
                        "approved" => ("Approved", c.success.fg),
                        "changes-requested" => ("Requested changes", c.danger.fg),
                        "dismissed" => ("Dismissed", c.text_muted),
                        _ => ("Reviewed", c.text_muted),
                    };
                    hdr = hdr.child(text(label).font(meta_medium_font(k)).color(color));
                }
                if let Some(path) = comment.path.as_deref().filter(|p| !p.is_empty()) {
                    hdr = hdr.child(
                        text(path.to_owned())
                            .font(mono_tiny(k))
                            .color(c.text_faint)
                            .truncate()
                            .shrink(),
                    );
                }
                hdr = hdr
                    .child(el().grow(1.0))
                    .child(faint_meta(rel.clone(), k));

                let mut card = col()
                    .w_full()
                    .radius(k.radius.md)
                    .fill(c.layer_01)
                    .border(1.0, c.border_weak)
                    .clip_rounded(k.radius.md)
                    .child(hdr);
                if !txt.is_empty() {
                    card = card
                        .child(h_hairline(k))
                        .child(col().w_full().px(12.0).py(10.0).child(pr_markdown(txt, text_w, k)));
                }
                card
            });
            section = section.child(card);
        }
        if hidden > 0 {
            section = section.child(
                row().w_full().child(
                    small_button(
                        "pr-comments-more",
                        format!(
                            "Show {} more, {hidden} left",
                            hidden.min(OpenPullRequestView::COMMENTS_PAGE)
                        ),
                        ButtonVariant::Ghost,
                    )
                    .on_press(|s: &mut AppState| s.show_more_pr_comments())
                    .build(k),
                ),
            );
        }
        body = body.child(section);
    }

    if let Some(act) = view.activity.as_ref()
        && !act.review_threads.is_empty()
    {
        let mut threads: Vec<&PullRequestReviewThread> = act.review_threads.iter().collect();
        threads.sort_by_key(|t| t.is_resolved);
        body = body.child(
            col()
                .w_full()
                .gap(8.0)
                .child(group_label("Comments on the code", Some(threads.len()), k))
                .children(
                    threads
                        .into_iter()
                        .map(|t| review_thread_card(s, view, t, true, text_w, k)),
                ),
        );
    }

    // Top-level PR comment box (`pullRequests.comment`)
    if let Some(detail) = view.detail.as_ref() {
        let perms = detail.viewer_permissions.as_ref();
        let can_comment = s.env_can(view.environment_id.as_deref(), "source-control:write")
            && perms.is_none_or(|p| p.comment != Some(false));
        if can_comment {
            let solid_k = crate::ui::custom::kit::solid(k);
            let sc = &solid_k.c;
            let sending = view.action_busy.as_deref() == Some("comment:pr");
            let busy = view.action_busy.is_some();
            body = body.child(
                col()
                    .key("pr-comment-box")
                    .w_full()
                    .px(12.0)
                    .py(12.0)
                    .gap(8.0)
                    .radius(solid_k.radius.md)
                    .fill(sc.layer_01)
                    .border(1.0, sc.border_weak)
                    .child(
                        row()
                            .w_full()
                            .px(10.0)
                            .py(7.0)
                            .radius(solid_k.radius.md)
                            .fill(sc.bg_base)
                            .border(
                                1.0,
                                if s.pr_comment.focused {
                                    sc.border_focus
                                } else {
                                    sc.border_base
                                },
                            )
                            .opacity(if sending { 0.6 } else { 1.0 })
                            .child(
                                TextArea::new(&s.pr_comment)
                                    .plain()
                                    .width(None)
                                    .placeholder("Add a comment…")
                                    .auto_grow(2, 8)
                                    .read_only(sending)
                                    .return_inserts_newline(true)
                                    .on_edit(|s: &mut AppState| &mut s.pr_comment)
                                    .on_submit(|s: &mut AppState, _: &mut Tx| s.send_pr_comment())
                                    .build(&solid_k)
                                    .grow(1.0)
                                    .key("pr-comment-input"),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text("⌘↩ to comment")
                                    .grow(1.0)
                                    .font(meta_font(&solid_k))
                                    .color(sc.text_faint),
                            )
                            .child(
                                small_button(
                                    "pr-comment-send",
                                    if sending { "Commenting…" } else { "Comment" },
                                    ButtonVariant::Contrast,
                                )
                                .disabled(busy || s.pr_comment.text.trim().is_empty())
                                .on_press(|s: &mut AppState| s.send_pr_comment())
                                .build(&solid_k),
                            ),
                    ),
            );
        }
    }

    body
}

fn render_review_guide_card(s: &AppState, view: &OpenPullRequestView, k: &Kit) -> El {
    let c = &k.c;
    let env_id = view.environment_id.as_deref();
    let can_operate = s.env_is_live(env_id) && s.env_can(env_id, "orchestration:operate");
    let running = view.review_guide_loading
        || view.review_guide.as_ref().is_some_and(|rg| {
            matches!(
                rg.run,
                Some(crate::protocol::PullRequestReviewGuideRun::Running { .. })
            )
        });
    let has_guide = view
        .review_guide
        .as_ref()
        .and_then(|rg| rg.guide.as_ref())
        .is_some();

    let mut card = col()
        .key("pr-review-guide-card")
        .w_full()
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.md)
        .child(
            row()
                .w_full()
                .px(14.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .fill(c.layer_02.alpha(0.32))
                .child(icon(&ICON_SPARK, 12.5).color(c.icon_accent).shrink_by(0.0))
                .child(
                    text("Review guide")
                        .font(meta_medium_font(k))
                        .color(c.text_strong)
                        .grow(1.0),
                )
                .child(
                    small_button(
                        "pr-review-guide-generate",
                        if running {
                            "Generating…"
                        } else if has_guide {
                            "Regenerate"
                        } else {
                            "Generate review guide"
                        },
                        ButtonVariant::Outline,
                    )
                    .disabled(!can_operate || running)
                    .on_press(AppState::generate_active_pr_review_guide)
                    .build(k),
                ),
        )
        .child(h_hairline(k));

    let mut content = col().w_full().px(14.0).py(12.0).gap(10.0);
    if let Some(err) = view.review_guide_error.as_deref() {
        content = content.child(
            text(err.to_owned())
                .font(k.ty.small)
                .color(c.danger.fg)
                .wrap(),
        );
    } else if running {
        content = content.child(
            row()
                .gap(8.0)
                .center_y()
                .child(loading_spinner(13.0, c.text_muted))
                .child(
                    text("Generating a guided walkthrough of these changes…")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    } else if let Some(crate::protocol::PullRequestReviewGuideRun::Failed { detail, .. }) =
        view.review_guide.as_ref().and_then(|rg| rg.run.as_ref())
    {
        content = content.child(
            text(format!("Review guide failed: {detail}"))
                .font(k.ty.small)
                .color(c.danger.fg)
                .wrap(),
        );
    } else if let Some(guide) = view.review_guide.as_ref().and_then(|rg| rg.guide.as_ref()) {
        if guide.stops.is_empty() {
            content = content.child(
                text("No review stops in this guide.")
                    .font(k.ty.small)
                    .color(c.text_faint),
            );
        } else {
            for (idx, stop) in guide.stops.iter().enumerate() {
                let mut stop_el = col()
                    .key(format!("pr-guide-stop/{idx}"))
                    .w_full()
                    .gap(4.0)
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .flex_wrap()
                            .child(
                                text(format!("{}. {}", idx + 1, stop.title))
                                    .font(k.ty.small_medium)
                                    .color(c.text_strong),
                            )
                            .children(stop.attention.as_ref().map(|att| {
                                Badge::new(sentence_case(&att.kind))
                                    .tinted(BadgeVariant::Warning, k)
                                    .build(k)
                            })),
                    );
                if !stop.summary.trim().is_empty() {
                    stop_el = stop_el.child(
                        text(stop.summary.trim().to_owned())
                            .font(k.ty.small)
                            .color(c.text_base)
                            .wrap(),
                    );
                }
                if let Some(att) = stop.attention.as_ref().filter(|a| !a.note.trim().is_empty()) {
                    stop_el = stop_el.child(
                        text(att.note.trim().to_owned())
                            .font(meta_font(k))
                            .color(c.warning.fg)
                            .wrap(),
                    );
                }
                if !stop.files.is_empty() {
                    let chips = stop.files.iter().map(|f| {
                        Badge::new(f.path.clone())
                            .tinted(BadgeVariant::Neutral, k)
                            .mono()
                            .build(k)
                    });
                    stop_el = stop_el.child(row().w_full().gap(5.0).flex_wrap().children(chips));
                }
                if !stop.questions.is_empty() {
                    for q in &stop.questions {
                        stop_el = stop_el.child(
                            text(format!("• {q}"))
                                .font(meta_font(k))
                                .color(c.text_muted)
                                .wrap(),
                        );
                    }
                }
                content = content.child(stop_el);
            }
        }
    } else {
        content = content.child(
            text("Generate a structured walkthrough to review this pull request stop by stop.")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }
    card = card.child(content);
    card
}

fn review_thread_comment_ids(
    act: &crate::protocol::PullRequestActivity,
) -> std::collections::HashSet<&str> {
    if act.review_threads.is_empty() {
        return std::collections::HashSet::new();
    }
    act.review_threads
        .iter()
        .flat_map(|t| t.comments.iter().map(|tc| tc.id.as_str()))
        .collect()
}

fn comment_is_visible_in_conversation(
    c: &PullRequestComment,
    in_thread: &std::collections::HashSet<&str>,
) -> bool {
    if in_thread.contains(c.id.as_str()) {
        return false;
    }
    let said_nothing = c.body.trim().is_empty()
        && !matches!(
            folded(c.review_state.as_deref()).as_str(),
            "approved" | "changes-requested"
        );
    !said_nothing
}

fn conversation_count(view: &OpenPullRequestView) -> usize {
    let Some(act) = view.activity.as_ref() else {
        return 0;
    };
    let in_thread = review_thread_comment_ids(act);
    act.comments
        .iter()
        .filter(|c| comment_is_visible_in_conversation(c, &in_thread))
        .count()
}

/// Comments that aren't on a line: those show as review threads, and some hosts list them twice.
/// Sorted newest first (top) to oldest last (bottom) so the latest review/update is immediately
/// visible at the top of the PR Overview.
pub(crate) fn conversation(view: &OpenPullRequestView) -> Vec<&PullRequestComment> {
    let Some(act) = view.activity.as_ref() else {
        return Vec::new();
    };
    let in_thread = review_thread_comment_ids(act);
    let mut indexed: Vec<(usize, &PullRequestComment)> = act
        .comments
        .iter()
        .enumerate()
        .filter(|(_, c)| comment_is_visible_in_conversation(c, &in_thread))
        .collect();
    indexed.sort_by(|(idx_a, a), (idx_b, b)| {
        let ta = parse_iso8601_utc_ms(&a.created_at);
        let tb = parse_iso8601_utc_ms(&b.created_at);
        tb.cmp(&ta)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| idx_b.cmp(idx_a))
    });
    indexed.into_iter().map(|(_, c)| c).collect()
}

/// One review thread with its replies. `with_place` names the file and line, for showing it away
/// from the diff.
pub(crate) fn review_thread_card(
    s: &AppState,
    view: &OpenPullRequestView,
    thread: &PullRequestReviewThread,
    with_place: bool,
    text_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let detail = view.detail.as_ref();
    let caps = detail
        .and_then(|d| d.capabilities.as_ref())
        .and_then(|c| c.review.as_ref());
    let perms = detail.and_then(|d| d.viewer_permissions.as_ref());
    let can_operate = s.env_can(view.environment_id.as_deref(), "orchestration:operate");
    let can_reply = can_operate
        && caps.is_none_or(|r| r.reply)
        && perms.is_none_or(|p| p.comment != Some(false));
    let can_resolve = can_operate
        && caps.is_none_or(|r| r.resolve)
        && perms.is_none_or(|p| p.resolve != Some(false))
        && thread.can_resolve != Some(false);
    let busy = view.action_busy.as_deref();
    let resolving = busy.is_some_and(|b| {
        b.strip_prefix("resolve:").or_else(|| b.strip_prefix("reopen:")) == Some(thread.id.as_str())
    });
    let replying = s.pr_reply_thread() == Some(thread.id.as_str());

    let mut card = col()
        .key(format!("pr-thread/{}", thread.id))
        .w_full()
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.md);
    if with_place {
        let place = match thread.line {
            Some(line) => format!("{}:{line}", thread.path),
            None => thread.path.clone(),
        };
        let mut head = row()
            .w_full()
            .px(12.0)
            .py(7.0)
            .gap(6.0)
            .center_y()
            .fill(c.layer_02.alpha(0.32))
            .child(
                text(place)
                    .shrink()
                    .min_w(0.0)
                    .font(mono_tiny(k))
                    .color(c.text_muted)
                    .truncate(),
            );
        if thread.is_resolved {
            head = head.child(text("Resolved").font(meta_medium_font(k)).color(c.success.fg));
        } else if thread.is_outdated {
            head = head.child(text("Outdated").font(meta_medium_font(k)).color(c.text_muted));
        }
        card = card.child(head).child(h_hairline(k));
    }
    let mut inner = col().w_full().px(12.0).py(9.0).gap(9.0);
    for (i, comment) in thread.comments.iter().enumerate() {
        if i > 0 {
            inner = inner.child(h_hairline(k));
        }
        let login = comment.author.as_ref().map_or("Someone", |a| a.login.as_str());
        let mut who = row()
            .w_full()
            .h(22.0)
            .gap(7.0)
            .center_y()
            .child(text(login.to_owned()).font(k.ty.ui_medium).color(c.text_strong));
        if !comment.created_at.is_empty() {
            who = who.child(faint_meta(format_relative_time(&comment.created_at), k));
        }
        if i == 0 {
            who = who.child(el().grow(1.0));
            if can_reply && !replying {
                let id = thread.id.clone();
                who = who.child(
                    small_button(
                        format!("pr-thread-reply/{}", thread.id),
                        if s.has_pr_reply_draft(&view.key, &thread.id) {
                            "Continue reply"
                        } else {
                            "Reply"
                        },
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_pr_reply(&id);
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(k),
                );
            }
            if can_resolve {
                let (id, resolved) = (thread.id.clone(), !thread.is_resolved);
                who = who.child(
                    small_button(
                        format!("pr-thread-resolve/{}", thread.id),
                        match (resolving, resolved) {
                            (true, true) => "Resolving…",
                            (true, false) => "Reopening…",
                            (false, true) => "Resolve",
                            (false, false) => "Reopen",
                        },
                        ButtonVariant::Ghost,
                    )
                    .disabled(busy.is_some())
                    .on_press(move |s: &mut AppState| s.resolve_pr_thread(&id, resolved))
                    .build(k),
                );
            }
        }
        inner = inner.child(
            col()
                .w_full()
                .gap(4.0)
                .child(who)
                .child(pr_markdown_memo(
                    format!("pr-thread-md/{}/{i}", thread.id),
                    comment.body.trim(),
                    text_w,
                    k,
                )),
        );
    }
    let hidden = thread
        .comment_count
        .unwrap_or_default()
        .saturating_sub(thread.comments.len());
    if hidden > 0 {
        let url = thread
            .comments
            .first()
            .and_then(|c| c.url.clone())
            .unwrap_or_else(|| view.url.clone());
        inner = inner.child(
            text(format!("{} ↗", count_label(hidden, "more reply", "more replies")))
                .key(format!("pr-thread-more/{}", thread.id))
                .role("button")
                .tab_stop(k)
                .label("Read the rest in your browser")
                .cursor(Cursor::Pointer)
                .on_press(move |_: &mut AppState| open_external_url(&url))
                .font(meta_font(k))
                .color(c.text_muted),
        );
    }
    if replying {
        let sending = busy == Some(format!("reply:{}", thread.id).as_str());
        inner = inner.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .px(10.0)
                        .py(7.0)
                        .radius(k.radius.md)
                        .fill(c.bg_base)
                        .border(
                            1.0,
                            if s.pr_reply.focused { c.border_focus } else { c.border_base },
                        )
                        .opacity(if sending { 0.6 } else { 1.0 })
                        .child(
                            // What is on its way is what's written here, and it goes once it's
                            // sent, so nothing can be added to it meanwhile.
                            TextArea::new(&s.pr_reply)
                                .plain()
                                .width(None)
                                .placeholder("Write a reply")
                                .auto_grow(1, 8)
                                .read_only(sending)
                                .return_inserts_newline(true)
                                .on_edit(|s: &mut AppState| &mut s.pr_reply)
                                .on_submit(|s: &mut AppState, _: &mut Tx| s.send_pr_reply())
                                .build(k)
                                .grow(1.0)
                                .key("pr-reply-input"),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text("⌘↩ to reply")
                                .key("pr-reply-hint")
                                .grow(1.0)
                                .font(meta_font(k))
                                .color(c.text_faint),
                        )
                        .child(
                            small_button("pr-reply-cancel", "Cancel", ButtonVariant::Ghost)
                                .disabled(sending)
                                .on_press(|s: &mut AppState| s.discard_pr_reply())
                                .build(k),
                        )
                        .child(
                            small_button(
                                "pr-reply-send",
                                if sending { "Sending…" } else { "Reply" },
                                ButtonVariant::Contrast,
                            )
                            .disabled(busy.is_some() || s.pr_reply.text.trim().is_empty())
                            .on_press(|s: &mut AppState| s.send_pr_reply())
                            .build(k),
                        ),
                ),
        );
    }
    card.child(inner)
}

/// Says that part of the pull request couldn't load, with a button to try again.
pub(crate) fn load_error(
    key: &'static str,
    title: &'static str,
    error: &str,
    retry: fn(&mut AppState),
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .fill(c.danger.bg)
        .border(1.0, c.danger.fg.alpha(0.35))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(text(title).font(k.ty.small_medium).color(c.danger.fg))
                .child(text(error.to_owned()).font(k.ty.small).color(c.text_muted).wrap()),
        )
        .child(
            small_button(key, "Try again", ButtonVariant::Outline)
                .on_press(retry)
                .build(k)
                .shrink_by(0.0),
        )
}

pub(crate) fn not_loaded(message: &'static str, loading: bool, k: &Kit) -> El {
    centered_status(
        loading.then(|| loading_spinner(14.0, k.c.text_muted)),
        message,
        None,
        None,
        k,
    )
    .py(36.0)
}

pub(crate) fn render_checks(s: &AppState, view: &OpenPullRequestView, k: &Kit) -> El {
    let c = &k.c;
    let live = s.env_is_live(view.environment_id.as_deref());
    let Some(detail) = view.detail.as_ref() else {
        if let Some(err) = view.error.as_deref() {
            return load_error(
                "pr-checks-retry",
                "Couldn’t load the checks",
                err,
                AppState::refresh_active_pr,
                k,
            );
        }
        return not_loaded(
            if live {
                "Loading checks…"
            } else {
                "Connect to a server to see the checks."
            },
            view.loading,
            k,
        );
    };
    if detail.checks.is_empty() && view.artifacts.as_ref().is_none_or(|a| a.items.is_empty()) && !view.artifacts_loading {
        return col()
            .w_full()
            .gap(12.0)
            .child(
                centered_status(None, "No checks reported for this pull request.", None, None, k)
                    .py(28.0),
            )
            .children(live.then(|| render_pr_artifacts_section(view, k)));
    }
    let mut list = col().w_full().gap(6.0);
    for (idx, chk) in detail.checks.iter().enumerate() {
        let outcome = chk.outcome();
        let status = outcome.label();
        let dot_color = match outcome {
            CheckOutcome::Passed => c.success.fg,
            CheckOutcome::Failed | CheckOutcome::Cancelled | CheckOutcome::ActionRequired => {
                c.danger.fg
            }
            CheckOutcome::Pending => c.warning.fg,
            CheckOutcome::Skipped | CheckOutcome::Finished => c.text_faint,
        };
        let url_opt = chk.url.clone();
        let mut r = row()
            .key(format!("pr-check/{idx}"))
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(8.0)
            .radius(8.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .center_y()
            .child(status_dot(dot_color))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .gap(2.0)
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(chk.name.clone())
                                    .font(k.ty.small_medium)
                                    .color(c.text_base)
                                    .truncate()
                                    .shrink(),
                            )
                            .children((chk.required == Some(true)).then(|| {
                                text("Required").font(k.ty.small).color(c.text_muted)
                            })),
                    )
                    .children(
                        chk.description
                            .as_deref()
                            .filter(|d| !d.trim().is_empty())
                            .map(|d| {
                                text(d.to_owned())
                                    .font(k.ty.small)
                                    .color(c.text_faint)
                                    .truncate()
                            }),
                    ),
            )
            .child(
                text(status)
                    .font(k.ty.small_medium)
                    .color(dot_color)
                    .shrink_by(0.0),
            );
        if let Some(url) = url_opt.filter(|u| !u.is_empty()) {
            r = r
                .role("button")
                .tab_stop(k)
                .label(format!("Open check {}", chk.name))
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |_s: &mut AppState| open_external_url(&url));
        }
        list = list.child(r);
    }
    if view.artifacts_loading
        || view.artifacts.as_ref().is_some_and(|a| !a.items.is_empty())
        || view.artifacts_error.is_some()
    {
        list = list.child(render_pr_artifacts_section(view, k).pt(8.0));
    }
    list
}

fn render_pr_artifacts_section(view: &OpenPullRequestView, k: &Kit) -> El {
    let c = &k.c;
    let count = view.artifacts.as_ref().map(|a| a.items.len()).filter(|n| *n > 0);
    let mut section = col()
        .key("pr-artifacts-section")
        .w_full()
        .gap(6.0)
        .child(group_label("Artifacts", count, k));
    if let Some(err) = view.artifacts_error.as_deref() {
        section = section.child(
            text(err.to_owned())
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }
    if let Some(arts) = view.artifacts.as_ref() {
        for item in &arts.items {
            let meta = [
                item.author.as_deref(),
                item.commit_sha.as_deref().map(|sha| &sha[..sha.len().min(7)]),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            let mut row_el = col()
                .key(format!("pr-artifact/{}", item.number))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(8.0)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(item.name.clone())
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .grow(1.0)
                                .shrink()
                                .truncate(),
                        )
                        .children((!meta.is_empty()).then(|| faint_meta(meta, k))),
                );
            if let Some(md) = item.markdown.as_deref().filter(|m| !m.trim().is_empty()) {
                row_el = row_el.child(
                    text(md.trim().to_owned())
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                );
            }
            section = section.child(row_el);
        }
        if arts.has_next_page {
            section = section.child(
                small_button(
                    "pr-artifacts-more",
                    if view.artifacts_loading {
                        "Loading more…"
                    } else {
                        "Load more artifacts"
                    },
                    ButtonVariant::Ghost,
                )
                .disabled(view.artifacts_loading)
                .on_press(AppState::load_more_active_pr_artifacts)
                .build(k),
            );
        }
    } else if view.artifacts_loading {
        section = section.child(
            row()
                .gap(6.0)
                .center_y()
                .child(loading_spinner(12.0, c.text_muted))
                .child(
                    text("Loading artifacts…")
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    }
    section
}

/// How many side chats and threads the side panel names before it counts the rest.
const LINKED_SIDE_CHATS_SHOWN: usize = 3;
const LINKED_THREADS_SHOWN: usize = 2;

/// How many lines of each file the side panel shows.
const MAX_FILE_LINES: usize = 80;

fn render_files(s: &AppState, view: &OpenPullRequestView, k: &Kit) -> El {
    let c = &k.c;
    if let Some(err) = view.diff_error.as_deref() {
        return load_error(
            "pr-files-retry",
            "Couldn’t load the changed files",
            err,
            AppState::retry_active_pr_diff,
            k,
        );
    }
    let files = view.diff_state.files();
    if files.is_empty() {
        let loading = view.diff.is_none() && s.env_is_live(view.environment_id.as_deref());
        return not_loaded(
            if view.diff.is_some() {
                "No changed files."
            } else if loading {
                "Loading changed files…"
            } else {
                "Connect to a server to see the changed files."
            },
            loading,
            k,
        );
    }

    let open_on_host = |key: String, label: String| {
        let url = view.url.clone();
        let link = text(label.clone()).key(key).font(k.ty.small);
        if url.is_empty() {
            return link.color(c.text_faint);
        }
        link.role("link")
            .label(label)
            .cursor(Cursor::Pointer)
            .on_press(move |_: &mut AppState| open_external_url(&url))
            .color(c.text_accent)
    };
    // A long file is cut off here, but not on the Pull Requests page.
    let cut_off = |idx: usize| {
        row()
            .w_full()
            .pt(4.0)
            .gap(12.0)
            .center_y()
            .flex_wrap()
            .child(
                text("Open full diff in PRs")
                    .key(format!("pr-file-open-page/{idx}"))
                    .role("button")
                    .label("Open full diff in PRs")
                    .cursor(Cursor::Pointer)
                    .tab_stop(k)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_active_pr_diff_on_page(Some(idx), tx);
                    })
                    .font(k.ty.small_medium)
                    .color(c.text_accent),
            )
            .child(open_on_host(
                format!("pr-file-rest/{idx}"),
                format!("See the full file on {} ↗", host_name(view)),
            ))
    };
    let toolbar = pr_files_toolbar(view, "pr-drawer-files-toolbar", 2.0, 0.0, None, true, k).pb(4.0);

    let mut list = col().w_full().gap(4.0).child(toolbar);
    if view.diff.as_ref().is_some_and(|d| d.truncated || d.has_more) {
        list = list.child(open_on_host(
            "pr-files-rest".to_owned(),
            format!("Too big to show in full. See the rest on {} ↗", host_name(view)),
        ));
    }
    for (idx, file) in files.iter().enumerate() {
        let collapsed = view.diff_state.collapsed(idx);
        let viewed = view.is_file_viewed(idx);
        let header = row()
            .w_full()
            .center_y()
            .fill(if collapsed { c.layer_01 } else { c.layer_02 })
            .child(pr_file_toggle_button(view, idx, collapsed, 0, 10.0, false, k))
            .child(pr_file_viewed_button(idx, viewed, 8.0, false, k));

        let mut card = col()
            .key(format!("pr-file/{idx}"))
            .w_full()
            .radius(8.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .clip_rounded(8.0)
            .child(header);

        if !collapsed {
            let mut patch_col = col().w_full().px(10.0).py(6.0).gap(1.0);
            let mut shown = 0usize;
            'hunks: for hunk in &file.hunks {
                if shown >= MAX_FILE_LINES {
                    patch_col = patch_col.child(cut_off(idx));
                    break;
                }
                patch_col = patch_col.child(
                    text(hunk.header().to_owned())
                        .font(k.ty.small.mono())
                        .color(c.info.fg)
                        .truncate(),
                );
                for line in &hunk.lines {
                    if shown >= MAX_FILE_LINES {
                        patch_col = patch_col.child(cut_off(idx));
                        break 'hunks;
                    }
                    let (prefix, fg, bg) = match line.kind {
                        rune_kit::diff::LineKind::Added => {
                            ("+", c.success.fg, c.success.bg.alpha(0.35))
                        }
                        rune_kit::diff::LineKind::Removed => {
                            ("-", c.danger.fg, c.danger.bg.alpha(0.35))
                        }
                        rune_kit::diff::LineKind::Context => (" ", c.text_muted, Color::TRANSPARENT),
                    };
                    patch_col = patch_col.child(
                        row()
                            .w_full()
                            .px(4.0)
                            .fill(bg)
                            .child(
                                text(format!("{prefix}{}", line.text))
                                    .font(k.ty.small.mono())
                                    .color(fg)
                                    .truncate(),
                            ),
                    );
                    shown += 1;
                }
            }
            card = card.child(patch_col);
        }

        list = list.child(card);
    }
    list
}

pub(crate) fn render_commits(s: &AppState, view: &OpenPullRequestView, k: &Kit) -> El {
    let c = &k.c;
    let Some(act) = view.activity.as_ref() else {
        if let Some(err) = view.activity_error.as_deref().or(view.error.as_deref()) {
            return load_error(
                "pr-commits-retry",
                "Couldn’t load the commits",
                err,
                AppState::refresh_active_pr,
                k,
            );
        }
        let loading = s.env_is_live(view.environment_id.as_deref());
        return not_loaded(
            if loading {
                "Loading commits…"
            } else {
                "Connect to a server to see the commits."
            },
            loading,
            k,
        );
    };
    if act.commits.is_empty() {
        return centered_status(None, "No commits listed.", None, None, k).py(36.0);
    }
    let mut list = col().w_full().gap(6.0);
    for (idx, cm) in act.commits.iter().enumerate() {
        let short_sha: String = cm.sha.chars().take(7).collect();
        let meta = match (cm.author_name.as_deref(), cm.committed_at.as_deref()) {
            (Some(a), Some(ts)) => format!("{a} · {}", format_relative_time(ts)),
            (Some(a), None) => a.to_owned(),
            (None, Some(ts)) => format_relative_time(ts),
            (None, None) => String::new(),
        };
        list = list.child(
            row()
                .key(format!("pr-commit/{idx}"))
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .radius(8.0)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .center_y()
                .child(
                    text(short_sha)
                        .font(k.ty.small_medium.mono())
                        .color(c.text_muted),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .gap(1.0)
                        .child(
                            text(cm.message_headline.clone())
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .truncate(),
                        )
                        .children((!meta.is_empty()).then(|| {
                            text(meta).font(k.ty.small).color(c.text_faint).truncate()
                        })),
                ),
        );
    }
    list
}

/// How many entries a tab has, once that's known: nothing loaded isn't the same as none.
pub(crate) fn tab_count(view: &OpenPullRequestView, tab: PrViewTab) -> Option<usize> {
    let (detail, activity) = (view.detail.as_ref(), view.activity.as_ref());
    match tab {
        PrViewTab::Conversation => {
            activity.map(|a| conversation_count(view) + a.review_threads.len())
        }
        PrViewTab::Files => detail
            .map(|d| d.changed_files)
            .filter(|n| *n > 0)
            .or_else(|| view.diff.is_some().then(|| view.diff_state.files().len())),
        PrViewTab::Checks => detail.map(|d| d.checks.len()),
        PrViewTab::Commits => activity.map(|a| a.commits.len()),
    }
}

/// Where the drawer's title, chips, tabs and content start.
const DRAWER_INSET: f32 = 14.0;

/// Side-by-side GitHub Pull Request detail pane opened when clicking any PR badge in the sidebar,
/// Thread Workspace Card, or Pull Requests tab.
pub fn pr_detail_drawer(s: &AppState, k: &Kit) -> Option<El> {
    let view = s.active_pr_view.as_ref()?;
    let c = &k.c;

    let title = view_title(view);
    let state = view_state(view);
    let is_draft = view.detail.as_ref().is_some_and(|d| d.is_draft);
    let look = pr_look(Some(state), is_draft, k);

    let host = host_name(view);
    let url_for_browser = view.url.clone();
    let header_pr = ResolvedThreadPr {
        project_id: view.project_id.clone(),
        host: view.host.clone(),
        repository: view.repository.clone(),
        number: view.number,
        url: view.url.clone(),
        state: Some(state.to_owned()),
        is_draft,
        title: Some(title.to_owned()),
        head_branch: view.detail.as_ref().map(|d| d.head_branch.clone()),
        base_branch: view.detail.as_ref().map(|d| d.base_branch.clone()),
        checks_state: None,
        review_decision: view.detail.as_ref().and_then(|d| d.review_decision.clone()),
        mergeability: view
            .detail
            .as_ref()
            .map(|d| d.mergeability.clone())
            .filter(|m| !m.is_empty()),
        rebase_required: view.detail.as_ref().and_then(|d| d.rebase_required),
        additions: view.detail.as_ref().map(|d| d.additions),
        deletions: view.detail.as_ref().map(|d| d.deletions),
    };

    let owner_thread = view
        .thread_id
        .as_deref()
        .and_then(|tid| s.thread_by_id(tid));

    // A thread with several distinct PRs renders a dedicated full-width PR switcher strip below
    // the top bar; deduplicate first so a single PR never gets a redundant switcher.
    let switch_prs: Vec<ResolvedThreadPr> = owner_thread
        .map(|thr| {
            let mut seen = std::collections::HashSet::new();
            thr.active_pull_requests()
                .into_iter()
                .filter(|pr| seen.insert(pr.key().to_ascii_lowercase()))
                .map(|pr| s.resolved_live_thread_pr(Some(thr), &pr))
                .collect::<Vec<_>>()
        })
        .filter(|prs| prs.len() > 1)
        .unwrap_or_default();

    let (header_pr_icon, header_pr_color, _) =
        crate::ui::timeline::pr_health_visual(s, owner_thread, &header_pr, k);

    let pr_link_label = if view.repository.is_empty() {
        format!("#{}", view.number)
    } else {
        format!("{} #{}", view.repository, view.number)
    };
    // A long repository name gives way before the number does.
    let pr_name = |color: Color| {
        let font = k.ty.small_medium.mono();
        let repository = (!view.repository.is_empty()).then(|| {
            text(view.repository.clone()).font(font).color(color).truncate().min_w(0.0).shrink()
        });
        let number = text(format!("#{}", view.number)).font(font).color(color).shrink_by(0.0);
        [repository, Some(number)].into_iter().flatten()
    };
    let pr_header_link = if !url_for_browser.is_empty() {
        row()
            .key("pr-view-open-github")
            .role("button")
            .tab_stop(k)
            .label(format!("Open {pr_link_label} on {host}"))
            .px(4.0)
            .py(3.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(move |_s: &mut AppState| open_external_url(&url_for_browser))
            .child(icon(header_pr_icon, 14.0).color(header_pr_color).shrink_by(0.0))
            .children(pr_name(c.text_base))
            .child(
                text("↗")
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .shrink_by(0.0),
            )
    } else {
        row()
            .px(4.0)
            .py(3.0)
            .gap(6.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .child(icon(header_pr_icon, 14.0).color(header_pr_color).shrink_by(0.0))
            .children(pr_name(c.text_muted))
    };

    let refresh_btn = refresh_icon_button(
        "pr-view-refresh",
        "Refresh pull request",
        "Refreshing pull request…",
        s.is_pr_detail_refreshing(),
        |s: &mut AppState| s.refresh_active_pr_detail(),
        k,
    );

    let is_open = state.eq_ignore_ascii_case("open");
    let shows_actions = is_open && (view.detail.is_some() || !view.loading);
    let gate = PrGate::of(s, view);
    let mut header_meta = row().w_full().gap(6.0).center_y().flex_wrap();
    header_meta = header_meta.child(status_label(look.label, look.color, k));
    if is_open && gate.conflicting {
        header_meta = header_meta.child(
            Badge::new("Conflicts")
                .tinted(BadgeVariant::Danger, k)
                .mono()
                .build(k),
        );
    }
    if is_open
        && !gate.is_auto_merge_armed()
        && let Some(rem) = view
            .detail
            .as_ref()
            .and_then(|d| d.non_merged_queue_removal())
    {
        let tip = rem
            .reason
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .map_or_else(
                || "Removed from the merge queue without merging".to_owned(),
                |r| format!("Removed from merge queue: {r}"),
            );
        header_meta = header_meta.child(icon_tooltip(
            Badge::new("Removed from queue")
                .tinted(BadgeVariant::Warning, k)
                .build(k),
            "pr-view-queue-removed",
            tip,
            None,
            Placement::Bottom,
        ));
    }
    if let Some((pos, total)) = gate.stack_position {
        header_meta = header_meta.child(stack_position_badge(pos, total, k));
    }
    if let Some(detail) = view.detail.as_ref() {
        if let Some(author) = detail.author.as_ref() {
            header_meta = header_meta.child(
                text(format!("@{}", author.login))
                    .font(meta_font(k))
                    .color(c.text_muted),
            );
        }
        if !detail.head_branch.is_empty() {
            header_meta = header_meta.child(
                row()
                    .h(20.0)
                    .px(6.0)
                    .gap(4.0)
                    .radius(k.radius.xs)
                    .fill(c.layer_01)
                    .border(1.0, c.border_muted)
                    .center_y()
                    .child(icon(&ICON_BRANCH, 10.5).color(c.icon_muted))
                    .child(
                        text(format!("{} → {}", detail.head_branch, detail.base_branch))
                            .font(mono_tiny(k))
                            .color(c.text_muted)
                            .truncate(),
                    ),
            );
        }
        header_meta = header_meta.child(diff_stat(detail.additions, detail.deletions, k));
        // An open PR's Approve button already says when it's approved.
        if let Some(dec) = detail.review_decision.as_deref()
            && !(shows_actions && dec == "approved")
        {
            let variant = match dec {
                "approved" => BadgeVariant::Success,
                "changes-requested" => BadgeVariant::Danger,
                _ => BadgeVariant::Warning,
            };
            header_meta = header_meta.child(
                Badge::new(sentence_case(dec))
                    .tinted(variant, k)
                    .build(k),
            );
        }
    }

    let tab_btn = |tab: PrViewTab| {
        let key = match tab {
            PrViewTab::Conversation => "pr-tab-overview",
            PrViewTab::Files => "pr-tab-files",
            PrViewTab::Checks => "pr-tab-checks",
            PrViewTab::Commits => "pr-tab-commits",
        };
        pr_tab_button(key, tab.label(), tab_count(view, tab), view.tab == tab, true, k)
            .on_hover_change(move |s: &mut AppState, over, _| {
                if over && tab == PrViewTab::Files {
                    s.ensure_active_pr_diff_loaded();
                } else if over && tab == PrViewTab::Commits {
                    s.ensure_active_pr_activity_loaded();
                }
            })
            .on_press(move |s: &mut AppState| s.set_pr_view_tab(tab))
    };

    let tabs_row = row()
        .w_full()
        .px(DRAWER_INSET)
        .pt(2.0)
        .pb(0.0)
        .gap(4.0)
        .center_y()
        .role("tablist")
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(SCROLL_FADE)
        .children(PrViewTab::ALL.map(tab_btn));

    let drawer_panel_w = s.right_panel_w.get();
    let drawer_md_w = ((if drawer_panel_w > 0.0 {
        drawer_panel_w
    } else {
        s.inspector.width()
    }) - 2.0 * DRAWER_INSET
        - 24.0)
        .max(200.0)
        .floor();
    let content = match view.tab {
        PrViewTab::Conversation => render_overview(s, view, drawer_md_w, k),
        PrViewTab::Checks => render_checks(s, view, k),
        PrViewTab::Files => render_files(s, view, k),
        PrViewTab::Commits => render_commits(s, view, k),
    };

    let mut drawer = col()
        .key("pr-detail-drawer")
        .w_full()
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .fill(c.bg_deep);


    // Linked Threads & Side Chats + Quick-Suggest into Side Chat right on the PR detail header.
    let env_id = view.environment_id.as_deref();
    let synthetic_pr = view_entry(s, view);

    let mut linked_threads: Vec<&ThreadShell> = s.threads_linked_to_pr_in_env(env_id, &synthetic_pr);
    if let Some(tid) = view.thread_id.as_deref()
        && !linked_threads.iter().any(|t| t.id == tid)
        && let Some(thr) = s.thread_by_id(tid)
        && !thr.is_side_chat()
    {
        linked_threads.insert(0, thr);
    }
    let linked_side_chats: Vec<&ThreadShell> = if s.is_focused_env(env_id) {
        s.side_chats_linked_to_pr(&synthetic_pr, &linked_threads)
    } else {
        Vec::new()
    };
    let authored_by_other = s.is_pr_authored_by_other_user_in_env(
        env_id.unwrap_or(s.environment.environment_id.as_str()),
        &synthetic_pr,
    );
    let pr_action_thr = s.pr_action_thread_for_pr_in_env(env_id, &synthetic_pr).or_else(|| {
        view.thread_id
            .as_deref()
            .and_then(|tid| s.thread_by_id(tid))
            .filter(|t| {
                t.deleted_at.is_none()
                    && !t.is_archived()
                    && !t.is_side_chat()
                    && AppState::is_pr_action_title(&t.title, &synthetic_pr)
            })
    });
    let existing_pr_action_tid = pr_action_thr.map(|t| t.id.clone());
    let fork_parent_tid: Option<String> = linked_threads
        .iter()
        .find(|t| existing_pr_action_tid.as_deref() != Some(t.id.as_str()))
        .map(|t| t.id.clone());
    let smart_action = resolve_pr_smart_action(
        &synthetic_pr,
        existing_pr_action_tid.is_some(),
        authored_by_other,
    );
    let can_operate_links = s.env_can(env_id, "orchestration:operate");

    let lane = crate::ui::prs_issues_view::classify_pr_lane_in_env(
        s,
        env_id.unwrap_or(s.environment.environment_id.as_str()),
        &synthetic_pr,
    );
    let active_pr_action_thr =
        pr_action_thr.filter(|t| t.is_working_or_waiting() || t.needs_attention());
    let top_bar_owns_smart_action = is_open
        && can_operate_links
        && (lane == PrLane::FixAndShip || (authored_by_other && smart_action.is_some()));

    let action_bar: Option<El> = if shows_actions || gate.can_reopen || pr_action_thr.is_some() {
        let busy = view.action_busy.is_some();
        let (is_draft, conflicting) = (gate.is_draft, gate.conflicting);
        let can_merge_now = gate.merge_ready()
            && !busy
            && gate.stack_merge_blocked.is_none();

        let mut bar = row().key("pr-view-actions-bar").gap(6.0).center_y().shrink_by(0.0);
        let mut has_actions = false;

        // Only offer Approve when the viewer actually has permission to approve (never show a
        // confusing Approve/Approved button on your own PR where GitHub forbids self-approval).
        if shows_actions && gate.can_approve {
            has_actions = true;
            let approve_primary = lane == PrLane::ReviewQueue && !gate.approved;
            bar = bar.child(icon_tooltip(
                pr_approve_button(
                    view,
                    &gate,
                    if gate.approved {
                        ButtonVariant::Ghost
                    } else if approve_primary {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    },
                    busy || gate.approved,
                    true,
                    "",
                    k,
                ),
                "pr-view-approve",
                if gate.approved {
                    "This pull request is approved".to_owned()
                } else {
                    format!("Approve this pull request on {}", host_name(view))
                },
                None,
                Placement::Bottom,
            ));
        }

        if shows_actions && is_draft && gate.can_mark_ready {
            has_actions = true;
            bar = bar.child(icon_tooltip(
                pr_ready_button(
                    view,
                    if lane == PrLane::Draft {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    },
                    busy,
                    true,
                    "",
                    k,
                ),
                "pr-view-ready",
                "Mark draft pull request ready for review",
                None,
                Placement::Bottom,
            ));
        }

        // Status-driven PR magic action button (3-rule contract):
        // 1. No dedicated PR thread yet + action needed -> fork a new dedicated PR thread.
        // 2. Dedicated PR thread exists + action needed -> reuse it (or open if working).
        // 3. Nothing needs to be acted on -> link via `PR thread` if a dedicated thread exists,
        //    otherwise stay hidden.
        if shows_actions && conflicting {
            if can_operate_links {
                if let Some(fix_thr) = active_pr_action_thr {
                    has_actions = true;
                    bar = bar.child(pr_thread_button(
                        fix_thr,
                        "pr-view-resolve-conflicts",
                        true,
                        true,
                        None,
                        k,
                    ));
                } else {
                    has_actions = true;
                    let pr_for_resolve = synthetic_pr.clone();
                    let env_for_resolve = view.environment_id.clone();
                    let existing_for_resolve = existing_pr_action_tid.clone();
                    let parent_for_resolve = fork_parent_tid.clone();
                    let base_ref = if pr_for_resolve.base_branch.trim().is_empty() {
                        "its base branch".to_owned()
                    } else {
                        format!("`{}`", pr_for_resolve.base_branch)
                    };
                    let resolve_prompt = smart_action
                        .as_ref()
                        .map(|a| a.prompt.clone())
                        .unwrap_or_else(|| {
                            format!(
                                "Resolve the merge conflicts on PR #{} ({}) by rebasing `{}` onto {}, verifying tests/checks pass, and pushing the updated branch.",
                                pr_for_resolve.number,
                                pr_for_resolve.repository,
                                pr_for_resolve.head_branch,
                                base_ref,
                            )
                        });
                    let resolve_label = smart_action
                        .as_ref()
                        .map_or("Resolve conflicts", |a| a.label);
                    let resolve_action = PrSmartAction {
                        label: resolve_label,
                        hint: "Rebase and resolve conflicts",
                        prompt: resolve_prompt.clone(),
                    };
                    let resolve_tip = if existing_for_resolve.is_some() {
                        "Continue in this PR's thread to resolve conflicts · ⌘-click to run in background"
                    } else {
                        "Fork a new thread to resolve merge conflicts · ⌘-click to run in background"
                    };
                    bar = bar.child(icon_tooltip(
                        row()
                            .role("button")
                            .tab_stop(k)
                            .label(resolve_label)
                            .h(26.0)
                            .px(9.0)
                            .gap(5.5)
                            .radius(6.0)
                            .center_y()
                            .cursor(Cursor::Pointer)
                            .fill(c.danger.bg.alpha(0.18))
                            .border(1.0, c.danger.fg.alpha(0.55))
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                let mods = tx.mods();
                                let background = mods.cmd || mods.ctrl;
                                if !s.ensure_pr_env_focused_for_thread_action(
                                    env_for_resolve.as_deref(),
                                    None,
                                    background,
                                ) {
                                    return;
                                }
                                launch_pr_agent(
                                    s,
                                    tx,
                                    &pr_for_resolve,
                                    existing_for_resolve.clone(),
                                    parent_for_resolve.clone(),
                                    Some(&resolve_action),
                                    &resolve_prompt,
                                    background,
                                );
                            })
                            .child(icon(&ICON_ALERT_TRIANGLE, 13.0).color(c.danger.fg))
                            .child(
                                text(resolve_label)
                                    .font(k.ty.small_medium)
                                    .color(c.danger.fg),
                            ),
                        "pr-view-resolve-conflicts",
                        resolve_tip,
                        None,
                        Placement::Bottom,
                    ));
                }
            }
        } else if shows_actions && top_bar_owns_smart_action {
            if let Some(fix_thr) = active_pr_action_thr {
                has_actions = true;
                bar = bar.child(pr_thread_button(
                    fix_thr,
                    "pr-detail-quick-side-chat",
                    true,
                    true,
                    None,
                    k,
                ));
            } else if let Some(act) = smart_action.as_ref() {
                has_actions = true;
                let primary_magic = lane == PrLane::FixAndShip
                    || (authored_by_other && !(gate.can_approve && !gate.approved));
                let btn_label = act.label.to_owned();
                let btn_tip = if existing_pr_action_tid.is_some() {
                    format!(
                        "Continue in PR thread ({}) · ⌘-click to send in background",
                        act.hint
                    )
                } else {
                    format!(
                        "Fork a new thread for this PR ({}) · ⌘-click to run in background",
                        act.hint
                    )
                };
                let existing_opt = existing_pr_action_tid.clone();
                let parent_opt = fork_parent_tid.clone();
                let env_for_agent = view.environment_id.clone();
                let (pr_for_agent, action_for_agent, prompt) =
                    (synthetic_pr.clone(), act.clone(), act.prompt.clone());
                bar = bar.child(icon_tooltip(
                    small_button(
                        "",
                        btn_label,
                        if primary_magic {
                            ButtonVariant::Contrast
                        } else {
                            ButtonVariant::Outline
                        },
                    )
                    .icon(&ICON_SPARK)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let mods = tx.mods();
                        let background = mods.cmd || mods.ctrl;
                        if !s.ensure_pr_env_focused_for_thread_action(
                            env_for_agent.as_deref(),
                            None,
                            background,
                        ) {
                            return;
                        }
                        launch_pr_agent(
                            s,
                            tx,
                            &pr_for_agent,
                            existing_opt.clone(),
                            parent_opt.clone(),
                            Some(&action_for_agent),
                            &prompt,
                            background,
                        );
                    })
                    .build(k),
                    "pr-detail-quick-side-chat",
                    btn_tip,
                    None,
                    Placement::Bottom,
                ));
            }
        } else if let Some(pr_thr) = pr_action_thr {
            // Rule 3: Nothing needs to be acted on -> link directly to this PR's dedicated thread.
            has_actions = true;
            bar = bar.child(pr_thread_button(
                pr_thr,
                "pr-detail-quick-side-chat",
                true,
                true,
                None,
                k,
            ));
        }

        // Show Merge / Queued controls on open PRs. When the PR is already queued in the host's
        // merge queue or has auto-merge armed, display its live queue status badge instead of a
        // Merge button (matching Electron's `PullRequestPrimaryAction`).
        if shows_actions && !is_draft && gate.is_auto_merge_armed() {
            has_actions = true;
            bar = bar.child(queued_merge_controls(
                view,
                &gate,
                true,
                "pr-view-merge-queued",
                "pr-view-cancel-auto-merge",
                k,
            ));
        } else {
            // Show Merge controls only when the PR is open & isn't blocked by conflicts or active
            // `FixAndShip` blockers (changes requested / failing CI / behind base). Highlight Merge as
            // Contrast ONLY when ReadyToMerge; keep it Outline when waiting on review/checks.
            let show_merge_controls = shows_actions && !conflicting && lane != PrLane::FixAndShip;
            if show_merge_controls {
                // What was asked for stays as it is until it's confirmed or called off.
                let confirming = view.action_busy.is_none()
                    && s.is_confirming_pr_merge(view, &gate);
                if gate.merge_methods.len() > 1
                    && (gate.can_merge || gate.prefer_auto_merge)
                    && !is_draft
                    && !confirming
                {
                    has_actions = true;
                    let method_label = gate
                        .merge_method
                        .as_deref()
                        .map_or("Merge", merge_method_short)
                        .to_owned();
                    let methods_for_cycle = gate.merge_methods.clone();
                    bar = bar.child(icon_tooltip(
                        row()
                            .role("button")
                            .tab_stop(k)
                            .label(format!("Merge method: {method_label} (click to switch)"))
                            .h(26.0)
                            .px(8.0)
                            .radius(6.0)
                            .center_y()
                            .cursor(Cursor::Pointer)
                            .fill(c.layer_02)
                            .hover_fill(c.layer_03)
                            .border(1.0, c.border_weak)
                            .on_press(move |s: &mut AppState| {
                                s.cycle_active_pr_merge_method(&methods_for_cycle);
                            })
                            .child(
                                text(method_label)
                                    .font(k.ty.small_medium)
                                    .color(c.text_muted),
                            ),
                        "pr-view-merge-method",
                        "Click to cycle merge method (Squash / Merge / Rebase)",
                        None,
                        Placement::Bottom,
                    ));
                }

                if gate.prefer_auto_merge {
                    has_actions = true;
                    let (auto_label, auto_tip) =
                        merge_action_copy(view, &gate, confirming, true, false);
                    bar = bar.child(icon_tooltip(
                        small_button(
                            "",
                            auto_label,
                            if confirming {
                                ButtonVariant::Contrast
                            } else {
                                ButtonVariant::Outline
                            },
                        )
                        .icon(&ICON_PR_MERGED)
                        .disabled(busy || gate.stack_merge_blocked.is_some())
                        .on_press(|s: &mut AppState| s.confirm_or_enable_auto_merge_active_pr())
                        .build(k),
                        "pr-view-merge",
                        auto_tip,
                        None,
                        Placement::Bottom,
                    ));
                } else if gate.can_merge {
                    has_actions = true;
                    let merge_primary =
                        confirming || (lane == PrLane::ReadyToMerge && !is_draft);
                    let (display_label, merge_tip) = merge_action_copy(
                        view,
                        &gate,
                        confirming && !busy,
                        true,
                        merge_primary,
                    );
                    bar = bar.child(icon_tooltip(
                        small_button(
                            "",
                            display_label,
                            if merge_primary {
                                ButtonVariant::Contrast
                            } else {
                                ButtonVariant::Outline
                            },
                        )
                        .icon(&ICON_PR_MERGED)
                        .disabled(!can_merge_now)
                        .on_press(|s: &mut AppState| s.confirm_or_merge_active_pr())
                        .build(k),
                        "pr-view-merge",
                        merge_tip,
                        None,
                        Placement::Bottom,
                    ));
                }
                if confirming && !busy && (gate.prefer_auto_merge || gate.can_merge) {
                    bar = bar.child(merge_cancel_button(
                        "pr-view-merge-cancel",
                        true,
                        busy,
                        k,
                    ));
                }
            }
        }
        for button in [reopen_button(view, &gate, true, k), more_button(&gate, true, k)] {
            has_actions |= button.is_some();
            bar = bar.children(button);
        }

        has_actions.then_some(bar)
    } else {
        None
    };

    let show_linked_start_pill = is_open
        && can_operate_links
        && !top_bar_owns_smart_action
        && pr_action_thr.is_none()
        && linked_threads.is_empty()
        && linked_side_chats.is_empty();
    let linked_bar: Option<El> = if !linked_threads.is_empty()
        || !linked_side_chats.is_empty()
        || show_linked_start_pill
    {
        // Says how many are left out, and which when it's pointed at.
        let more = |key: &'static str, rest: &[&ThreadShell], what: &str| {
            let titles = rest
                .iter()
                .map(|t| if t.title.trim().is_empty() { what } else { t.title.as_str() })
                .collect::<Vec<_>>()
                .join(", ");
            icon_tooltip(
                row()
                    .label(format!("{} more: {titles}", rest.len()))
                    .h(22.0)
                    .px(6.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(
                        text(format!("+{} more", rest.len()))
                            .font(k.ty.small)
                            .color(c.text_muted),
                    ),
                key,
                titles,
                None,
                Placement::Bottom,
            )
        };
        let mut strip = row()
            .key("pr-view-linked-bar")
            .w_full()
            .gap(6.0)
            .center_y()
            .flex_wrap();

        // Linked Side Chats first (direct back-link into Side Chat!).
        for sc in linked_side_chats.iter().take(LINKED_SIDE_CHATS_SHOWN) {
            let sc_id = sc.id.clone();
            let sc_title = if sc.title.trim().is_empty() {
                "Side chat".to_owned()
            } else {
                sc.title.clone()
            };
            let sc_dot = if sc.is_busy() {
                c.text_accent
            } else if s.is_side_chat_done_unseen(sc) {
                c.success.fg
            } else {
                c.icon_muted
            };
            strip = strip.child(
                row()
                    .key(format!("pr-detail-side-chat/{sc_id}"))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Open side chat: {sc_title}"))
                    .h(22.0)
                    .px(7.0)
                    .gap(5.0)
                    .radius(999.0)
                    .center_y()
                    .fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .hover_fill(c.layer_03)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_side_chat_from_sidebar(&sc_id);
                        s.apply_pending_layout_effects(tx);
                    })
                    .child(icon(&ICON_COMPOSE, 10.5).color(sc_dot))
                    .child(
                        text(sc_title)
                            .max_w(190.0)
                            .font(k.ty.small_medium)
                            .color(c.text_base)
                            .truncate(),
                    ),
            );
        }

        // Linked Main Threads (direct jump back to parent thread!).
        if let Some(rest) = linked_side_chats.get(LINKED_SIDE_CHATS_SHOWN..).filter(|r| !r.is_empty()) {
            strip = strip.child(more("pr-view-more-side-chats", rest, "Side chat"));
        }
        for thr in linked_threads.iter().take(LINKED_THREADS_SHOWN) {
            let tid = thr.id.clone();
            let thr_title = if thr.title.trim().is_empty() {
                "Linked thread".to_owned()
            } else {
                thr.title.clone()
            };
            let dot_col = if thr.is_working_or_waiting() {
                c.info.fg
            } else if thr.needs_attention() {
                c.warning.fg
            } else {
                c.success.fg
            };
            strip = strip.child(
                row()
                    .key(format!("pr-detail-thread/{tid}"))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Jump to thread: {thr_title}"))
                    .h(22.0)
                    .px(7.0)
                    .gap(5.0)
                    .radius(999.0)
                    .center_y()
                    .fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .hover_fill(c.layer_03)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.is_master_page_active() {
                            let env = crate::app::master_feed::norm_env_id(
                                &s.environment.environment_id,
                            );
                            s.push_master_sheet_thread(env, tid.clone());
                            s.focus_active_master_composer_in_window(tx);
                        } else {
                            s.open_thread_with_prefill(tid.clone(), None, tx);
                        }
                    })
                    .child(status_dot(dot_col))
                    .child(
                        text(thr_title)
                            .max_w(190.0)
                            .font(k.ty.small)
                            .color(c.text_base)
                            .truncate(),
                    ),
            );
        }

        if let Some(rest) = linked_threads.get(LINKED_THREADS_SHOWN..).filter(|r| !r.is_empty()) {
            strip = strip.child(more("pr-view-more-threads", rest, "Linked thread"));
        }

        // Only show a compact `Start thread` pill here when there are no linked threads yet and
        // the top bar isn't already showing a concrete smart action (`Address feedback`, `Fix CI`,
        // `Resolve conflicts`, `Review PR`, etc.). When linked threads exist, clicking them is pure
        // navigation (no redundant dangling `Continue thread` button).
        if show_linked_start_pill {
            let default_prompt = format!(
                "Review PR #{} ({}): {}",
                synthetic_pr.number, synthetic_pr.repository, synthetic_pr.title
            );
            let pr_for_agent = synthetic_pr.clone();
            let env_for_agent = view.environment_id.clone();
            strip = strip.child(icon_tooltip(
                row()
                    .role("button")
                    .tab_stop(k)
                    .label("Start thread")
                    .h(22.0)
                    .px(8.0)
                    .gap(5.0)
                    .radius(999.0)
                    .center_y()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_02)
                    .border(1.0, c.border_base)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let mods = tx.mods();
                        let background = mods.cmd || mods.ctrl;
                        if !s.ensure_pr_env_focused_for_thread_action(
                            env_for_agent.as_deref(),
                            None,
                            background,
                        ) {
                            return;
                        }
                        launch_pr_agent(
                            s,
                            tx,
                            &pr_for_agent,
                            None,
                            None,
                            None,
                            &default_prompt,
                            background,
                        );
                    })
                    .child(icon(&ICON_SPARK, 11.0).color(c.icon_muted))
                    .child(
                        text("Start thread")
                            .font(k.ty.small_medium)
                            .color(c.text_base),
                    ),
                "pr-detail-quick-side-chat",
                "Start a new worktree thread linked to this pull request · ⌘-click to run in background",
                None,
                Placement::Bottom,
            ));
        }

        Some(strip)
    } else {
        None
    };

    let top_bar = row()
        .w_full()
        .pl(10.0)
        .pr(10.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .child(pr_header_link)
        .child(el().grow(1.0))
        .children(action_bar)
        .child(refresh_btn);

    let switcher_bar = view
        .thread_id
        .as_deref()
        .filter(|_| !switch_prs.is_empty())
        .map(|tid| render_thread_pr_switcher(s, owner_thread, tid, &view.key, &switch_prs, k));

    drawer = drawer
        .child(top_bar)
        .children(switcher_bar)
        .child(
            col()
                .w_full()
                .px(DRAWER_INSET)
                .pb(10.0)
                .gap(7.0)
                .child(
                    text(title.to_owned())
                        .font(k.ty.body_medium)
                        .color(c.text_strong)
                        .wrap(),
                )
                .child(header_meta)
                .children(linked_bar),
        );

    drawer = drawer
        .child(h_hairline(k))
        .child(tabs_row)
        .child(h_hairline(k))
        .child(
            col()
                .key("pr-detail-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(DRAWER_INSET)
                .py(12.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content),
        );

    Some(drawer)
}

#[cfg(test)]
mod tests {
    use super::lowercase_first;

    #[test]
    fn confirm_merge_preserves_pr_acronym_casing() {
        assert_eq!(format!("Confirm {}", lowercase_first("Merge PR")), "Confirm merge PR");
        assert_eq!(
            format!("Confirm {}", lowercase_first("Auto-merge stack (2)")),
            "Confirm auto-merge stack (2)"
        );
        assert_eq!(
            format!("Confirm {}", lowercase_first("Squash and merge")),
            "Confirm squash and merge"
        );
        assert_eq!(
            format!("Confirm {}", lowercase_first("Fast-forward")),
            "Confirm fast-forward"
        );
    }
}

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::rc::Rc;

use rune::{Color, Cursor, El, FileDialogOptions, Key, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::diff::{DiffView, FileStatus, FoldRow};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
    Markdown, Placement, Popover, TextArea,
};

use crate::app::{
    ActiveModal, AppState, ComposerAttachment, EnvLinkedThread, OpenPullRequestView,
    PR_COMPOSER_ATTACHMENT_TARGET, PR_COMPOSER_INPUT_KEY, PR_COMPOSER_MODEL_TARGET, PrReviews,
    PrViewTab, WorkspaceTab, open_external_url,
};
use crate::protocol::{
    ChatAttachmentSummary, CheckOutcome, PullRequestCheck, PullRequestComment, PullRequestEntry,
    PullRequestMergeQueueEntry, PullRequestReviewThread, ResolvedThreadPr, ReviewVerdict,
    ThreadShell, auto_merge_badge_label, format_relative_time, parse_iso8601_utc_ms,
};
use crate::ui::comment_box::CommentBox;
use crate::ui::composer::{
    ICON_TOOL, PLAN_ROOM, ROUND_ACTION, Rim, RoundAction, drop_hint, flush_textarea_kit,
    model_button, model_button_room_for_target, plan_button, pr_composer_model_picker_popover,
    render_attachment_chip, round_action_icon_btn, typing_card,
};
use crate::ui::pr_review::{line_comment_card, more_button, reopen_button, review_button};
use crate::ui::prs_issues_view::{
    PrFacts, PrLane, classify_pr_lane_in_env, folded, make_resolved_pr_link,
};
use crate::ui::sidebar::format_elapsed_since;
use crate::ui::theme::{
    AccentBadge as _, Button, ICON_ALERT_TRIANGLE, ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN,
    ICON_CHEVRON_RIGHT, ICON_CIRCLE_DOT_DASHED, ICON_CLOCK_HISTORY, ICON_CLOSE, ICON_COMPOSE,
    ICON_COPY, ICON_FILE, ICON_MIC, ICON_PAPERCLIP, ICON_PLUS, ICON_PR_MERGED, ICON_SEND,
    ICON_STOP, SCROLL_FADE, TabStop as _, centered_status, check_box, count_label, diff_kit,
    diff_stat, faint_meta, group_digits, group_label, h_hairline, h_rule, icon_tooltip, is_dark,
    loading_spinner, meta_font, meta_medium_font, mono_tiny, num, pr_look, pressable,
    provider_badge_mark, refresh_icon_button, sentence_case, small_button, status_dot,
    status_label, voice_listening_pill,
};

/// Below this width a pull request's action buttons stack under its title and use compact sizing.
const STACKED_HEADER_W: f32 = 680.0;

/// Lines the text of a comment up with the code it's about, past the diff's line numbers.
const COMMENT_INDENT: f32 = 85.0;

/// Where the unified pull request detail view is mounted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrDetailHost {
    /// Dedicated Pull Requests workspace page (beside the PR queue, or full-width when narrow).
    Page,
    /// Thread right-panel tab beside a conversation.
    RightPanel,
    /// Hub slide-over PR sheet.
    Sheet,
}

fn render_thread_pr_switcher(
    s: &AppState,
    thread: Option<&ThreadShell>,
    thread_id: &str,
    active_key: &str,
    prs: &[ResolvedThreadPr],
    pad_x: f32,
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
        .px(pad_x)
        .pb(4.0)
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
    // Fresh detail takes precedence over the list, including resolved conflicts.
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
    pub merge_blocker: Option<&'static str>,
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
        let entry = view_entry(s, view);
        let facts = PrFacts::of(&entry);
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
        let is_draft = entry.is_draft;
        let conflicting = facts.conflicting;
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
        let merge_blocker = if conflicting {
            Some("Merge opens when conflicts are resolved")
        } else if facts.checks_failing {
            Some("Merge opens when checks pass")
        } else if facts.changes_requested {
            Some("Merge opens when requested changes are approved")
        } else if facts.behind {
            Some("Merge opens when the branch is up to date")
        } else if unresolved_threads_block_merge {
            Some("Resolve all threads before merging")
        } else if facts.checks_pending {
            Some("Merge opens when checks pass")
        } else if facts.review_required {
            Some("Merge opens once approved")
        } else if facts.blocked {
            Some("Branch rules are blocking this merge")
        } else if live && detail.is_none() {
            Some("Merge requires pull request details")
        } else if merge_method.is_none() {
            Some("No merge method is available for this repository")
        } else if !may("merge") {
            Some("You don’t have permission to merge this pull request")
        } else {
            None
        };
        let prefer_auto_merge = auto_merge_enabled == Some(false)
            && merge_queue.is_none()
            && facts.checks_pending
            && can_enable_auto_merge
            && !is_draft
            && !conflicting
            && !facts.changes_requested
            && !facts.behind;
        Self {
            can_approve,
            verdicts,
            can_comment_lines,
            range_comments: !live || review.is_some_and(|r| r.range_comment == Some(true)),
            can_close: is_open && may_change("close"),
            can_reopen: state.eq_ignore_ascii_case("closed") && may_change("reopen"),
            can_mark_ready: may("ready"),
            can_merge: may("merge") && merge_method.is_some(),
            merge_blocker,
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

    /// Host permissions used by merge commands, including confirmed panel actions.
    pub fn merge_ready(&self) -> bool {
        self.can_merge
            && !self.is_draft
            && !self.conflicting
            && !self.unresolved_threads_block_merge
            && self.merge_pending.is_none()
    }

    /// The native controls also wait on checks and reviews, even if the host allows an override.
    pub fn merge_button_enabled(&self) -> bool {
        self.stack_merge_blocked.is_none()
            && (self.prefer_auto_merge || (self.merge_ready() && self.merge_blocker.is_none()))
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

/// Derives `(button_label, tooltip)` for the merge / auto-merge button.
pub(crate) fn merge_action_copy(
    view: &OpenPullRequestView,
    gate: &PrGate,
    confirming: bool,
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
    } else if confirming {
        full_method.to_owned()
    } else {
        "Merge".to_owned()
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
    } else if let Some(reason) = gate.merge_blocker {
        reason.to_owned()
    } else if let Some(count) = gate.stack_merge_count {
        let base = gate.stack_base.as_deref().unwrap_or("base");
        format!(
            "Merge stack through #{} ({}) into {base} ({})",
            view.number,
            count_label(count, "PR", "PRs"),
            full_method.to_lowercase()
        )
    } else {
        format!("{full_method} on {}", host_name(view))
    };

    (label, tooltip)
}

/// Keep the reason visible even when a disabled button cannot receive pointer events.
pub(crate) fn merge_explanation(gate: &PrGate, open: bool, k: &Kit) -> Option<El> {
    if !open || gate.is_draft || gate.is_auto_merge_armed() || gate.merge_button_enabled() {
        return None;
    }
    let reason = gate.stack_merge_blocked.as_deref().or(gate.merge_blocker)?;
    Some(
        text(reason.to_owned())
            .key("pr-merge-reason")
            .font(k.ty.small)
            .color(k.c.text_muted)
            .wrap(),
    )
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
        "Mark ready"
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
fn pr_files_toolbar(view: &OpenPullRequestView, pad_x: f32, k: &Kit) -> El {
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
    row()
        .key("pr-files-toolbar")
        .w_full()
        .px(pad_x)
        .py(8.0)
        .gap(10.0)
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
        )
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

pub(crate) fn render_overview(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    w: f32,
    text_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut body = col()
        .w_full()
        .gap(14.0)
        .children(status_card(s, view, pr, w, k));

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
                CommentBox {
                    key: "pr-comment-box",
                    input_key: "pr-comment-input",
                    send_key: "pr-comment-send",
                    edit: &s.pr_comment,
                    edit_of: |s| &mut s.pr_comment,
                    send: AppState::send_pr_comment,
                    is_sending: sending,
                    is_busy: busy,
                }
                .view(
                    col()
                        .w_full()
                        .px(12.0)
                        .py(12.0)
                        .gap(8.0)
                        .radius(solid_k.radius.md)
                        .fill(sc.layer_01)
                        .border(1.0, sc.border_weak),
                    &solid_k,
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
                .child(icon(&ICON_FILE, 12.5).color(c.icon_accent).shrink_by(0.0))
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

/// How many side chats and threads the status card lists before it counts the rest.
const LINKED_SIDE_CHATS_SHOWN: usize = 3;
const LINKED_THREADS_SHOWN: usize = 3;

pub(crate) fn needs_the_user(t: &ThreadShell) -> bool {
    t.pending_runtime_request.is_some() || t.waits_on_user_action()
}

pub(crate) fn agent_state(t: &ThreadShell, now: i64, k: &Kit) -> Option<El> {
    let c = &k.c;
    let (mark, label, color) = if needs_the_user(t) {
        (status_dot(c.warning.fg), "Needs you".to_owned(), c.warning.fg)
    } else if t.is_busy() {
        let label = format_elapsed_since(t.working_started_secs(), now)
            .map_or_else(|| "Working".to_owned(), |age| format!("Working {age}"));
        (status_dot(c.text_accent), label, c.text_accent)
    } else if t.is_waiting() {
        let label = format_elapsed_since(t.waiting_started_secs(), now)
            .map_or_else(|| "Waiting".to_owned(), |age| format!("Waiting {age}"));
        (
            icon(&ICON_CIRCLE_DOT_DASHED, 12.5).color(c.text_muted),
            label,
            c.text_muted,
        )
    } else {
        return None;
    };
    Some(
        row()
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .child(mark)
            .child(
                text(label)
                    .font(k.ty.small_medium)
                    .font_features([(*b"tnum", 1)])
                    .color(color),
            ),
    )
}

pub(crate) fn provider_mark(t: &ThreadShell, size: f32, k: &Kit) -> El {
    let id = t.model_selection.instance_id.as_deref().unwrap_or("");
    provider_badge_mark(id, size, is_dark(k), k)
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Passed,
    Queued,
    Waiting,
    Blocked,
}

/// One line of the status card: what's true of the pull request, and what to do about it.
fn fact_row(
    tone: Tone,
    title: String,
    detail: Option<El>,
    action: Option<El>,
    compact: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let (glyph, color) = match tone {
        Tone::Passed => (&ICON_CHECK, c.success.fg),
        Tone::Queued => (&ICON_PR_MERGED, c.info.fg),
        Tone::Waiting => (&ICON_CLOCK_HISTORY, c.warning.fg),
        Tone::Blocked => (&ICON_CLOSE, c.danger.fg),
    };
    let passed = tone == Tone::Passed;
    let has_detail = detail.is_some();
    let badge = row()
        .size(18.0, 18.0)
        .radius(9.0)
        .center()
        .shrink_by(0.0)
        .fill(color.alpha(0.16))
        .child(icon(glyph, 10.5).color(color));
    let mut main = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(title)
                .font(if passed { k.ty.ui } else { k.ty.ui_medium })
                .color(if passed { c.text_muted } else { c.text_strong })
                .wrap(),
        )
        .children(detail);
    if compact {
        if let Some(act) = action {
            main = main.child(row().w_full().pt(2.0).gap(4.0).center_y().flex_wrap().child(act));
        }
        return row()
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(10.0)
            .items_start()
            .child(badge)
            .child(main);
    }
    row()
        .w_full()
        .px(14.0)
        .py(if has_detail { 11.0 } else { 9.0 })
        .gap(11.0)
        .center_y()
        .child(badge)
        .child(main)
        .children(action)
}

fn row_button(
    key: &str,
    label: impl Into<String>,
    k: &Kit,
    press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    small_button(key, label, ButtonVariant::Ghost)
        .on_press(press)
        .build(k)
        .shrink_by(0.0)
}

/// Each reviewer's latest verdict, with what they wrote.
fn verdicts(view: &OpenPullRequestView) -> Vec<(String, String, String)> {
    let mut latest: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut reviews: Vec<_> = view
        .activity
        .iter()
        .flat_map(|a| &a.comments)
        .filter_map(|c| Some((c, folded(c.review_state.as_deref()), c.author.as_ref()?)))
        .filter(|(_, state, _)| {
            matches!(state.as_str(), "approved" | "changes-requested" | "dismissed")
        })
        .collect();
    reviews.sort_by(|(a, ..), (b, ..)| a.created_at.cmp(&b.created_at));
    for (comment, state, who) in reviews {
        let verdict = (who.login.clone(), state, comment.body.trim().to_owned());
        match latest.get(who.login.as_str()) {
            Some(&at) => out[at] = verdict,
            None => {
                latest.insert(who.login.as_str(), out.len());
                out.push(verdict);
            }
        }
    }
    out
}

fn names(list: &[&str]) -> String {
    match list {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [first, rest @ ..] => format!("{first} and {} others", rest.len()),
    }
}

#[derive(Clone, Copy)]
enum Blocker {
    Conflicts,
    Checks,
    ChangesRequested,
}

impl Blocker {
    fn button(self, view: &OpenPullRequestView, pr: &PullRequestEntry, k: &Kit) -> El {
        let number = pr.number;
        let (kind, instruction) = match self {
            Self::Conflicts => {
                let base = if pr.base_branch.is_empty() {
                    "the base branch"
                } else {
                    &pr.base_branch
                };
                (
                    "conflicts",
                    format!("Resolve the merge conflicts with {base} on PR #{number}."),
                )
            }
            Self::Checks => {
                let checks = view
                    .detail
                    .iter()
                    .flat_map(|d| &d.checks)
                    .filter(|check| check.outcome().needs_attention())
                    .map(|check| check.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let names = if checks.is_empty() {
                    String::new()
                } else {
                    format!(" ({checks})")
                };
                (
                    "checks",
                    format!("Investigate and fix the failing checks{names} on PR #{number}."),
                )
            }
            Self::ChangesRequested => (
                "changes-requested",
                format!("Address the changes requested by reviewers on PR #{number}."),
            ),
        };
        let key = view.key.clone();
        let env = view.environment_id.clone();
        row_button(
            &format!("pr-blocker-add/{kind}"),
            "Add to message",
            k,
            move |s, tx| {
                if !s.active_pr_view.as_ref().is_some_and(|v| {
                    v.key == key && s.same_view_env(v.environment_id.as_deref(), env.as_deref())
                }) {
                    return;
                }
                let Some(view) = s.active_pr_view.as_mut() else {
                    return;
                };
                let edit = &mut view.message_input;
                edit.anchor = edit.text.len();
                edit.focus = edit.anchor;
                let separator = if edit.text.is_empty() || edit.text.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                edit.insert(&format!("{separator}{instruction}"));
                tx.focus("pr-thread-input", false);
            },
        )
    }
}

fn status_card(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    w: f32,
    k: &Kit,
) -> Option<El> {
    let c = &k.c;
    let compact = w < 520.0;
    let env_id = view.environment_id.as_deref();
    let eid = env_id.unwrap_or(&s.environment.environment_id);
    let lane = classify_pr_lane_in_env(s, eid, pr);
    let facts = PrFacts::of(pr);
    let detail = view.detail.as_ref();
    let mut blocked: Vec<El> = Vec::new();
    let mut waiting: Vec<El> = Vec::new();
    let mut passed: Vec<String> = Vec::new();
    let see_checks = |k: &Kit| {
        row_button("pr-page-see-checks", "Show checks", k, |s, _| {
            s.set_pr_view_tab(PrViewTab::Checks)
        })
    };

    if matches!(lane, PrLane::Merged | PrLane::Closed) {
        let look = pr_look(Some(lane.key()), false, k);
        let base = if pr.base_branch.is_empty() {
            String::new()
        } else {
            format!(" into {}", pr.base_branch)
        };
        blocked.push(
            row()
                .w_full()
                .px(14.0)
                .py(9.0)
                .gap(11.0)
                .center_y()
                .child(
                    row()
                        .size(18.0, 18.0)
                        .center()
                        .child(icon(look.icon, 14.0).color(look.color)),
                )
                .child(
                    text(if lane == PrLane::Merged {
                        format!("Merged{base}")
                    } else {
                        "Closed without merging".to_owned()
                    })
                    .font(k.ty.ui)
                    .color(c.text_muted),
                ),
        );
    } else {
        // Merge queue / auto-merge status
        let gate = PrGate::of(s, view);
        let busy = view.action_busy.as_deref();
        if let Some(mq) = gate.merge_queue.as_ref() {
            let unmergeable = mq.is_unmergeable();
            let title = if mq.position > 0 {
                format!("In merge queue (#{}, {})", mq.position, mq.state_label())
            } else {
                format!("In merge queue ({})", mq.state_label())
            };
            let subtitle = if unmergeable {
                "Blocked in the merge queue — check failing queue checks or conflicts."
            } else {
                "The host will merge this automatically once queue checks pass."
            };
            let action = gate.can_disable_auto_merge.then(|| {
                row_button(
                    "pr-page-dequeue",
                    if busy == Some("disable-auto-merge") {
                        "Removing…"
                    } else {
                        "Remove from queue"
                    },
                    k,
                    |s, _| s.disable_active_pr_auto_merge(),
                )
            });
            let row_el = fact_row(
                if unmergeable { Tone::Blocked } else { Tone::Queued },
                title,
                Some(text(subtitle).font(k.ty.small).color(c.text_muted).wrap()),
                action,
                compact,
                k,
            );
            if unmergeable {
                blocked.push(row_el);
            } else {
                waiting.push(row_el);
            }
        } else if gate.auto_merge_enabled == Some(true) {
            let label = gate.queued_or_auto_merge_label();
            let action = gate.can_disable_auto_merge.then(|| {
                row_button(
                    "pr-page-disable-auto-merge",
                    if busy == Some("disable-auto-merge") {
                        "Disabling…"
                    } else {
                        "Disable auto-merge"
                    },
                    k,
                    |s, _| s.disable_active_pr_auto_merge(),
                )
            });
            waiting.push(fact_row(
                Tone::Queued,
                format!("{label} enabled"),
                Some(
                    text("The host will merge this automatically once its requirements are met.")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
                action,
                compact,
                k,
            ));
        } else if let Some(rem) = detail.and_then(|d| d.non_merged_queue_removal()) {
            let detail_text = rem
                .reason
                .as_deref()
                .filter(|r| !r.trim().is_empty())
                .map(|r| text(r.to_owned()).font(k.ty.small).color(c.text_muted).wrap());
            blocked.push(fact_row(
                Tone::Blocked,
                "Removed from merge queue".to_owned(),
                detail_text,
                None,
                compact,
                k,
            ));
        }

        // Checks
        let checks = detail.map(|d| d.checks.as_slice()).unwrap_or_default();
        let count = |outcome| checks.iter().filter(|x| x.outcome() == outcome).count();
        let failed: Vec<_> = checks.iter().filter(|x| x.outcome().needs_attention()).collect();
        let running = count(CheckOutcome::Pending);
        let succeeded = count(CheckOutcome::Passed);
        if let [first, rest @ ..] = failed.as_slice() {
            let title = match first.outcome() {
                CheckOutcome::ActionRequired if rest.is_empty() => {
                    format!("{} needs action", first.name)
                }
                CheckOutcome::Cancelled if rest.is_empty() => {
                    format!("{} was cancelled", first.name)
                }
                _ if rest.is_empty() => format!("{} failed", first.name),
                _ if failed.iter().any(|x| x.outcome() == CheckOutcome::ActionRequired) => {
                    format!("{} checks need attention", failed.len())
                }
                _ => format!("{} checks failed", failed.len()),
            };
            let what = if rest.is_empty() {
                first.description.clone().filter(|d| !d.trim().is_empty())
            } else {
                Some(failed.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", "))
            };
            let log = first.url.clone().filter(|u| rest.is_empty() && !u.is_empty());
            blocked.push(fact_row(
                Tone::Blocked,
                title,
                what.map(|d| text(d).font(k.ty.small).color(c.text_muted).truncate()),
                Some(
                    row()
                        .center_y()
                        .gap(4.0)
                        .child(match log {
                            Some(url) => row_button(
                                "pr-page-open-log",
                                "Open log ↗",
                                k,
                                move |_, _| open_external_url(&url),
                            ),
                            None => see_checks(k),
                        })
                        .child(Blocker::Checks.button(view, pr, k)),
                ),
                compact,
                k,
            ));
        } else if checks.is_empty() && facts.checks_failing {
            blocked.push(fact_row(
                Tone::Blocked,
                "Checks failed".to_owned(),
                None,
                Some(Blocker::Checks.button(view, pr, k)),
                compact,
                k,
            ));
        }
        if running > 0 {
            let mut line = format!("{} running", count_label(running, "check", "checks"));
            if succeeded > 0 {
                line.push_str(&format!(", {succeeded} passed"));
            }
            waiting.push(fact_row(
                Tone::Waiting,
                line,
                None,
                Some(see_checks(k)),
                compact,
                k,
            ));
        } else if checks.is_empty() && facts.checks_pending {
            waiting.push(fact_row(
                Tone::Waiting,
                "Checks running".to_owned(),
                None,
                None,
                compact,
                k,
            ));
        } else if succeeded > 0 {
            passed.push(match (succeeded, failed.is_empty()) {
                (1, true) => "1 check passed".to_owned(),
                (n, true) => format!("all {n} checks passed"),
                (1, false) => "1 other check passed".to_owned(),
                (n, false) => format!("{n} other checks passed"),
            });
        } else if checks.is_empty() && facts.checks_passing {
            passed.push("checks passed".to_owned());
        }

        // Reviews
        let open_comments = view
            .activity
            .iter()
            .flat_map(|a| &a.review_threads)
            .filter(|t| !t.is_resolved)
            .count();
        let comments_button = (open_comments > 0).then(|| {
            let label = if open_comments == 1 {
                "Show comment".to_owned()
            } else {
                format!("Show {open_comments} comments")
            };
            row_button("pr-page-show-comments", label, k, |s, tx| s.show_pr_comments(tx))
        });
        let verdicts = verdicts(view);
        let objecting: Vec<_> =
            verdicts.iter().filter(|(_, state, _)| state == "changes-requested").collect();
        let approving: Vec<&str> = verdicts
            .iter()
            .filter(|(_, state, _)| state == "approved")
            .map(|(who, ..)| who.as_str())
            .collect();
        if !objecting.is_empty() || facts.changes_requested {
            let who: Vec<&str> = objecting.iter().map(|(who, ..)| who.as_str()).collect();
            let said = objecting.iter().map(|(_, _, body)| body).find(|b| !b.is_empty());
            blocked.push(fact_row(
                Tone::Blocked,
                if who.is_empty() {
                    "Changes requested".to_owned()
                } else {
                    format!("{} requested changes", names(&who))
                },
                said.map(|b| {
                    text(b.clone()).font(k.ty.ui).color(c.text_muted).wrap().max_lines(3)
                }),
                Some(
                    row()
                        .center_y()
                        .gap(4.0)
                        .children(comments_button)
                        .child(Blocker::ChangesRequested.button(view, pr, k)),
                ),
                compact,
                k,
            ));
        } else {
            if open_comments > 0 {
                waiting.push(fact_row(
                    Tone::Waiting,
                    format!(
                        "{} on the code",
                        count_label(open_comments, "open comment", "open comments")
                    ),
                    None,
                    comments_button,
                    compact,
                    k,
                ));
            }
            if !approving.is_empty() {
                passed.push(format!("approved by {}", names(&approving)));
            } else if facts.approved {
                passed.push("approved".to_owned());
            } else if pr.viewer_review_requested {
                waiting.push(fact_row(
                    Tone::Waiting,
                    "Waiting for your review".to_owned(),
                    None,
                    None,
                    compact,
                    k,
                ));
            } else if facts.review_required {
                waiting.push(fact_row(
                    Tone::Waiting,
                    "No review yet".to_owned(),
                    None,
                    None,
                    compact,
                    k,
                ));
            }
        }

        // Branch
        let base = if pr.base_branch.is_empty() {
            "the base branch"
        } else {
            &pr.base_branch
        };
        let mergeability = detail.map(|d| folded(Some(&d.mergeability)));
        if facts.conflicting
            || mergeability
                .as_deref()
                .is_some_and(|m| matches!(m, "conflicting" | "dirty"))
        {
            blocked.push(fact_row(
                Tone::Blocked,
                format!("Conflicts with {base}"),
                None,
                Some(Blocker::Conflicts.button(view, pr, k)),
                compact,
                k,
            ));
        } else if facts.behind {
            blocked.push(fact_row(
                Tone::Blocked,
                format!("Behind {base}"),
                None,
                None,
                compact,
                k,
            ));
        } else if mergeability.as_deref() == Some("mergeable") {
            passed.push(format!("no conflicts with {base}"));
        }
        if pr.is_draft {
            waiting.push(fact_row(
                Tone::Waiting,
                "Still a draft".to_owned(),
                None,
                None,
                compact,
                k,
            ));
        }
    }

    let mut fact_rows = blocked;
    fact_rows.append(&mut waiting);
    if !passed.is_empty() {
        let line = passed.join(", ");
        let mut letters = line.chars();
        let line = letters
            .next()
            .map(|first| first.to_uppercase().collect::<String>() + letters.as_str())
            .unwrap_or_default();
        fact_rows.push(fact_row(Tone::Passed, line, None, None, compact, k));
    }

    let now_secs = s.clock_now_secs();
    let mut linked_threads: Vec<EnvLinkedThread<'_>> =
        s.threads_linked_to_pr_across_envs(env_id, pr);
    if let Some(tid) = view.thread_id.as_deref()
        && !linked_threads.iter().any(|item| {
            item.thread.id == tid && s.same_view_env(item.env_id.as_deref(), env_id)
        })
        && let Some(thr) = s.thread_in_env(eid, tid)
        && thr.deleted_at.is_none()
        && !thr.is_side_chat()
        && !s.is_pr_excluded_automation_thread(eid, thr)
    {
        let entry = EnvLinkedThread {
            env_id: s.normalize_env_id(env_id),
            thread: thr,
        };
        if s.is_scheduled_automation_thread(eid, thr) {
            linked_threads.push(entry);
        } else {
            linked_threads.insert(0, entry);
        }
    }
    let focused_linked_threads: Vec<&ThreadShell> = linked_threads
        .iter()
        .filter(|item| s.is_focused_env(item.env_id.as_deref()))
        .map(|item| item.thread)
        .collect();
    let linked_side_chats: Vec<&ThreadShell> = if s.is_focused_env(env_id) {
        s.side_chats_linked_to_pr(pr, &focused_linked_threads)
    } else {
        Vec::new()
    };

    let more_row = |key: &'static str, rest: &[&ThreadShell], what: &str| {
        let titles = rest
            .iter()
            .map(|t| {
                if t.title.trim().is_empty() {
                    what
                } else {
                    t.title.as_str()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        icon_tooltip(
            row()
                .w_full()
                .px(14.0)
                .py(7.0)
                .center_y()
                .label(format!("{} more: {titles}", rest.len()))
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

    let mut active_threads = Vec::new();
    let mut idle_threads = Vec::new();
    if !linked_threads.is_empty() {
        let (mut active_list, mut idle_list): (Vec<EnvLinkedThread<'_>>, Vec<EnvLinkedThread<'_>>) =
            linked_threads.into_iter().partition(|item| {
                needs_the_user(item.thread) || item.thread.is_busy() || item.thread.is_waiting()
            });
        let mut ordered = Vec::with_capacity(active_list.len() + idle_list.len());
        ordered.append(&mut active_list);
        ordered.append(&mut idle_list);
        for item in ordered.iter().take(LINKED_THREADS_SHOWN) {
            let t = item.thread;
            let state = agent_state(t, now_secs, k);
            let active = state.is_some();
            let archived = t.is_archived();
            let title = if t.title.trim().is_empty() {
                "Linked thread".to_owned()
            } else {
                crate::protocol::single_line_title(&t.title)
            };
            let env_row = item.env_id.clone();
            let env_btn = env_row.clone();
            let tid_row = t.id.clone();
            let tid_btn = t.id.clone();
            let trailing = row()
                .key(format!("pr-page-open-thread/{}", t.id))
                .role("button")
                .label(format!("Open thread: {title}"))
                .size(24.0, 24.0)
                .radius(k.radius.sm)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.hover)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    open_thread(s, tx, env_btn.as_deref(), tid_btn.clone());
                })
                .child(icon(&ICON_CHEVRON_RIGHT, 12.0).color(c.icon_muted));
            let thread = pressable(
                row()
                    .key(format!("pr-page-thread/{}", t.id))
                    .role("button")
                    .label(format!("Open thread: {title}"))
                    .w_full()
                    .px(14.0)
                    .py(8.0)
                    .gap(11.0)
                    .center_y(),
                false,
                k,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                open_thread(s, tx, env_row.as_deref(), tid_row.clone());
            })
            .child(
                row()
                    .size(18.0, 18.0)
                    .center()
                    .shrink_by(0.0)
                    .child(provider_mark(t, 15.0, k)),
            )
            .child(
                text(title)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active { k.ty.ui_medium } else { k.ty.ui })
                    .color(if active {
                        c.text_strong
                    } else if archived {
                        c.text_muted
                    } else {
                        c.text_base
                    })
                    .truncate(),
            )
            .children(state.or_else(|| archived.then(|| faint_meta("Archived", k))))
            .child(trailing);
            if active {
                active_threads.push(thread);
            } else {
                idle_threads.push(thread);
            }
        }
        if let Some(rest) = ordered.get(LINKED_THREADS_SHOWN..).filter(|r| !r.is_empty()) {
            let rest_threads: Vec<&ThreadShell> = rest.iter().map(|item| item.thread).collect();
            idle_threads.push(more_row("pr-view-more-threads", &rest_threads, "Linked thread"));
        }
    }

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
        idle_threads.push(
            pressable(
                row()
                    .key(format!("pr-detail-side-chat/{sc_id}"))
                    .role("button")
                    .tab_stop(k)
                    .label(format!("Open side chat: {sc_title}"))
                    .w_full()
                    .px(14.0)
                    .py(8.0)
                    .gap(11.0)
                    .center_y(),
                false,
                k,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.open_side_chat_from_sidebar(&sc_id);
                s.apply_pending_layout_effects(tx);
            })
            .child(
                row()
                    .size(18.0, 18.0)
                    .center()
                    .shrink_by(0.0)
                    .child(icon(&ICON_COMPOSE, 13.0).color(sc_dot)),
            )
            .child(
                text(sc_title)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui)
                    .color(c.text_base)
                    .truncate(),
            )
            .child(icon(&ICON_CHEVRON_RIGHT, 12.0).color(c.icon_muted).shrink_by(0.0)),
        );
    }
    if let Some(rest) = linked_side_chats
        .get(LINKED_SIDE_CHATS_SHOWN..)
        .filter(|r| !r.is_empty())
    {
        idle_threads.push(more_row("pr-view-more-side-chats", rest, "Side chat"));
    }

    let mut rows = active_threads;
    rows.append(&mut fact_rows);
    rows.append(&mut idle_threads);
    if rows.is_empty() {
        return None;
    }

    let mut card = col()
        .key(format!("pr-status-card/{}", view.key))
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            card = card.child(h_hairline(k));
        }
        card = card.child(r);
    }
    Some(card)
}

fn files_body(s: &AppState, view: &OpenPullRequestView, w: f32, pad: f32, k: &Kit) -> El {
    let c = &k.c;
    let note = |title: &str, action: Option<El>| {
        row()
            .w_full()
            .px(pad)
            .py(12.0)
            .gap(10.0)
            .center_y()
            .child(
                text(title.to_owned())
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui)
                    .color(c.text_muted)
                    .wrap(),
            )
            .children(action)
    };
    if let Some(err) = view.diff_error.as_deref() {
        return centered_status(
            None,
            "Couldn’t load the changed files",
            Some(err),
            Some(row_button(
                "pr-files-retry",
                "Try again",
                k,
                |s, _| s.retry_active_pr_diff(),
            )),
            k,
        )
        .grow(1.0)
        .min_h(0.0);
    }
    let Some(diff) = view.diff.as_ref() else {
        if s.env_is_live(view.environment_id.as_deref()) {
            return centered_status(
                Some(loading_spinner(14.0, c.text_muted)),
                "Loading changed files…",
                None,
                None,
                k,
            )
            .grow(1.0)
            .min_h(0.0);
        }
        return centered_status(
            None,
            "Changed files unavailable",
            Some("Connect to a server to see the changed files."),
            None,
            k,
        )
        .grow(1.0)
        .min_h(0.0);
    };
    if view.diff_state.files().is_empty() {
        return centered_status(None, "No changed files", None, None, k)
            .grow(1.0)
            .min_h(0.0);
    }
    let all_collapsed = view.all_files_collapsed();
    let gate = PrGate::of(s, view);
    let toolbar = pr_files_toolbar(view, pad, k);

    let kit = crate::ui::custom::base_kit_rc(k);
    let header_kit = Rc::clone(&kit);
    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(toolbar)
        .child(h_rule(k));
    if diff.truncated || diff.has_more {
        let url = view.url.clone();
        body = body
            .child(note(
                "This pull request is too big to show in full.",
                (!url.is_empty()).then(|| {
                    row_button("pr-page-diff-rest", "See the rest ↗", k, move |_, _| {
                        open_external_url(&url)
                    })
                }),
            ))
            .child(h_rule(k));
    }
    let mut diff_view = DiffView::new(
        |s: &AppState| s.active_pr_view.as_ref().map_or(&s.diff_state, |v| &v.diff_state),
        |s: &mut AppState| match s.active_pr_view.as_mut() {
            Some(view) => &mut view.diff_state,
            None => &mut s.diff_state,
        },
    );
    if gate.can_comment_lines && !s.pr_reviews.is_sending(&view.key) {
        diff_view = diff_view.on_comment(|s: &mut AppState, lines, tx| {
            s.start_line_comment(lines);
            s.apply_pending_layout_effects(tx);
        });
    }
    let comment_indent = if w < 520.0 { pad } else { COMMENT_INDENT };
    let card_md_w = (w - comment_indent - pad - 24.0).clamp(180.0, 656.0).floor();
    body.child(
        diff_view
            .key(format!("pr-diff/{}", view.key))
            .header_height(36.0)
            .sticky_headers(!all_collapsed)
            .fold_row(FoldRow::LineInfo)
            .scroll_bar(true)
            .file_header(move |s: &AppState, f, collapsed| {
                let Some(view) = s.active_pr_view.as_ref() else {
                    return el();
                };
                if f >= view.diff_state.files().len() {
                    return el();
                }
                let c = &header_kit.c;
                let viewed = view.is_file_viewed(f);
                let comment_count = view
                    .diff_state
                    .annotations()
                    .iter()
                    .filter(|a| a.file == f)
                    .count();
                let row_bg = if collapsed { c.bg_base } else { c.layer_01 };
                let edge_pad = pad.min(18.0);
                col()
                    .w_full()
                    .h_full()
                    .fill(row_bg)
                    .child(
                        row()
                            .w_full()
                            .grow(1.0)
                            .min_w(0.0)
                            .center_y()
                            .child(pr_file_toggle_button(
                                view,
                                f,
                                collapsed,
                                comment_count,
                                edge_pad,
                                true,
                                &header_kit,
                            ))
                            .child(pr_file_viewed_button(f, viewed, edge_pad, true, &header_kit)),
                    )
                    .child(h_rule(&header_kit))
            })
            .annotation(move |s: &AppState, a| {
                let Some(view) = s.active_pr_view.as_ref() else {
                    return el();
                };
                let card = if PrReviews::is_unsent(&a.id) {
                    s.pr_reviews
                        .comment(&view.key, &a.id)
                        .map(|comment| line_comment_card(s, view, comment, card_md_w, &kit))
                } else {
                    view.activity
                        .as_ref()
                        .and_then(|activity| activity.review_threads.iter().find(|t| t.id == a.id))
                        .map(|thread| review_thread_card(s, view, thread, false, card_md_w, &kit))
                };
                let Some(card) = card else {
                    return el();
                };
                col()
                    .w_full()
                    .pl(comment_indent)
                    .pr(pad)
                    .py(6.0)
                    .child(col().w_full().max_w(680.0).child(card))
            })
            .build(s, &diff_kit(k)),
    )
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

/// Navigation and Send must agree on the thread named above the editor.
pub(crate) fn message_thread<'a>(
    s: &'a AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
) -> Option<EnvLinkedThread<'a>> {
    let env = view.environment_id.as_deref();
    let eid = env.unwrap_or(&s.environment.environment_id);
    let available = |t: &ThreadShell, t_env: &str| {
        t.is_listed()
            && !t.is_archived()
            && !t.is_side_chat()
            && !s.is_pr_excluded_automation_thread(t_env, t)
    };
    if let Some(action) = s.pr_action_thread_for_pr_across_envs(env, pr) {
        return Some(action);
    }
    let view_thread = view
        .thread_id
        .as_deref()
        .and_then(|tid| s.thread_in_env(eid, tid))
        .filter(|t| available(t, eid))
        .map(|thread| EnvLinkedThread {
            env_id: s.normalize_env_id(env),
            thread,
        });
    if let Some(vt) = view_thread.as_ref()
        && !s.is_scheduled_automation_thread(eid, vt.thread)
    {
        return Some(vt.clone());
    }
    let linked = s.threads_linked_to_pr_across_envs(env, pr);
    if let Some(real) = linked.iter().find(|item| {
        let item_eid = item.env_id.as_deref().unwrap_or(&s.environment.environment_id);
        available(item.thread, item_eid)
            && !s.is_scheduled_automation_thread(item_eid, item.thread)
    }) {
        return Some(real.clone());
    }
    view_thread.or_else(|| {
        linked.into_iter().find(|item| {
            let item_eid = item.env_id.as_deref().unwrap_or(&s.environment.environment_id);
            available(item.thread, item_eid)
        })
    })
}

pub(crate) fn open_thread(s: &mut AppState, tx: &mut Tx, env: Option<&str>, tid: String) {
    if s.is_master_page_active() {
        let eid = env.unwrap_or(&s.environment.environment_id);
        s.push_master_sheet_thread(crate::app::master_feed::norm_env_id(eid), tid);
        s.focus_active_master_composer_in_window(tx);
    } else if s.is_focused_env(env) || s.ensure_pr_env_focused_for_thread_action(env, None, false) {
        s.open_thread_with_prefill(tid, None, tx);
    }
}

fn open_thread_button(
    key: &'static str,
    target: &EnvLinkedThread<'_>,
    k: &Kit,
) -> El {
    let tid = target.thread.id.clone();
    let env = target.env_id.clone();
    row_button(key, "Open thread", k, move |s, tx| {
        open_thread(s, tx, env.as_deref(), tid.clone());
    })
}

fn set_message_new_thread(
    s: &mut AppState,
    key: &str,
    env: Option<&str>,
    new_thread: bool,
    tx: &mut Tx,
) {
    if !s
        .active_pr_view
        .as_ref()
        .is_some_and(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), env))
    {
        return;
    }
    if let Some(view) = s.active_pr_view.as_mut() {
        view.message_new_thread = new_thread;
    }
    tx.focus("pr-thread-input", false);
}

fn send_message(
    s: &mut AppState,
    key: &str,
    env: Option<&str>,
    target: Option<(Option<String>, String)>,
    tx: &mut Tx,
) {
    let Some(view) = s
        .active_pr_view
        .as_ref()
        .filter(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), env))
    else {
        return;
    };
    if s.has_uploading_pr_attachments() || s.has_failed_pr_attachments() {
        return;
    }
    let message = crate::composer_md::to_markdown(&view.message_input);
    let ready_attachments: Vec<ChatAttachmentSummary> = view
        .message_attachments
        .iter()
        .filter_map(ComposerAttachment::to_summary)
        .collect();
    let target_env = target.as_ref().map_or(env, |(e, _)| e.as_deref());
    if (message.trim().is_empty() && ready_attachments.is_empty())
        || !s.env_can(target_env, "orchestration:operate")
    {
        return;
    }
    let pr = view_entry(s, view);
    let creating_new = target.is_none();
    if creating_new && pr.head_branch.trim().is_empty() {
        return;
    }
    let live_target = if view.message_new_thread {
        None
    } else {
        message_thread(s, view, &pr).map(|t| (t.env_id, t.thread.id.clone()))
    };
    let same_target = match (&live_target, &target) {
        (None, None) => true,
        (Some((le, lt)), Some((te, tt))) => {
            lt == tt && s.same_view_env(le.as_deref(), te.as_deref())
        }
        _ => false,
    };
    if !same_target {
        s.set_notice_banner("The linked thread changed. Check the destination and send again.");
        return;
    }
    let model_override = creating_new
        .then(|| view.message_model.clone())
        .flatten();
    let interaction_mode_override = creating_new
        .then(|| view.message_interaction_mode.clone())
        .flatten();
    let runtime_mode_override = creating_new
        .then(|| view.message_runtime_mode.clone())
        .flatten();
    let sent_local_ids: Vec<String> = view
        .message_attachments
        .iter()
        .map(|a| a.local_id.clone())
        .collect();
    let mut link = make_resolved_pr_link(&pr);
    if creating_new {
        let eid = env.unwrap_or(&s.environment.environment_id);
        let (project, _, tracked) = s.resolved_pr_project_in_env(eid, &pr);
        if tracked {
            link.project_id = project;
        } else {
            link.project_id.clear();
        }
    }
    let view_env_id = env.unwrap_or(&s.environment.environment_id).to_owned();
    if !s.ensure_pr_env_focused_for_thread_action(target_env, None, true) {
        s.set_error_banner(
            "That server is unavailable right now. Reconnect and try sending again.",
        );
        return;
    }
    if s.dictating_pr() {
        s.stop_dictation();
    }
    if s.is_pr_composer_model_picker_open() {
        s.side_chat_model_picker_thread = None;
        s.model_picker_search.focused = false;
        s.model_picker_permissions_open = false;
    }
    let view_env_opt = (!view_env_id.is_empty()).then_some(view_env_id.as_str());
    if s.send_pr_message_with_options(
        target.map(|(_, tid)| tid),
        link,
        message,
        ready_attachments,
        model_override,
        interaction_mode_override,
        runtime_mode_override,
    ) {
        for local_id in &sent_local_ids {
            s.master_feed.attachment_envs.remove(local_id);
        }
        if s.active_pr_view
            .as_ref()
            .is_some_and(|v| v.key == key && s.same_view_env(v.environment_id.as_deref(), view_env_opt))
            && let Some(view) = s.active_pr_view.as_mut()
        {
            view.message_input = crate::composer_md::new_edit("");
            view.message_attachments.clear();
            view.message_drop_hover = false;
            view.message_new_thread = false;
            view.message_model = None;
            view.message_interaction_mode = None;
            view.message_runtime_mode = None;
        }
        tx.focus(PR_COMPOSER_INPUT_KEY, false);
    }
}

fn thread_bar(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    thread: Option<&EnvLinkedThread<'_>>,
    host: PrDetailHost,
    (w, pad): (f32, f32),
    k: &Kit,
) -> El {
    let c = &k.c;
    let key = view.key.clone();
    let env = view.environment_id.clone();
    let can_operate_new = s.env_can(env.as_deref(), "orchestration:operate");
    let can_operate_target = thread
        .map_or(can_operate_new, |t| s.env_can(t.env_id.as_deref(), "orchestration:operate"));
    let creating_new = thread.is_none() || view.message_new_thread;
    let target_env_opt = (!creating_new)
        .then(|| thread.map(|t| t.env_id.clone()))
        .flatten()
        .unwrap_or_else(|| env.clone());
    let is_offline = if s.is_focused_env(target_env_opt.as_deref()) {
        s.is_connection_offline()
    } else {
        !s.env_is_live(target_env_opt.as_deref())
    };
    let can_operate = if creating_new {
        can_operate_new
    } else {
        can_operate_target
    };
    let mut header = row().w_full().center_y().gap(7.0);
    if let Some(target_ref) = thread {
        let t = target_ref.thread;
        let title = if t.title.trim().is_empty() {
            "Linked thread".to_owned()
        } else {
            crate::protocol::single_line_title(&t.title)
        };
        let toggle_key = key.clone();
        let toggle_env = env.clone();
        if view.message_new_thread {
            let branch_note = if pr.head_branch.trim().is_empty() {
                text("Waiting for the head branch.")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink()
            } else {
                text(format!("on {}", pr.head_branch))
                    .font(k.ty.small.mono())
                    .color(c.text_muted)
                    .truncate()
                    .min_w(0.0)
                    .shrink()
            };
            header = header
                .child(icon(&ICON_BRANCH, 13.0).color(c.text_accent).shrink_by(0.0))
                .child(
                    text("New thread")
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .shrink_by(0.0),
                )
                .child(branch_note)
                .child(el().grow(1.0))
                .child(icon_tooltip(
                    small_button("", "Use existing", ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            set_message_new_thread(
                                s,
                                &toggle_key,
                                toggle_env.as_deref(),
                                false,
                                tx,
                            );
                        })
                        .build(k)
                        .shrink_by(0.0),
                    "pr-thread-existing",
                    format!("Message existing thread: {title}"),
                    None,
                    Placement::Top,
                ))
                .child(open_thread_button("pr-thread-open", target_ref, k));
        } else {
            let new_tip = if pr.head_branch.trim().is_empty() {
                "Start a new thread for this pull request".to_owned()
            } else {
                format!("Start a new thread on {}", pr.head_branch)
            };
            header = header
                .child(provider_mark(t, 14.0, k))
                .child(
                    text(title)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(agent_state(t, s.clock_now_secs(), k).unwrap_or_else(|| {
                    text(if t.is_settled() { "Settled" } else { "Idle" })
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .shrink_by(0.0)
                }))
                .child(el().grow(1.0))
                .child(icon_tooltip(
                    small_button("", "New thread", ButtonVariant::Ghost)
                        .icon(&ICON_PLUS)
                        .disabled(!can_operate_new)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            set_message_new_thread(
                                s,
                                &toggle_key,
                                toggle_env.as_deref(),
                                true,
                                tx,
                            );
                        })
                        .build(k)
                        .shrink_by(0.0),
                    "pr-thread-new",
                    new_tip,
                    None,
                    Placement::Top,
                ))
                .child(open_thread_button("pr-thread-open", target_ref, k));
        }
    } else {
        let line = if pr.head_branch.trim().is_empty() {
            "No thread yet. Waiting for the head branch.".to_owned()
        } else {
            format!(
                "No thread yet. Your message starts one on {}.",
                pr.head_branch
            )
        };
        header = header.child(
            text(line)
                .font(k.ty.small)
                .color(c.text_muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    let target = (!creating_new)
        .then(|| thread.map(|t| (t.env_id.clone(), t.thread.id.clone())))
        .flatten();
    let is_busy = !creating_new && thread.is_some_and(|t| t.thread.is_busy());
    let has_text = !view.message_input.text.trim().is_empty();
    let has_uploading = s.has_uploading_pr_attachments();
    let has_failed = s.has_failed_pr_attachments();
    let has_ready = s.has_ready_pr_attachments();
    let has_draft_content = has_text || !view.message_attachments.is_empty();
    let missing_head = creating_new && pr.head_branch.trim().is_empty();
    let can_send = can_operate
        && !is_offline
        && !has_uploading
        && !has_failed
        && !missing_head
        && (has_text || has_ready);
    let stop_only = can_operate && !is_offline && is_busy && !can_send && !has_draft_content;
    let show_run_controls = can_operate && !is_offline && is_busy && !stop_only;

    let plan_mode = s.pr_composer_interaction_mode() == "plan";
    let synthetic = s.pr_composer_synthetic_shell();

    let input_k = flush_textarea_kit(k);
    let input_decos = crate::composer_md::composer_decorations(&view.message_input, &input_k);
    let input_strikes = input_decos.strikes;

    let edit_key = key.clone();
    let edit_env = env.clone();
    let paste_key = key.clone();
    let paste_env = env.clone();
    let paste_op_env = target_env_opt.clone();
    let md_key = key.clone();
    let md_env = env.clone();
    let preview_key = key.clone();
    let preview_env = env.clone();
    let preview_op_env = target_env_opt.clone();
    let preview_target = target.clone();
    let submit_key = key.clone();
    let submit_env = env.clone();
    let submit_target = target.clone();

    let input = TextArea::new(&view.message_input)
        .plain()
        .width(None)
        .label(if creating_new {
            "Start a new PR thread"
        } else {
            "Message the PR thread"
        })
        .placeholder(if plan_mode {
            "Describe what you want to plan…"
        } else if creating_new {
            "Start a new thread…"
        } else {
            "Message the thread…"
        })
        .auto_grow(1, 6)
        .max_height(180.0)
        .scroll_bar(true)
        .decorations(input_decos.spans)
        .on_edit_opt(move |s: &mut AppState| {
            let matches = s.active_pr_view.as_ref().is_some_and(|v| {
                v.key == edit_key
                    && s.same_view_env(v.environment_id.as_deref(), edit_env.as_deref())
            });
            matches
                .then(|| s.active_pr_view.as_mut().map(|v| &mut v.message_input))
                .flatten()
        })
        .on_input_paste(move |s: &mut AppState, content, _| {
            if !s.env_can(paste_op_env.as_deref(), "orchestration:operate") {
                return false;
            }
            if let Some(img) = content.image() {
                s.attach_pasted_png_to_pr(img.png());
                return true;
            }
            if !content.files().is_empty() {
                let paths: Vec<std::path::PathBuf> = content.files().to_vec();
                s.attach_files_to_pr(&paths);
                return true;
            }
            if s.active_pr_view.as_ref().is_some_and(|v| {
                v.key == paste_key
                    && s.same_view_env(v.environment_id.as_deref(), paste_env.as_deref())
            }) && let Some(view) = s.active_pr_view.as_mut()
            {
                return crate::composer_md::try_paste_html_fallback(
                    &mut view.message_input,
                    content.text(),
                    content.html(),
                );
            }
            false
        })
        .on_key_preview(move |s: &mut AppState, ev, tx| {
            let no_preedit = s
                .active_pr_view
                .as_ref()
                .is_none_or(|v| v.message_input.preedit().is_none());
            if ev.key == Key::Escape && no_preedit {
                if s.is_pr_composer_model_picker_open() {
                    s.close_model_picker(tx);
                    return true;
                }
                if s.speech_listening && s.dictating_pr() {
                    s.stop_dictation();
                    return true;
                }
                if s.is_master_page_active() && s.master_top_sheet_pr().is_some() {
                    return crate::app::handle_key(s, ev, tx);
                }
            }
            if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_back_in_window(tx);
                return true;
            }
            if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt {
                s.navigate_forward_in_window(tx);
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
                if !tx.key_repeat() {
                    s.toggle_pr_composer_model_picker();
                    s.apply_pending_layout_effects(tx);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
                if !tx.key_repeat() {
                    s.toggle_pr_composer_interaction_mode();
                }
                return true;
            }
            if cfg!(target_os = "macos")
                && ev.mods.shift
                && !ev.mods.alt
                && ev.is_command('d')
            {
                if !tx.key_repeat()
                    && s.env_can(preview_op_env.as_deref(), "orchestration:operate")
                {
                    s.toggle_pr_composer_speech_dictation();
                }
                return true;
            }
            if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                send_message(
                    s,
                    &preview_key,
                    preview_env.as_deref(),
                    preview_target.clone(),
                    tx,
                );
                return true;
            }
            false
        })
        .on_key(move |s: &mut AppState, ev, _| {
            if s.active_pr_view.as_ref().is_some_and(|v| {
                v.key == md_key && s.same_view_env(v.environment_id.as_deref(), md_env.as_deref())
            }) && let Some(view) = s.active_pr_view.as_mut()
            {
                crate::composer_md::handle_markdown_key(&mut view.message_input, ev)
            } else {
                false
            }
        })
        .on_submit(move |s: &mut AppState, tx: &mut Tx| {
            send_message(
                s,
                &submit_key,
                submit_env.as_deref(),
                submit_target.clone(),
                tx,
            );
        })
        .build(&input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, input_strikes)
        .w_full()
        .py(4.0)
        .key(PR_COMPOSER_INPUT_KEY);

    let (send_icon, send_label) = if stop_only {
        (&ICON_STOP, "Stop generation")
    } else if !can_operate {
        (&ICON_SEND, "Read-only session — write access required")
    } else if is_offline {
        (&ICON_SEND, "Server is offline")
    } else if missing_head {
        (&ICON_SEND, "Waiting for the head branch")
    } else if has_uploading {
        (&ICON_SEND, "Waiting for attachments to upload")
    } else if has_failed {
        (&ICON_SEND, "Retry or remove failed attachments before sending")
    } else if creating_new {
        (&ICON_SEND, "Start thread on PR branch")
    } else if is_busy {
        (&ICON_SEND, "Send now to steer the current run")
    } else {
        (&ICON_SEND, "Send message")
    };
    let send_key = key.clone();
    let send_env = env.clone();
    let send_target = target.clone();
    let stop_target_for_send = target.clone();
    let send_btn = round_action_icon_btn(
        "pr-thread-send",
        RoundAction::of(can_send, stop_only),
        send_icon,
        (send_label, if stop_only { None } else { can_send.then_some("↩") }),
        !can_send && !stop_only,
        move |s: &mut AppState, tx: &mut Tx| {
            if stop_only {
                if let Some((stop_env, tid)) = stop_target_for_send.as_ref() {
                    let eid = stop_env
                        .as_deref()
                        .unwrap_or(&s.environment.environment_id)
                        .to_owned();
                    s.stop_thread_from_master(&eid, tid);
                }
            } else {
                send_message(s, &send_key, send_env.as_deref(), send_target.clone(), tx);
            }
        },
        k,
    );

    let attach_btn = icon_tooltip(
        IconButton::new(&ICON_PAPERCLIP)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Large)
            .label("Attach files or images")
            .disabled(!can_operate)
            .on_press(|_: &mut AppState, tx: &mut Tx| {
                let options = FileDialogOptions {
                    title: "Attach images or files".into(),
                    ..Default::default()
                };
                tx.open_files(options, |s: &mut AppState, result, tx| match result {
                    Ok(Some(paths)) if !paths.is_empty() => {
                        s.attach_files_to_pr(&paths);
                        if let Some(view) = s.active_pr_view.as_mut() {
                            view.message_input.focused = true;
                        }
                        tx.focus(PR_COMPOSER_INPUT_KEY, false);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        s.error_banner = Some(format!("Could not open file picker: {err}"));
                    }
                });
            })
            .build(k),
        "pr-thread-attach",
        "Attach files or images",
        None,
        Placement::Top,
    );

    let card_w = (w - 2.0 * pad).max(200.0);
    let scale = k.ty.ui.size / 13.0;
    let dictating_here = cfg!(target_os = "macos") && s.speech_listening && s.dictating_pr();
    let min_inline_width = 28.0
        + 2.0 * ICON_TOOL
        + 2.0
        + PLAN_ROOM * scale
        + if dictating_here { 90.0 } else { 0.0 }
        + model_button_room_for_target(s, Some(PR_COMPOSER_MODEL_TARGET), Some(&synthetic), k)
        + if show_run_controls { ROUND_ACTION + 6.0 } else { 0.0 }
        + ROUND_ACTION
        + 6.0;
    let split_tools = card_w < min_inline_width;
    let compact_model = !split_tools && card_w < min_inline_width + 50.0;

    let mut tools = row()
        .key("pr-thread-tools")
        .gap(4.0)
        .center_y()
        .child(attach_btn);
    if dictating_here {
        tools = tools.child(voice_listening_pill(
            "pr-thread-mic",
            s.speech_level,
            card_w >= 460.0,
            k,
        ));
    } else if cfg!(target_os = "macos") {
        tools = tools.child(icon_tooltip(
            IconButton::new(&ICON_MIC)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Dictate with macOS Speech")
                .disabled(!can_operate)
                .on_press(|s: &mut AppState| s.toggle_pr_composer_speech_dictation())
                .build(k),
            "pr-thread-mic",
            "Voice dictation (macOS Speech)",
            Some("⇧⌘D"),
            Placement::Top,
        ));
    }
    tools = tools.child(plan_button(Some(PR_COMPOSER_MODEL_TARGET), plan_mode, k));

    let model_trigger = model_button(s, Some(PR_COMPOSER_MODEL_TARGET), compact_model, k);
    let mut actions = row().key("pr-thread-actions").gap(6.0).center_y();
    if split_tools {
        actions = actions.w_full().child(model_trigger).child(el().grow(1.0));
    } else {
        actions = actions
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(el().grow(1.0))
            .child(model_trigger);
    }
    if show_run_controls && let Some((stop_env, stop_tid)) = target.clone() {
        actions = actions.child(round_action_icon_btn(
            "pr-thread-stop",
            RoundAction::Stop,
            &ICON_STOP,
            ("Stop generation", None),
            false,
            move |s: &mut AppState| {
                let eid = stop_env
                    .as_deref()
                    .unwrap_or(&s.environment.environment_id)
                    .to_owned();
                s.stop_thread_from_master(&eid, &stop_tid);
            },
            k,
        ));
    }
    actions = actions.child(send_btn);

    let toolbar = if split_tools {
        col().w_full().gap(6.0).child(tools.w_full()).child(actions)
    } else {
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(tools)
            .child(actions)
    };

    let two_composers = host == PrDetailHost::RightPanel
        && s.active_tab == WorkspaceTab::Chat
        && s.is_chat_composer_mounted();
    let has_keyboard = view.message_input.focused
        && s.active_modal == ActiveModal::None
        && !s.is_master_new_work_popup_visible();
    let drop_env = target_env_opt;
    let mut card = typing_card("pr-thread-card", Rim::of(has_keyboard, two_composers), k)
        .on_drop_hover(|s: &mut AppState, hovered, _| {
            if let Some(view) = s.active_pr_view.as_mut() {
                view.message_drop_hover = hovered;
            }
        })
        .on_drop_files(move |s: &mut AppState, paths, tx| {
            if s.env_can(drop_env.as_deref(), "orchestration:operate") {
                s.attach_files_to_pr(paths);
                if let Some(view) = s.active_pr_view.as_mut() {
                    view.message_input.focused = true;
                }
                tx.focus(PR_COMPOSER_INPUT_KEY, false);
            } else if let Some(view) = s.active_pr_view.as_mut() {
                view.message_drop_hover = false;
            }
        });
    if view.message_drop_hover {
        card = card
            .fill(c.layer_02)
            .border(1.5, c.bg_accent)
            .child(drop_hint("pr-thread-drop-hint", k));
    }
    if !view.message_attachments.is_empty() {
        let mut att_strip = row()
            .key("pr-thread-attachments")
            .w_full()
            .gap(6.0)
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE);
        for att in &view.message_attachments {
            att_strip = att_strip.child(render_attachment_chip(
                att,
                can_operate,
                Some(PR_COMPOSER_ATTACHMENT_TARGET),
                k,
            ));
        }
        att_strip = att_strip.child(el().grow(1.0));
        card = card.child(att_strip);
    }
    card = card.child(input).child(toolbar);

    col()
        .key("pr-thread-bar")
        .w_full()
        .shrink_by(0.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.border_weak)
        .px(pad)
        .pt(10.0)
        .pb(12.0)
        .gap(7.0)
        .child(header)
        .child(card)
}

/// 3-pane Model + Reasoning Effort + Speed + Permissions popover anchored to the PR composer card.
pub fn mount_pr_model_popover(
    s: &AppState,
    win_size: (f32, f32),
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_active_pr_on_screen()
        || !s.is_pr_composer_model_picker_open()
        || s.active_modal != ActiveModal::None
        || s.is_master_new_work_popup_visible()
    {
        return;
    }
    let pop_w = (win_size.0 - 32.0).clamp(260.0, 640.0);
    let picker = pr_composer_model_picker_popover(s, pop_w < 580.0, k);
    layer.push(
        col()
            .key("pr-thread-model-popover")
            .w(pop_w)
            .min_h(0.0)
            .items_end()
            .child(picker.shrink().min_h(0.0))
            .anchored_fit("pr-thread-card", rune::Side::Top, rune::Align::End, 6.0)
            .anchored_round(),
    );
}

fn merge_buttons(
    s: &AppState,
    view: &OpenPullRequestView,
    gate: &PrGate,
    compact: bool,
    k: &Kit,
) -> El {
    let busy = view.action_busy.is_some();
    let confirming = !busy && s.is_confirming_pr_merge(view, gate);
    let auto_merge = gate.prefer_auto_merge;
    let method_label = merge_label(gate.merge_method.as_deref());
    let (label, tip) = merge_action_copy(view, gate, confirming);
    let enabled = gate.merge_button_enabled();
    let mut out = row().gap(4.0).center_y();
    if confirming {
        out = out.child(merge_cancel_button("pr-page-merge-cancel", compact, busy, k));
    } else if gate.merge_methods.len() > 1 && enabled {
        let mut method_btn = IconButton::new(&ICON_CHEVRON_DOWN)
            .variant(IconButtonVariant::GhostMuted)
            .label(format!("Merge method: {method_label}"))
            .disabled(busy)
            .on_press(|s: &mut AppState| s.toggle_pr_merge_menu());
        if compact {
            method_btn = method_btn.control_size(ControlSize::Small);
        }
        out = out.child(icon_tooltip(
            method_btn.build(k).expanded(s.is_pr_merge_menu_open()),
            "pr-page/merge-method",
            "Choose how to merge",
            None,
            Placement::Bottom,
        ));
    }
    let mut btn = Button::new(label)
        .icon(&ICON_PR_MERGED)
        .variant(match (confirming, enabled) {
            (true, _) => ButtonVariant::Submit,
            (false, true) => ButtonVariant::Contrast,
            (false, false) => ButtonVariant::Outline,
        })
        .disabled(busy || !enabled)
        .on_press(move |s: &mut AppState| {
            if auto_merge {
                s.confirm_or_enable_auto_merge_active_pr();
            } else {
                s.confirm_or_merge_active_pr();
            }
        });
    if compact {
        btn = btn.control_size(ControlSize::Small);
    }
    out.child(icon_tooltip(
        btn.build(k),
        "pr-page-merge",
        tip,
        None,
        Placement::Bottom,
    ))
}

/// Whether the merge-method menu can be shown for `view` (shared with `AppState::is_pr_merge_menu_open`).
pub(crate) fn can_show_pr_merge_menu(s: &AppState, view: &OpenPullRequestView) -> bool {
    let gate = PrGate::of(s, view);
    gate.merge_methods.len() >= 2
        && gate.merge_button_enabled()
        && !gate.is_draft
        && !gate.is_auto_merge_armed()
        && view_state(view).eq_ignore_ascii_case("open")
}

/// Every way the open pull request may be merged, under the button that lists them.
pub fn mount_merge_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(view) = s.active_pr_view.as_ref().filter(|_| s.is_pr_merge_menu_open()) else {
        return;
    };
    let gate = PrGate::of(s, view);
    let c = &k.c;
    let rows = gate.merge_methods.iter().map(|method| {
        let on = gate.merge_method.as_deref() == Some(method.as_str());
        let label = merge_label(Some(method));
        let picked = method.clone();
        pressable(row(), false, k)
            .key(format!("pr-page-merge-method/{method}"))
            .role("menuitemradio")
            .label(label)
            .checked(on)
            .tab_stop(k)
            .w_full()
            .h(32.0)
            .px(9.0)
            .gap(10.0)
            .radius(7.0)
            .center_y()
            .on_press(move |s: &mut AppState| s.set_active_pr_merge_method(&picked))
            .child(text(label).grow(1.0).font(k.ty.ui).color(c.text_base))
            .children(on.then(|| icon(&ICON_CHECK, 13.0).color(c.icon_base).shrink_by(0.0)))
    });
    Popover::new("pr-page-merge-methods")
        .anchor_key("pr-page/merge-method")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(5.0)
        .width(212.0)
        .label("How to merge")
        .open(true)
        .close_on_escape(true)
        .on_close(|s: &mut AppState| s.close_pr_merge_menu())
        .child(col().w_full().gap(1.0).children(rows))
        .build_overlay(k, layer);
}

fn actions(
    s: &AppState,
    view: &OpenPullRequestView,
    pr: &PullRequestEntry,
    gate: &PrGate,
    compact: bool,
    k: &Kit,
) -> El {
    let mut out = row()
        .gap(if compact { 6.0 } else { 8.0 })
        .center_y()
        .shrink_by(0.0)
        .children(review_button(s, view, gate, compact, k));
    if pr.state.eq_ignore_ascii_case("open") {
        let busy = view.action_busy.is_some();
        let reviewing = view.environment_id.as_deref().map_or_else(
            || s.is_pr_authored_by_other_user(pr),
            |eid| s.is_pr_authored_by_other_user_in_env(eid, pr),
        );
        if reviewing || gate.can_approve {
            out = out.child(icon_tooltip(
                pr_approve_button(
                    view,
                    gate,
                    ButtonVariant::Outline,
                    busy || !gate.can_approve || gate.approved,
                    compact,
                    "",
                    k,
                ),
                "pr-page-approve",
                if gate.approved {
                    "This pull request is approved".to_owned()
                } else {
                    format!("Approve this pull request on {}", host_name(view))
                },
                None,
                Placement::Bottom,
            ));
        }
        out = out.child(if gate.is_draft {
            pr_ready_button(
                view,
                ButtonVariant::Outline,
                busy || !gate.can_mark_ready,
                compact,
                "pr-page-ready",
                k,
            )
        } else if gate.is_auto_merge_armed() {
            queued_merge_controls(
                view,
                gate,
                compact,
                "pr-page-merge-queued",
                "pr-page-cancel-auto-merge",
                k,
            )
        } else {
            merge_buttons(s, view, gate, compact, k)
        });
    }
    out.children(reopen_button(view, gate, compact, k))
        .children(more_button(gate, compact, k))
}

/// Goes back to the list, on a page with no room for it beside the pull request.
fn back_button(k: &Kit) -> El {
    row().w_full().child(
        Button::new("← Back to PRs")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_page_pr();
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .key("pr-page-back"),
    )
}

/// Unified pull request detail view shared by the Pull Requests page, the thread right panel,
/// and the Hub slide-over PR sheet.
pub(crate) fn pr_detail_view(
    s: &AppState,
    view: &OpenPullRequestView,
    host: PrDetailHost,
    w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let pr = view_entry(s, view);
    let thread = message_thread(s, view, &pr);
    let compact = w < STACKED_HEADER_W;
    let pad = if w < 540.0 {
        14.0
    } else if w < 700.0 {
        18.0
    } else {
        26.0
    };

    let title = view_title(view);
    let state = view_state(view);
    let is_open = state.eq_ignore_ascii_case("open");
    let is_draft = pr.is_draft;
    let look = pr_look(Some(state), is_draft, k);
    let gate = PrGate::of(s, view);
    let host_label = host_name(view);

    let owner_thread = view
        .thread_id
        .as_deref()
        .and_then(|tid| s.thread_by_id(tid));

    // A thread with several distinct PRs renders a sibling PR switcher strip below the top bar.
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

    let header_pr = ResolvedThreadPr {
        project_id: view.project_id.clone(),
        host: view.host.clone(),
        repository: view.repository.clone(),
        number: view.number,
        url: view.url.clone(),
        state: Some(state.to_owned()),
        is_draft,
        title: Some(title.to_owned()),
        head_branch: (!pr.head_branch.is_empty()).then(|| pr.head_branch.clone()),
        base_branch: (!pr.base_branch.is_empty()).then(|| pr.base_branch.clone()),
        checks_state: pr.checks_state.clone(),
        review_decision: pr.review_decision.clone(),
        mergeability: (!pr.mergeability.is_empty()).then(|| pr.mergeability.clone()),
        rebase_required: pr.rebase_required,
        additions: Some(pr.additions as usize),
        deletions: Some(pr.deletions as usize),
    };
    let (header_pr_icon, header_pr_color, _) =
        crate::ui::timeline::pr_health_visual(s, owner_thread, &header_pr, k);

    let eid = view
        .environment_id
        .as_deref()
        .unwrap_or(&s.environment.environment_id);
    let (_, project, _) = s.resolved_pr_project_in_env(eid, &pr);
    let repo_label = if !view.repository.is_empty() {
        view.repository.clone()
    } else {
        project
    };
    let pr_link_label = if repo_label.is_empty() {
        format!("#{}", view.number)
    } else {
        format!("{repo_label} #{}", view.number)
    };
    let link_url = view
        .link_url()
        .map(str::to_owned)
        .unwrap_or_else(|| make_resolved_pr_link(&pr).url.trim().to_owned());
    // Two separate texts so a long repository name truncates before the PR number does.
    let pr_name = |color: Color| {
        let font = k.ty.small_medium.mono();
        let repository = (!repo_label.is_empty()).then(|| {
            text(repo_label.clone())
                .font(font)
                .color(color)
                .truncate()
                .min_w(0.0)
                .shrink()
        });
        let number = text(format!("#{}", view.number))
            .font(font)
            .color(color)
            .shrink_by(0.0);
        [repository, Some(number)].into_iter().flatten()
    };
    let pr_header_link = if !link_url.is_empty() {
        let open_url = link_url.clone();
        row()
            .key("pr-page-open-host")
            .role("button")
            .tab_stop(k)
            .label(format!("Open {pr_link_label} on {host_label}"))
            .px(4.0)
            .py(2.0)
            .gap(6.0)
            .radius(6.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(move |_s: &mut AppState| open_external_url(&open_url))
            .child(icon(header_pr_icon, 13.5).color(header_pr_color).shrink_by(0.0))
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
            .py(2.0)
            .gap(6.0)
            .center_y()
            .shrink()
            .min_w(0.0)
            .child(icon(header_pr_icon, 13.5).color(header_pr_color).shrink_by(0.0))
            .children(pr_name(c.text_muted))
    };

    let copy_link_btn = (!link_url.is_empty()).then(|| {
        let copy_key = format!("pr-link:{}", view.key);
        let copied = s.copied_code_block.as_deref() == Some(copy_key.as_str());
        let copy_url = link_url;
        let copy_label = if copied { "Copied" } else { "Copy link" };
        let btn = row()
            .role("button")
            .label(if copied {
                "Copied pull request link".to_owned()
            } else {
                format!("Copy {pr_link_label} link")
            })
            .size(24.0, 24.0)
            .radius(k.radius.sm)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .press_fill(c.layer_03)
            .tab_stop(k)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(copy_url.clone());
                s.mark_code_block_copied(copy_key.clone());
            })
            .child(
                icon(if copied { &ICON_CHECK } else { &ICON_COPY }, 13.0)
                    .color(if copied { c.success.fg } else { c.icon_muted })
                    .shrink_by(0.0),
            );
        icon_tooltip(
            btn,
            "pr-page-copy-link",
            copy_label,
            Some("⇧⌘C"),
            Placement::Bottom,
        )
    });

    let refresh_btn = refresh_icon_button(
        "pr-view-refresh",
        "Refresh pull request",
        "Refreshing pull request…",
        s.is_pr_detail_refreshing(),
        |s: &mut AppState| s.refresh_active_pr_detail(),
        k,
    );

    let pr_identity = row()
        .gap(2.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .child(pr_header_link)
        .children(copy_link_btn);

    let top_bar = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(pr_identity)
        .child(el().grow(1.0))
        .children(
            thread
                .as_ref()
                .map(|t| open_thread_button("pr-page-open-agent", t, k)),
        )
        .child(refresh_btn);

    let switcher_bar = view
        .thread_id
        .as_deref()
        .filter(|_| !switch_prs.is_empty())
        .map(|tid| render_thread_pr_switcher(s, owner_thread, tid, &view.key, &switch_prs, pad, k));

    let (added, removed) = match view.detail.as_ref() {
        Some(d) if d.additions + d.deletions > 0 => (d.additions, d.deletions),
        _ => (pr.additions as usize, pr.deletions as usize),
    };
    let stat_in_tabs = w >= 460.0;

    let mut meta = row().w_full().gap(7.0).center_y().flex_wrap();
    meta = meta.child(status_label(look.label, look.color, k));
    if is_open && gate.conflicting {
        meta = meta.child(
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
        meta = meta.child(icon_tooltip(
            Badge::new("Removed from queue")
                .tinted(BadgeVariant::Warning, k)
                .build(k),
            "pr-view-queue-removed",
            tip,
            None,
            Placement::Bottom,
        ));
    }
    let author_login = pr.author.as_ref().map_or("", |a| a.login.as_str());
    let opened = view
        .detail
        .as_ref()
        .map(|d| format_relative_time(&d.created_at))
        .filter(|t| !t.is_empty());
    let byline = match (author_login, opened.as_deref()) {
        ("", _) => String::new(),
        (who, Some("now")) => format!("@{who} · just now"),
        (who, Some(age)) => format!("@{who} · {age} ago"),
        (who, None) => format!("@{who}"),
    };
    if !byline.is_empty() {
        meta = meta.child(
            text(byline)
                .font(meta_font(k))
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    }
    if let Some((pos, total)) = gate.stack_position {
        meta = meta.child(stack_position_badge(pos, total, k));
    }
    if !pr.head_branch.is_empty() {
        meta = meta.child(
            row()
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .radius(k.radius.xs)
                .fill(c.layer_01)
                .border(1.0, c.border_muted)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(icon(&ICON_BRANCH, 10.5).color(c.icon_muted).shrink_by(0.0))
                .child(
                    text(format!("{} → {}", pr.head_branch, pr.base_branch))
                        .font(mono_tiny(k))
                        .color(c.text_muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        );
    }
    if !stat_in_tabs && added + removed > 0 {
        meta = meta.child(diff_stat(added, removed, k));
    }
    if let Some(dec) = pr.review_decision.as_deref()
        && !(is_open && dec == "approved")
    {
        let variant = match dec {
            "approved" => BadgeVariant::Success,
            "changes-requested" => BadgeVariant::Danger,
            _ => BadgeVariant::Warning,
        };
        meta = meta.child(Badge::new(sentence_case(dec)).tinted(variant, k).build(k));
    }

    let title_el = text(title.to_owned())
        .key("pr-page-title")
        .min_w(0.0)
        .font(if compact {
            k.ty.body_medium
        } else {
            TextStyle {
                size: 18.0,
                line_height: 25.0,
                ..k.ty.body_medium
            }
        })
        .color(c.text_strong)
        .wrap();
    let buttons = actions(s, view, &pr, &gate, compact, k).key("pr-page-actions");
    let explanation = merge_explanation(&gate, is_open, k);

    let title_and_actions = if compact {
        col()
            .w_full()
            .gap(7.0)
            .child(title_el.w_full())
            .child(meta)
            .child(buttons.w_full().flex_wrap())
            .children(explanation)
    } else {
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(16.0)
                    .items_start()
                    .child(title_el.grow(1.0).shrink().pt(3.0))
                    .child(buttons),
            )
            .child(meta)
            .children(explanation)
    };

    let mut tabs_strip = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .role("tablist")
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(SCROLL_FADE);
    for tab in PrViewTab::ALL {
        let key = match tab {
            PrViewTab::Conversation => "pr-page-tab/conversation",
            PrViewTab::Files => "pr-page-tab/files",
            PrViewTab::Checks => "pr-page-tab/checks",
            PrViewTab::Commits => "pr-page-tab/commits",
        };
        tabs_strip = tabs_strip.child(
            pr_tab_button(
                key,
                tab.label(),
                tab_count(view, tab).filter(|&n| n > 0),
                view.tab == tab,
                compact,
                k,
            )
            .on_hover_change(move |s: &mut AppState, over, _| {
                if over && tab == PrViewTab::Files {
                    s.ensure_active_pr_diff_loaded();
                } else if over && matches!(tab, PrViewTab::Commits | PrViewTab::Conversation) {
                    s.ensure_active_pr_activity_loaded();
                }
            })
            .on_press(move |s: &mut AppState| s.set_pr_view_tab(tab)),
        );
    }
    let mut tabs_row = row().w_full().gap(8.0).center_y().child(tabs_strip);
    if stat_in_tabs && added + removed > 0 {
        tabs_row = tabs_row.child(diff_stat(added, removed, k));
    }

    let overview_md_w = ((w - 2.0 * pad).min(860.0) - 24.0).max(200.0).floor();
    let body = match view.tab {
        PrViewTab::Files => files_body(s, view, w, pad, k),
        tab => {
            let content = match tab {
                PrViewTab::Checks => render_checks(s, view, k),
                PrViewTab::Commits => render_commits(s, view, k),
                _ => render_overview(s, view, &pr, w, overview_md_w, k),
            };
            col()
                .key(format!("pr-page-scroll/{tab:?}/{}", view.key))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(pad)
                .py(14.0)
                .scroll(ScrollSpec::default())
                .child(col().w_full().max_w(860.0).child(content))
        }
    };

    let show_back = host == PrDetailHost::Page && s.pr_page_single_pane.get();
    col()
        .key("pr-detail")
        .w_full()
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .px(pad)
                .pt(if compact { 8.0 } else { 14.0 })
                .pb(0.0)
                .gap(if compact { 8.0 } else { 10.0 })
                .children(show_back.then(|| back_button(k)))
                .child(top_bar),
        )
        .children(switcher_bar)
        .child(
            col()
                .w_full()
                .px(pad)
                .pt(if compact { 4.0 } else { 6.0 })
                .pb(0.0)
                .gap(if compact { 8.0 } else { 12.0 })
                .child(title_and_actions)
                .child(tabs_row),
        )
        .child(h_hairline(k))
        .child(body)
        .child(thread_bar(s, view, &pr, thread.as_ref(), host, (w, pad), k))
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

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use rune::{Color, Cursor, El, ScrollPos, ScrollSpec, TextEdit, Tx, col, el, icon, oklch, row, text};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement,
    TextInput,
};

use crate::app::{
    AppState, EnvIssue, EnvPr, PrAuthorFilter, PrStatusFilter, WorkspaceTab, open_external_url,
};
use crate::protocol::{IssueEntry, PullRequestEntry, format_relative_time, safe_external_url};
use crate::storage::PrSortOrder;
use crate::ui::pr_detail_view::{pr_tab_button, view_entry};
use crate::ui::{issue_view, pr_page};
use crate::ui::theme::{
    AccentBadge as _, CONTROL_H_MD, CONTROL_H_SM, ICON_ARROW_UP_DOWN, ICON_CHECK,
    ICON_CHEVRON_DOWN, ICON_FOLDER, ICON_SEARCH, ICON_SPARK, TabStop as _, centered_status,
    close_icon_btn, elevate_floating, elevate_raised, h_hairline, icon_tooltip, is_dark,
    merged_color, meta_font, meta_medium_font, num, pr_look, pressable, project_hue,
    refresh_icon_button, scroll_pane, small_button, status_dot,
};

/// What a list entry says about a pull request, with each host's spelling folded together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrFacts {
    pub checks_failing: bool,
    pub checks_pending: bool,
    pub checks_passing: bool,
    pub changes_requested: bool,
    pub review_required: bool,
    pub approved: bool,
    pub conflicting: bool,
    pub behind: bool,
    pub blocked: bool,
    pub merge_queued: bool,
    pub merge_queue_unmergeable: bool,
    pub auto_merge_enabled: bool,
}

/// Zero-allocation comparison against a lowercase hyphenated token (`_`/`-` and ASCII case folded).
#[inline]
pub(crate) fn eq_folded(state: Option<&str>, target: &str) -> bool {
    let Some(raw) = state else {
        return target.is_empty();
    };
    let a = raw.as_bytes();
    let b = target.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(&x, &y)| {
        let fx = if x == b'_' { b'-' } else { x.to_ascii_lowercase() };
        fx == y
    })
}

impl PrFacts {
    pub fn of(pr: &PullRequestEntry) -> Self {
        let checks = pr.checks_state.as_deref();
        let review = pr.review_decision.as_deref();
        let merge = Some(pr.mergeability.as_str());
        let merge_queued = pr.merge_queue.is_some();
        let merge_queue_unmergeable = pr.merge_queue.as_ref().is_some_and(|mq| mq.is_unmergeable());
        Self {
            checks_failing: eq_folded(checks, "failing")
                || eq_folded(checks, "failure")
                || eq_folded(checks, "error"),
            checks_pending: eq_folded(checks, "pending"),
            checks_passing: eq_folded(checks, "passing") || eq_folded(checks, "success"),
            changes_requested: eq_folded(review, "changes-requested"),
            review_required: eq_folded(review, "review-required"),
            approved: eq_folded(review, "approved"),
            conflicting: eq_folded(merge, "conflicting") || eq_folded(merge, "dirty"),
            behind: pr.rebase_required == Some(true) || eq_folded(merge, "behind"),
            blocked: eq_folded(merge, "blocked"),
            merge_queued,
            merge_queue_unmergeable,
            auto_merge_enabled: merge_queued || pr.auto_merge_enabled == Some(true),
        }
    }
}

/// `CHANGES_REQUESTED`, `changes_requested` and `changes-requested` are the same state.
pub(crate) fn folded(state: Option<&str>) -> String {
    state.unwrap_or_default().to_ascii_lowercase().replace('_', "-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrLane {
    /// The viewer's own, stopped by something they can fix.
    FixAndShip,
    /// Someone else's, ready for the viewer to review.
    ReviewQueue,
    ReadyToMerge,
    /// Stopped by someone or something other than the viewer.
    Waiting,
    Draft,
    Merged,
    Closed,
}

impl PrLane {
    pub const OPEN: [Self; 5] = [
        Self::FixAndShip,
        Self::ReviewQueue,
        Self::ReadyToMerge,
        Self::Waiting,
        Self::Draft,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::FixAndShip => "fix-ship",
            Self::ReviewQueue => "review-queue",
            Self::ReadyToMerge => "ready",
            Self::Waiting => "waiting",
            Self::Draft => "draft",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::FixAndShip => "Needs fixing",
            Self::ReviewQueue => "To review",
            Self::ReadyToMerge => "Ready to merge",
            Self::Waiting => "Waiting on others",
            Self::Draft => "Drafts",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    pub fn dot_color(self, k: &Kit) -> Color {
        let c = &k.c;
        match self {
            Self::FixAndShip => c.danger.fg,
            Self::ReviewQueue => c.warning.fg,
            Self::ReadyToMerge => c.success.fg,
            Self::Waiting => c.text_faint,
            Self::Draft => pr_look(Some("draft"), true, k).color,
            Self::Merged => pr_look(Some("merged"), false, k).color,
            Self::Closed => pr_look(Some("closed"), false, k).color,
        }
    }
}

pub(crate) fn classify_pr_lane(s: &AppState, pr: &PullRequestEntry) -> PrLane {
    classify_pr_lane_in_env(s, &s.environment.environment_id, pr)
}

pub(crate) fn classify_pr_lane_in_env(
    s: &AppState,
    env_id: &str,
    pr: &PullRequestEntry,
) -> PrLane {
    if eq_folded(Some(&pr.state), "merged") {
        return PrLane::Merged;
    }
    if eq_folded(Some(&pr.state), "closed") {
        return PrLane::Closed;
    }
    let f = PrFacts::of(pr);
    let fixable = f.checks_failing
        || f.changes_requested
        || f.conflicting
        || (f.behind && !f.merge_queued)
        || f.merge_queue_unmergeable;
    let held = f.review_required || f.checks_pending || f.blocked || f.merge_queued;
    if s.is_pr_authored_by_other_user_in_env(env_id, pr) {
        if pr.viewer_review_requested {
            PrLane::ReviewQueue
        } else if pr.is_draft {
            PrLane::Draft
        } else if f.changes_requested || (f.approved && (fixable || held)) {
            PrLane::Waiting
        } else if fixable || f.review_required {
            PrLane::ReviewQueue
        } else if held {
            PrLane::Waiting
        } else {
            PrLane::ReadyToMerge
        }
    } else if fixable {
        PrLane::FixAndShip
    } else if pr.is_draft {
        PrLane::Draft
    } else if held {
        PrLane::Waiting
    } else {
        PrLane::ReadyToMerge
    }
}

pub(crate) fn pr_row_key(pr: &PullRequestEntry) -> String {
    format!("pr-row/{}-{}", pr.repository, pr.number)
}

pub(crate) fn search_terms(s: &AppState) -> Vec<String> {
    s.pr_search_query
        .text
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect()
}

fn pr_matches_filters_in_env(s: &AppState, env_id: &str, pr: &PullRequestEntry, terms: &[String]) -> bool {
    if s.has_tracked_pr_projects_in_env(env_id) && !s.resolved_pr_project_in_env(env_id, pr).2 {
        return false;
    }
    let by_other = s.is_pr_authored_by_other_user_in_env(env_id, pr);
    match s.pr_filter_author {
        PrAuthorFilter::All => {}
        PrAuthorFilter::Mine if by_other => return false,
        PrAuthorFilter::Reviewing if !pr.viewer_review_requested => return false,
        PrAuthorFilter::Others if !by_other => return false,
        _ => {}
    }
    match s.pr_filter_status {
        PrStatusFilter::Any => {}
        PrStatusFilter::NeedsFixing => {
            if classify_pr_lane_in_env(s, env_id, pr) != PrLane::FixAndShip {
                return false;
            }
        }
        PrStatusFilter::ChecksFailing => {
            if !PrFacts::of(pr).checks_failing {
                return false;
            }
        }
        PrStatusFilter::Conflicts => {
            let f = PrFacts::of(pr);
            if !(f.conflicting || f.behind) {
                return false;
            }
        }
        PrStatusFilter::Approved => {
            let f = PrFacts::of(pr);
            if !(f.approved || classify_pr_lane_in_env(s, env_id, pr) == PrLane::ReadyToMerge) {
                return false;
            }
        }
        PrStatusFilter::Drafts => {
            if !pr.is_draft {
                return false;
            }
        }
    }
    pr_matches_query_in_env(s, env_id, pr, terms)
}

/// The pull requests the server, author, status, and search filters leave (before project scoping).
/// When `r3` is tracking workspace projects in an environment, PRs from untracked external repos
/// (e.g. from an umbrella/catch-all folder) are excluded so the PR queue and `"All projects"` only
/// reflect tracked projects.
fn found_env_prs(s: &AppState) -> Vec<EnvPr<'_>> {
    let terms = search_terms(s);
    s.all_env_prs()
        .into_iter()
        .filter(|item| pr_matches_filters_in_env(s, item.env_id, item.pr, &terms))
        .collect()
}

/// The pull requests the server, project, author, status, and search filters leave, once each.
fn shown_env_prs(s: &AppState) -> Vec<EnvPr<'_>> {
    let mut seen: HashSet<String> = HashSet::new();
    found_env_prs(s)
        .into_iter()
        .filter(|item| {
            if !s.pr_filter_project_ids.is_empty() {
                let (fkey, _, _) = s.resolved_pr_project_in_env(item.env_id, item.pr);
                if !s.matches_pr_project_filter(item.env_id, &fkey) {
                    return false;
                }
            }
            seen.insert(item.pr.key().to_ascii_lowercase())
        })
        .collect()
}

/// Whether the pull request belongs in the queue, and not under "Done".
fn is_queued_in_env(s: &AppState, env_id: &str, pr: &PullRequestEntry) -> bool {
    !matches!(classify_pr_lane_in_env(s, env_id, pr), PrLane::Merged | PrLane::Closed)
}

/// How a section of open pull requests is headed in the PR list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrSectionKind {
    Lane(PrLane),
    Project { id: String, title: String },
    Flat,
}

/// Stable, stack-preserving comparator for a slice of pull requests.
///
/// - When `by_updated` is `false` (default for `Status`, `Project`, `Newest`): anchors each PR (or
///   PR stack, keeping stack layers contiguous in base-to-tip order) by its immutable `created_at`
///   timestamp (falling back to `#number DESC` when `prefer_number_fallback` is true, or preserving
///   existing order if neither PR carries `created_at`). Volatile CI/comment `updated_at` ticks
///   never shuffle rows.
/// - When `by_updated` is `true`: sorts by `updated_at DESC`, tie-broken by `#number DESC`,
///   `repository ASC`.
fn sort_pr_slice(prs: &mut Vec<EnvPr<'_>>, by_updated: bool, prefer_number_fallback: bool) {
    if prs.len() < 2 {
        return;
    }
    if by_updated {
        prs.sort_by(|a, b| {
            b.pr.updated_at
                .cmp(&a.pr.updated_at)
                .then_with(|| b.pr.number.cmp(&a.pr.number))
                .then_with(|| a.pr.repository.cmp(&b.pr.repository))
        });
        return;
    }
    // Preserve input order when no entry has an immutable creation timestamp and caller did not
    // request numeric fallback (e.g. minimal test fixtures without `created_at`).
    if !prefer_number_fallback && prs.iter().all(|item| item.pr.created_at.is_empty()) {
        return;
    }

    // Group stack siblings together at their stack's newest immutable creation anchor so stacked
    // PRs stay adjacent in base-to-tip order (`position ASC`).
    let stack_key = |pr: &PullRequestEntry| -> Option<(String, u64)> {
        let st = pr.stack.as_ref()?;
        (st.number > 0 && st.size > 1).then(|| (pr.repository.to_ascii_lowercase(), st.number))
    };
    let mut stack_anchor: HashMap<(String, u64), (&str, u64)> = HashMap::new();
    for item in prs.iter() {
        let pr = item.pr;
        if let Some(sk) = stack_key(pr) {
            let entry = stack_anchor
                .entry(sk)
                .or_insert((pr.created_at.as_str(), pr.number));
            if pr.created_at.as_str() > entry.0
                || (pr.created_at.as_str() == entry.0 && pr.number > entry.1)
            {
                *entry = (pr.created_at.as_str(), pr.number);
            }
        }
    }

    // Pure total-order sort key so `sort_by_cached_key` computes lowercased repo once per PR.
    prs.sort_by_cached_key(|item| {
        let pr = item.pr;
        let repo_lower = pr.repository.to_ascii_lowercase();
        let sk = stack_key(pr);
        let (anchor_created, anchor_num) = sk
            .as_ref()
            .and_then(|key| stack_anchor.get(key).copied())
            .unwrap_or((pr.created_at.as_str(), pr.number));
        let has_created = !anchor_created.is_empty();
        let stack_id = sk.map(|(_, num)| num);
        let stack_pos = if stack_id.is_some() {
            pr.stack.as_ref().map_or(0, |s| s.position)
        } else {
            0
        };
        (
            std::cmp::Reverse(has_created),
            std::cmp::Reverse(anchor_created),
            std::cmp::Reverse(anchor_num),
            repo_lower,
            stack_id,
            stack_pos,
            std::cmp::Reverse(pr.number),
        )
    });
}

/// Open pull requests grouped & ordered according to `s.pr_sort_order`, paired with owning env IDs.
pub(crate) fn open_env_pr_sections(s: &AppState) -> Vec<(PrSectionKind, Vec<EnvPr<'_>>)> {
    let open: Vec<EnvPr<'_>> = shown_env_prs(s)
        .into_iter()
        .filter(|item| is_queued_in_env(s, item.env_id, item.pr))
        .collect();
    if open.is_empty() {
        return Vec::new();
    }
    match s.pr_sort_order {
        PrSortOrder::Status => {
            let mut lanes: Vec<(PrLane, Vec<EnvPr<'_>>)> =
                PrLane::OPEN.into_iter().map(|lane| (lane, Vec::new())).collect();
            for item in open {
                let lane = classify_pr_lane_in_env(s, item.env_id, item.pr);
                if let Some((_, prs)) = lanes.iter_mut().find(|(l, _)| *l == lane) {
                    prs.push(item);
                }
            }
            lanes
                .into_iter()
                .filter_map(|(lane, mut prs)| {
                    if prs.is_empty() {
                        return None;
                    }
                    sort_pr_slice(&mut prs, false, false);
                    Some((PrSectionKind::Lane(lane), prs))
                })
                .collect()
        }
        PrSortOrder::Project => {
            let mut groups: Vec<(String, String, Vec<EnvPr<'_>>)> = Vec::new();
            for item in open {
                let (pid, title, _) = s.resolved_pr_project_in_env(item.env_id, item.pr);
                let gkey = s.pr_project_filter_key(item.env_id, &pid);
                if let Some((_, _, prs)) = groups.iter_mut().find(|(k, _, _)| *k == gkey) {
                    prs.push(item);
                } else {
                    groups.push((gkey, title, vec![item]));
                }
            }
            groups.sort_by_key(|a| a.1.to_ascii_lowercase());
            groups
                .into_iter()
                .map(|(id, title, mut prs)| {
                    // Within a single project, PR numbers are monotonically immutable so sorting
                    // by `#number DESC` (with stacks grouped) never jumps on CI/review changes.
                    sort_pr_slice(&mut prs, false, true);
                    (PrSectionKind::Project { id, title }, prs)
                })
                .collect()
        }
        PrSortOrder::Newest => {
            let mut prs = open;
            sort_pr_slice(&mut prs, false, true);
            vec![(PrSectionKind::Flat, prs)]
        }
        PrSortOrder::Updated => {
            let mut prs = open;
            sort_pr_slice(&mut prs, true, true);
            vec![(PrSectionKind::Flat, prs)]
        }
    }
}

/// Open pull requests grouped & ordered according to `s.pr_sort_order`.
pub(crate) fn open_pr_sections(s: &AppState) -> Vec<(PrSectionKind, Vec<&PullRequestEntry>)> {
    open_env_pr_sections(s)
        .into_iter()
        .map(|(kind, items)| (kind, items.into_iter().map(|i| i.pr).collect()))
        .collect()
}

pub(crate) fn done_env_prs(s: &AppState) -> Vec<EnvPr<'_>> {
    shown_env_prs(s)
        .into_iter()
        .filter(|item| !is_queued_in_env(s, item.env_id, item.pr))
        .collect()
}

#[allow(dead_code)]
pub(crate) fn done_prs(s: &AppState) -> Vec<&PullRequestEntry> {
    done_env_prs(s).into_iter().map(|i| i.pr).collect()
}

/// A search looks through finished pull requests too, so its matches always show.
pub(crate) fn pr_done_shown(s: &AppState) -> bool {
    s.pr_done_open || !s.pr_search_query.text.trim().is_empty()
}

#[allow(dead_code)]
pub(crate) fn project_filter_key(project_id: &str, fallback_repo: &str) -> String {
    if !project_id.trim().is_empty() {
        project_id.to_owned()
    } else {
        format!("repo:{fallback_repo}")
    }
}

/// Projects to filter by across all participating live environments, each with how many rows of
/// the list picking it shows. Duplicate titles across servers are distinguished as
/// `Title · Server` (matching Electron's `pullRequestFilterProjects`).
pub(crate) fn collect_pr_projects(s: &AppState) -> Vec<(String, String, usize)> {
    let mut env_ids: Vec<(String, String)> = Vec::new();
    let focused_id = s.environment.environment_id.clone();
    if s.pr_filter_env_id
        .as_deref()
        .is_none_or(|eid| s.is_focused_env(Some(eid)))
    {
        env_ids.push((focused_id.clone(), s.pr_env_label(&focused_id)));
    }
    let mut pooled: Vec<(String, String)> = s
        .other_servers
        .list()
        .iter()
        .filter(|o| {
            o.reach == crate::app::Reach::Live
                && s.pr_filter_env_id
                    .as_deref()
                    .is_none_or(|eid| eid == o.id)
        })
        .map(|o| (o.id.clone(), o.label.clone()))
        .collect();
    pooled.sort_by(|a, b| {
        a.1.to_ascii_lowercase()
            .cmp(&b.1.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    env_ids.extend(pooled);

    // Collect `(filter_key, env_id, env_label, raw_title, count)` per tracked project.
    let mut raw_entries: Vec<(String, String, String, String, usize)> = Vec::new();
    for (eid, env_label) in &env_ids {
        for p in s.projects_for_env(Some(eid.as_str())) {
            if p.archived_at.is_none()
                && !s.is_umbrella_or_scratch_project_in_env(eid, p)
                && (s.pr_issues_subtab != 0 || !s.is_pr_catch_all_project_id_in_env(eid, &p.id))
            {
                let fkey = s.pr_project_filter_key(eid, &p.id);
                raw_entries.push((
                    fkey,
                    eid.clone(),
                    env_label.clone(),
                    p.title.clone(),
                    0usize,
                ));
            }
        }
    }

    // Disambiguate identical project titles across distinct environments (`Title · Server`).
    let mut title_counts: HashMap<String, usize> = HashMap::new();
    for (_, _, _, title, _) in &raw_entries {
        *title_counts.entry(title.to_ascii_lowercase()).or_insert(0) += 1;
    }
    let mut entries: Vec<(String, String, usize)> = raw_entries
        .into_iter()
        .map(|(fkey, _, env_label, title, count)| {
            let dup = title_counts
                .get(&title.to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let label = if dup && !env_label.trim().is_empty() {
                format!("{title} · {env_label}")
            } else {
                title
            };
            (fkey, label, count)
        })
        .collect();

    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut bump = |key: String, (list, item): (&str, String), counts: bool| {
        let counts = counts && seen.insert((key.clone(), list.to_ascii_lowercase(), item));
        if let Some(slot) = entries.iter_mut().find(|(k, _, _)| *k == key) {
            slot.2 += usize::from(counts);
        }
    };

    if s.pr_issues_subtab == 0 {
        for item in found_env_prs(s) {
            let (raw_key, _, _) = s.resolved_pr_project_in_env(item.env_id, item.pr);
            let fkey = s.pr_project_filter_key(item.env_id, &raw_key);
            bump(
                fkey,
                (&item.pr.host, item.pr.key().to_ascii_lowercase()),
                is_queued_in_env(s, item.env_id, item.pr),
            );
        }
    } else {
        for item in found_env_issues(s) {
            let (raw_key, _) = s.resolved_issue_project_in_env(item.env_id, item.issue);
            let fkey = s.pr_project_filter_key(item.env_id, &raw_key);
            let id = crate::app::issue_identity(item.issue);
            bump(
                fkey,
                (&item.issue.host, format!("{}|{}|{}", id.0, id.2, id.3)),
                true,
            );
        }
    }

    entries.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
    });
    entries
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrSmartAction {
    pub label: &'static str,
    pub hint: &'static str,
    pub prompt: String,
}

pub(crate) fn resolve_pr_smart_action(
    pr: &PullRequestEntry,
    is_linked: bool,
    authored_by_other: bool,
) -> Option<PrSmartAction> {
    if !pr.state.eq_ignore_ascii_case("open") {
        return None;
    }
    let repo_ref = if pr.repository.is_empty() {
        format!("PR #{}", pr.number)
    } else {
        format!("PR #{} ({})", pr.number, pr.repository)
    };
    let url_part = if pr.url.is_empty() {
        String::new()
    } else {
        format!(" ({})", pr.url)
    };
    let branch_info = if !pr.head_branch.is_empty() && !pr.base_branch.is_empty() {
        format!("branch `{}` onto `{}`", pr.head_branch, pr.base_branch)
    } else if !pr.head_branch.is_empty() {
        format!("branch `{}`", pr.head_branch)
    } else {
        "its base branch".to_owned()
    };

    // A PR authored by another user is always a code review task — never ask the agent to
    // rebase or push commits onto someone else's branch, even on follow-up review rounds.
    if authored_by_other {
        let author_part = pr
            .author
            .as_ref()
            .map(|a| format!(" by @{}", a.login))
            .unwrap_or_default();
        let prompt = if is_linked {
            format!(
                "Re-review {repo_ref}{url_part}{author_part}: check what changed since the last review, verify previous feedback was addressed, post comments for any remaining actionable issues, and submit your review on GitHub."
            )
        } else {
            format!(
                "Review {repo_ref}{url_part}{author_part} (`{}` -> `{}`): inspect the diff, check for bugs, edge cases, and performance regressions, post comments for any actionable feedback, and submit your review on GitHub.",
                pr.head_branch, pr.base_branch
            )
        };
        return Some(PrSmartAction {
            label: if is_linked { "Re-review" } else { "Review PR" },
            hint: if is_linked {
                "re-review latest changes and post review on GitHub"
            } else {
                "review PR diff and post comments on GitHub"
            },
            prompt,
        });
    }

    let facts = PrFacts::of(pr);
    let (conflicting, behind) = (facts.conflicting, facts.behind);
    let needs_rebase = conflicting || behind;
    let checks_bad = facts.checks_failing;
    let changes_requested = facts.changes_requested;

    if !(needs_rebase || checks_bad || changes_requested) {
        return None;
    }

    let base_target = if !pr.base_branch.is_empty() {
        format!("`{}`", pr.base_branch)
    } else {
        "the base branch".to_owned()
    };

    let (label, hint) = match (conflicting, behind, checks_bad, changes_requested) {
        (true, _, false, false) => (
            "Resolve conflicts",
            "rebase and resolve merge conflicts",
        ),
        (true, _, _, _) | (false, true, true, _) | (false, true, _, true) => (
            "Rebase & fix",
            "rebase and resolve blockers",
        ),
        (false, true, false, false) => ("Rebase", "rebase onto latest base branch"),
        (false, false, true, true) => ("Fix CI & review", "fix failing CI and review comments"),
        (false, false, true, false) => ("Fix CI", "investigate and fix failing CI checks"),
        (false, false, false, true) => (
            "Address feedback",
            "address requested changes and review comments",
        ),
        (false, false, false, false) => unreachable!(),
    };

    // Reusing an existing PR thread skips cold-start checkout/setup boilerplate and asks only for
    // the concrete current blockers.
    let prompt = if is_linked {
        let mut delta: Vec<String> = Vec::new();
        if conflicting {
            delta.push(format!(
                "rebase onto {base_target} and resolve the merge conflicts"
            ));
        } else if behind {
            delta.push(format!("rebase onto the latest {base_target}"));
        }
        if changes_requested {
            delta.push("address all requested changes and review comments".to_owned());
        }
        if checks_bad {
            delta.push("investigate and fix the failing CI checks".to_owned());
        }
        if changes_requested {
            delta.push(
                "verify build and tests pass locally, push the updated branch, reply to resolved comments, and re-request review"
                    .to_owned(),
            );
        } else {
            delta.push("verify build and tests pass locally and push the updated branch".to_owned());
        }
        format!("Follow up on {repo_ref}: {}.", delta.join(", "))
    } else {
        let checkout_step = if !pr.head_branch.is_empty() {
            format!("check out branch `{}` in this worktree", pr.head_branch)
        } else {
            format!("check out PR #{} in this worktree", pr.number)
        };
        let mut steps: Vec<String> = vec![checkout_step];
        if conflicting {
            steps.push(format!(
                "rebase onto {base_target} and resolve any merge conflicts cleanly"
            ));
        } else if behind {
            steps.push(format!("rebase onto the latest {base_target}"));
        }
        if changes_requested {
            steps.push("address all requested changes and review comments".to_owned());
        } else {
            steps.push(
                "check for and address any PR review feedback or unresolved comments if present"
                    .to_owned(),
            );
        }
        if checks_bad {
            steps.push("investigate and fix all failing CI checks".to_owned());
        } else {
            steps.push("fix any failing CI checks if present".to_owned());
        }
        if !needs_rebase {
            steps.push(format!("rebase onto {base_target} if behind or conflicting"));
        }
        if changes_requested {
            steps.push(
                "verify build and tests pass locally, push the updated branch, reply to resolved review comments, and re-request review from the reviewers who requested changes"
                    .to_owned(),
            );
        } else {
            steps.push(
                "verify build and tests pass locally, push the updated branch, and re-request review if changes were previously requested"
                    .to_owned(),
            );
        }
        format!(
            "Work on {repo_ref}{url_part} ({branch_info}): {}.",
            steps.join(", ")
        )
    };

    Some(PrSmartAction {
        label,
        hint,
        prompt,
    })
}

fn pr_matches_query_in_env(
    s: &AppState,
    env_id: &str,
    pr: &PullRequestEntry,
    terms: &[String],
) -> bool {
    if terms.is_empty() {
        return true;
    }
    let author = pr
        .author
        .as_ref()
        .map(|a| a.login.to_ascii_lowercase())
        .unwrap_or_default();
    let repo_l = pr.repository.to_ascii_lowercase();
    let project_l = s.resolved_pr_project_in_env(env_id, pr).1.to_ascii_lowercase();
    let head_l = pr.head_branch.to_ascii_lowercase();
    let base_l = pr.base_branch.to_ascii_lowercase();
    let state_l = folded(Some(&pr.state));
    let label_names: Vec<String> = pr
        .labels
        .iter()
        .map(|l| l.name.to_ascii_lowercase())
        .collect();
    let labels = label_names.join(" ");
    let facts = PrFacts::of(pr);
    let hay = format!(
        "#{} {} {} {} {} {} {} {} {} {}",
        pr.number,
        pr.number,
        pr.title.to_ascii_lowercase(),
        repo_l,
        project_l,
        head_l,
        base_l,
        author,
        state_l,
        labels,
    );
    terms.iter().all(|term| {
        if let Some(val) = term.strip_prefix("author:").or_else(|| term.strip_prefix('@')) {
            return val.is_empty() || author.contains(val);
        }
        if let Some(val) = term.strip_prefix("label:") {
            return val.is_empty() || label_names.iter().any(|l| l.contains(val));
        }
        if let Some(val) = term
            .strip_prefix("repo:")
            .or_else(|| term.strip_prefix("project:"))
        {
            return val.is_empty() || repo_l.contains(val) || project_l.contains(val);
        }
        if let Some(val) = term.strip_prefix("branch:") {
            return val.is_empty() || head_l.contains(val) || base_l.contains(val);
        }
        if let Some(val) = term.strip_prefix("-is:") {
            return match val {
                "draft" => !pr.is_draft,
                "open" => state_l != "open",
                "merged" => state_l != "merged",
                "closed" => state_l != "closed",
                "failing" | "failed" => !facts.checks_failing,
                "approved" => !facts.approved,
                "conflict" | "conflicts" => !facts.conflicting,
                _ => true,
            };
        }
        if let Some(val) = term.strip_prefix("is:") {
            return match val {
                "draft" => pr.is_draft,
                "open" => state_l == "open",
                "merged" => state_l == "merged",
                "closed" => state_l == "closed",
                "failing" | "failed" => facts.checks_failing,
                "passing" | "passed" => facts.checks_passing,
                "pending" => facts.checks_pending,
                "approved" | "ready" => {
                    facts.approved || classify_pr_lane_in_env(s, env_id, pr) == PrLane::ReadyToMerge
                }
                "changes" => facts.changes_requested,
                "conflict" | "conflicts" => facts.conflicting,
                "behind" => facts.behind,
                "mine" => !s.is_pr_authored_by_other_user_in_env(env_id, pr),
                "review" | "reviewing" => s.is_pr_authored_by_other_user_in_env(env_id, pr),
                _ => hay.contains(term.as_str()),
            };
        }
        hay.contains(term.as_str())
    })
}

pub(crate) fn make_resolved_pr_link(pr: &PullRequestEntry) -> crate::protocol::ResolvedThreadPr {
    crate::protocol::ResolvedThreadPr {
        project_id: pr.project_id.clone(),
        host: (!pr.host.is_empty()).then(|| pr.host.clone()),
        repository: pr.repository.clone(),
        number: pr.number,
        url: pr.url.clone(),
        state: Some(pr.state.clone()),
        is_draft: pr.is_draft,
        title: Some(pr.title.clone()),
        head_branch: Some(pr.head_branch.clone()),
        base_branch: Some(pr.base_branch.clone()),
        checks_state: pr.checks_state.clone(),
        review_decision: pr.review_decision.clone(),
        mergeability: (!pr.mergeability.is_empty()).then(|| pr.mergeability.clone()),
        rebase_required: pr.rebase_required,
        additions: Some(pr.additions as usize),
        deletions: Some(pr.deletions as usize),
    }
}

/// Formats a scannable sidebar thread title for PR quick actions so review/fix forks stay
/// distinguishable at a glance (and aren't overwritten by generic auto-generated titles).
pub(crate) fn pr_quick_action_thread_title(
    action_label: Option<&str>,
    pr_number: u64,
    pr_title: &str,
) -> String {
    let trimmed = pr_title.trim();
    match action_label {
        Some("Fix review" | "Address feedback") => {
            if trimmed.is_empty() {
                format!("Fix review #{pr_number}")
            } else {
                format!("Fix review {trimmed}")
            }
        }
        Some("Review PR" | "Re-review") => {
            if trimmed.is_empty() {
                format!("Review #{pr_number}")
            } else {
                format!("Review {trimmed}")
            }
        }
        Some(lbl @ ("Rebase & fix" | "Resolve conflicts" | "Quick fix" | "Fix CI" | "Fix CI & review" | "Rebase")) => {
            if trimmed.is_empty() {
                format!("{lbl} #{pr_number}")
            } else {
                format!("{lbl} {trimmed}")
            }
        }
        _ => {
            if trimmed.is_empty() {
                format!("PR #{pr_number}")
            } else {
                format!("PR #{pr_number}: {trimmed}")
            }
        }
    }
}

pub(crate) fn issue_row_key(issue: &IssueEntry) -> String {
    format!("issue-row/{}-{}", issue.scope, issue.key)
}

pub(crate) fn issue_matches_query(issue: &IssueEntry, project_l: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let scope_l = issue.scope.to_ascii_lowercase();
    let tracker_l = issue.tracker.to_ascii_lowercase();
    let state_cat_l = issue.state.category.to_ascii_lowercase();
    let state_name_l = issue.state.name.to_ascii_lowercase();
    let label_names: Vec<String> = issue
        .labels
        .iter()
        .map(|l| l.name.to_ascii_lowercase())
        .collect();
    let hay = format!(
        "{} {} {} {} {} {} {}",
        issue.display_key.to_ascii_lowercase(),
        issue.title.to_ascii_lowercase(),
        scope_l,
        project_l,
        tracker_l,
        state_name_l,
        label_names.join(" "),
    );
    terms.iter().all(|t| {
        if let Some(val) = t.strip_prefix("label:") {
            return val.is_empty() || label_names.iter().any(|l| l.contains(val));
        }
        if let Some(val) = t
            .strip_prefix("repo:")
            .or_else(|| t.strip_prefix("project:"))
        {
            return val.is_empty() || scope_l.contains(val) || project_l.contains(val);
        }
        if let Some(val) = t.strip_prefix("tracker:") {
            return val.is_empty() || tracker_l.contains(val);
        }
        if let Some(val) = t.strip_prefix("is:") {
            return match val {
                "open" => state_cat_l != "closed",
                "closed" => state_cat_l == "closed",
                _ => hay.contains(t.as_str()),
            };
        }
        hay.contains(t.as_str())
    })
}

pub(crate) fn is_closed(issue: &IssueEntry) -> bool {
    issue.state.category.eq_ignore_ascii_case("closed")
}

fn issue_matches_filters_in_env(
    s: &AppState,
    env_id: &str,
    issue: &IssueEntry,
    terms: &[String],
) -> bool {
    let tracked_only = s
        .projects_for_env(Some(env_id))
        .iter()
        .any(|p| p.archived_at.is_none() && !s.is_umbrella_or_scratch_project_in_env(env_id, p));
    let (key, label) = s.resolved_issue_project_in_env(env_id, issue);
    if tracked_only
        && (key.starts_with("repo:")
            || !s.project_for_in_env(Some(env_id), &key).is_some_and(|p| {
                p.archived_at.is_none() && !s.is_umbrella_or_scratch_project_in_env(env_id, p)
            }))
    {
        return false;
    }
    let project_l = label.to_ascii_lowercase();
    issue_matches_query(issue, &project_l, terms)
        && match s.pr_filter_state.as_str() {
            "open" => !is_closed(issue),
            "closed" => is_closed(issue),
            _ => true,
        }
}

/// The issues that the server, search, and Open/Closed buttons leave across participating
/// environments.
fn found_env_issues(s: &AppState) -> Vec<EnvIssue<'_>> {
    let terms = search_terms(s);
    s.all_env_issues()
        .into_iter()
        .filter(|item| issue_matches_filters_in_env(s, item.env_id, item.issue, &terms))
        .collect()
}

pub(crate) fn shown_env_issues(s: &AppState) -> Vec<EnvIssue<'_>> {
    let mut seen: HashSet<(String, String, String, String)> = HashSet::new();
    let mut out: Vec<EnvIssue<'_>> = found_env_issues(s)
        .into_iter()
        .filter(|item| {
            let (fkey, _) = s.resolved_issue_project_in_env(item.env_id, item.issue);
            s.matches_pr_project_filter(item.env_id, &fkey)
                && seen.insert(crate::app::issue_identity(item.issue))
        })
        .collect();
    out.sort_by(|a, b| b.issue.updated_at.cmp(&a.issue.updated_at));
    out
}

#[allow(dead_code)]
pub(crate) fn shown_issues(s: &AppState) -> Vec<&IssueEntry> {
    shown_env_issues(s).into_iter().map(|i| i.issue).collect()
}

/// The page's tabs, search and project filter. Pull requests and issues share it, so nothing
/// moves when switching between them.
pub(crate) fn page_head(s: &AppState, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let tab = |idx: usize, key: &'static str, label: &'static str, count: usize| {
        pr_tab_button(key, label, Some(count), s.pr_issues_subtab == idx, false, k)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.set_pr_issues_subtab(idx);
                s.apply_pending_layout_effects(tx);
            })
    };
    let open_prs = shown_env_prs(s)
        .into_iter()
        .filter(|item| is_queued_in_env(s, item.env_id, item.pr))
        .count();
    let tabs = col()
        .w_full()
        .child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(tab(0, "pr-subtab-prs", "Pull requests", open_prs))
                .child(tab(1, "pr-subtab-issues", "Issues", shown_env_issues(s).len()))
                .child(el().grow(1.0))
                .child(refresh_icon_button(
                    "pr-page/refresh",
                    "Refresh",
                    "Refreshing…",
                    s.is_pr_page_refreshing(),
                    |s: &mut AppState| {
                        s.refresh_pr_page();
                        if s.pr_issues_subtab == 1 {
                            s.refresh_open_issue();
                        }
                    },
                    k,
                )),
        )
        .child(h_hairline(k));

    let mut search = row()
        .key("pr-search-box")
        .h(CONTROL_H_MD)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.md)
        .center_y()
        .fill(if dark { c.bg_base } else { c.layer_01 })
        .border(
            1.0,
            if s.pr_search_query.focused { c.border_focus } else { c.border_weak },
        )
        .child(icon(&ICON_SEARCH, 12.5).color(c.text_faint))
        .child(
            TextInput::new(&s.pr_search_query)
                .plain()
                .width(None)
                .placeholder("Search #num, author:, label:…")
                .on_edit(|s: &mut AppState| &mut s.pr_search_query)
                .build(k)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .key("pr-search-input"),
        );
    if !s.pr_search_query.text.is_empty() {
        search = search.child(
            close_icon_btn(20.0, "Clear search", k)
                .key("pr-search-clear")
                .tab_stop(k)
                .on_press(|s: &mut AppState| s.pr_search_query = TextEdit::new("")),
        );
    }
    let active_filter_count = s.active_pr_filter_count();
    let projects = collect_pr_projects(s);
    let selected_project_names: Vec<&str> = projects
        .iter()
        .filter(|(key, _, _)| s.pr_filter_project_ids.contains(key))
        .map(|(_, label, _)| label.as_str())
        .collect();
    let filter_btn_label = if active_filter_count > 0 {
        format!("Filters ({active_filter_count})")
    } else {
        "Filters".to_owned()
    };
    let filter_active = active_filter_count > 0 || s.pr_project_menu_open;
    let filter = row()
        .key("pr-proj-dropdown-btn")
        .role("button")
        .tab_stop(k)
        .label("Filter by project or status")
        .h(CONTROL_H_MD)
        .px(9.0)
        .gap(5.0)
        .radius(k.radius.md)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if filter_active {
            c.layer_02
        } else if dark {
            c.bg_base
        } else {
            c.layer_01
        })
        .hover_fill(c.layer_02)
        .border(
            1.0,
            if filter_active { c.border_base } else { c.border_weak },
        )
        .on_press(|s: &mut AppState| s.toggle_pr_project_menu())
        .child(
            text(filter_btn_label)
                .font(if active_filter_count > 0 {
                    meta_medium_font(k)
                } else {
                    meta_font(k)
                })
                .color(if active_filter_count > 0 {
                    c.text_strong
                } else {
                    c.text_muted
                }),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.text_faint));

    let project_chip_label = match selected_project_names.as_slice() {
        [] => "All projects".to_owned(),
        [one] => (*one).to_owned(),
        many => format!("{} projects", many.len()),
    };
    let proj_filtered = !s.pr_filter_project_ids.is_empty();
    let project_chip = row()
        .key("pr-proj-chip-btn")
        .role("button")
        .tab_stop(k)
        .label("Filter by project")
        .h(CONTROL_H_SM)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.sm)
        .center_y()
        .shrink()
        .min_w(0.0)
        .cursor(Cursor::Pointer)
        .fill(if proj_filtered || s.pr_project_menu_open {
            c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.layer_02)
        .border(
            1.0,
            if proj_filtered { c.border_base } else { c.border_muted },
        )
        .on_press(|s: &mut AppState| s.toggle_pr_project_menu())
        .child(icon(&ICON_FOLDER, 11.5).color(if proj_filtered {
            c.text_accent
        } else {
            c.text_muted
        }))
        .child(
            text(project_chip_label)
                .shrink()
                .min_w(0.0)
                .font(if proj_filtered {
                    meta_medium_font(k)
                } else {
                    meta_font(k)
                })
                .color(if proj_filtered {
                    c.text_strong
                } else {
                    c.text_muted
                })
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 10.0).color(c.text_faint));

    let mut quick_bar = row()
        .key("pr-quick-filter-bar")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(project_chip)
        .child(el().grow(1.0));

    if s.pr_issues_subtab == 0 {
        let author_pill = |filter: PrAuthorFilter, key: &'static str| {
            let on = s.pr_filter_author == filter;
            let active_fill = if dark { c.layer_02 } else { c.layer_01 };
            let mut seg = row()
                .key(key)
                .role("button")
                .tab_stop(k)
                .label(format!("Filter PRs: {}", filter.label()))
                .h(20.0)
                .px(6.5)
                .radius(k.radius.xs)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if on { active_fill } else { Color::TRANSPARENT })
                .hover_fill(if on { active_fill } else { c.hover })
                .on_press(move |s: &mut AppState| s.set_pr_filter_author(filter))
                .child(
                    text(filter.label())
                        .font(if on { meta_medium_font(k) } else { meta_font(k) })
                        .color(if on { c.text_strong } else { c.text_muted }),
                );
            if on && !dark {
                seg = elevate_raised(seg, k);
            }
            seg
        };
        quick_bar = quick_bar.child(
            row()
                .h(CONTROL_H_SM)
                .px(2.0)
                .py(1.0)
                .gap(1.0)
                .radius(k.radius.sm)
                .center_y()
                .fill(if dark { c.bg_base } else { c.layer_02 })
                .border(1.0, c.border_muted)
                .shrink_by(0.0)
                .child(author_pill(PrAuthorFilter::All, "pr-author-filter/all"))
                .child(author_pill(PrAuthorFilter::Mine, "pr-author-filter/mine"))
                .child(author_pill(PrAuthorFilter::Reviewing, "pr-author-filter/review"))
                .child(author_pill(PrAuthorFilter::Others, "pr-author-filter/others")),
        );
    }

    let sort_btn = (s.pr_issues_subtab == 0).then(|| {
        let custom_sort = s.pr_sort_order != PrSortOrder::Status;
        let sort_active = custom_sort || s.pr_sort_menu_open;
        let tip = format!("Order: {}", s.pr_sort_order.label());
        icon_tooltip(
            row()
                .role("button")
                .label(tip.clone())
                .size(CONTROL_H_MD, CONTROL_H_MD)
                .radius(k.radius.md)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .fill(if sort_active {
                    c.layer_02
                } else if dark {
                    c.bg_base
                } else {
                    c.layer_01
                })
                .border(
                    1.0,
                    if sort_active { c.border_base } else { c.border_weak },
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_pr_sort_menu(s, tx);
                })
                .child(icon(&ICON_ARROW_UP_DOWN, 13.0).color(if custom_sort {
                    c.text_accent
                } else {
                    c.text_muted
                })),
            "pr-sort-btn",
            tip,
            None,
            Placement::Bottom,
        )
    });

    let mut head = col()
        .key("prs-header")
        .w(w)
        .px(10.0)
        .pt(10.0)
        .pb(6.0)
        .gap(7.0)
        .child(tabs)
        .child(
            row()
                .w_full()
                .gap(5.0)
                .center_y()
                .child(search)
                .children(sort_btn)
                .child(filter),
        )
        .child(quick_bar);

    if active_filter_count > 0 {
        let mut parts: Vec<String> = Vec::new();
        if let Some(eid) = s.pr_filter_env_id.as_deref() {
            parts.push(s.pr_env_label(eid));
        }
        if !selected_project_names.is_empty() {
            parts.push(selected_project_names.join(", "));
        }
        if s.pr_issues_subtab == 0 {
            if s.pr_filter_author != PrAuthorFilter::All {
                parts.push(s.pr_filter_author.label().to_owned());
            }
            if s.pr_filter_status != PrStatusFilter::Any {
                parts.push(s.pr_filter_status.label().to_owned());
            }
        }
        head = head.child(
            row()
                .w_full()
                .px(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("Filtered: {}", parts.join(" · ")))
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    text("Clear")
                        .key("pr-filter-clear")
                        .role("button")
                        .tab_stop(k)
                        .label("Clear all filters")
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut AppState| s.clear_all_pr_filters())
                        .font(k.ty.small_medium)
                        .color(c.text_accent)
                        .shrink_by(0.0),
                ),
        );
    }
    head
}

fn project_menu(s: &AppState, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let projects = collect_pr_projects(s);
    // One that two projects share counts for both of them, but once here.
    let total_all = if s.pr_issues_subtab == 0 {
        let open: HashSet<_> = found_env_prs(s)
            .into_iter()
            .filter(|item| is_queued_in_env(s, item.env_id, item.pr))
            .map(|item| item.pr.key().to_ascii_lowercase())
            .collect();
        open.len()
    } else {
        let issues: HashSet<_> = found_env_issues(s)
            .into_iter()
            .map(|item| crate::app::issue_identity(item.issue))
            .collect();
        issues.len()
    };
    let menu_row = |key: String,
                    a11y_label: String,
                    label: String,
                    count: usize,
                    active: bool,
                    leading: El| {
        row()
            .key(key)
            .role("button")
            .tab_stop(k)
            .label(a11y_label)
            .w_full()
            .h(28.0)
            .px(8.0)
            .gap(7.0)
            .radius(6.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .child(row().size(14.0, 14.0).center().child(leading))
            .child(
                text(label)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active { k.ty.small_medium } else { k.ty.small })
                    .color(if active { c.text_strong } else { c.text_base })
                    .truncate(),
            )
            .child(num(count.to_string(), meta_font(k), c.text_faint))
    };
    let all_selected = s.pr_filter_project_ids.is_empty();
    let est_menu_h = (projects.len() + 1) as f32 * 30.0 + 4.0;
    let mut menu_list = col()
        .w_full()
        .max_h(320.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if est_menu_h > 320.0 {
        menu_list = menu_list.h(320.0);
    }
    menu_list = menu_list
        .child(
            menu_row(
                "pr-proj-filter-all".to_owned(),
                "All projects".to_owned(),
                "All projects".to_owned(),
                total_all,
                all_selected,
                if all_selected {
                    icon(&ICON_CHECK, 11.5).color(c.info.fg)
                } else {
                    el()
                },
            )
            .on_press(|s: &mut AppState| s.clear_pr_filter_projects()),
        )
        .child(h_hairline(k));

    for (proj_key, proj_label, count) in projects {
        let active = s.pr_filter_project_ids.contains(&proj_key);
        let hue = project_hue(&proj_label);
        let key_click = proj_key.clone();
        menu_list = menu_list.child(
            menu_row(
                format!("pr-proj-filter/{proj_key}"),
                format!("Toggle project {proj_label}"),
                proj_label,
                count,
                active,
                if active {
                    icon(&ICON_CHECK, 11.5).color(c.info.fg)
                } else {
                    el().size(6.0, 6.0)
                        .radius(3.0)
                        .fill(oklch(0.70, 0.14, hue))
                },
            )
            .on_press(move |s: &mut AppState| s.toggle_pr_filter_project(key_click.clone())),
        );
    }

    let mut popover = elevate_floating(
        col()
            .key("pr-proj-dropdown-menu")
            .w(284.0)
            .padding(8.0)
            .gap(6.0)
            .radius(k.radius.lg)
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .on_press(|_: &mut AppState| {}),
        k,
    )
    .child(
            row()
                .w_full()
                .px(4.0)
                .py(2.0)
                .center_y()
                .child(
                    text(if s.pr_issues_subtab == 0 {
                        "Filter pull requests"
                    } else {
                        "Filter by project"
                    })
                    .grow(1.0)
                    .font(k.ty.small_medium)
                    .color(c.text_base),
                )
                .child(
                    row()
                        .key("pr-proj-dropdown-close")
                        .role("button")
                        .tab_stop(k)
                        .label("Done")
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(|s: &mut AppState| s.pr_project_menu_open = false)
                        .child(text("Done").font(k.ty.small_medium).color(c.info.fg)),
                ),
        );

    if s.pr_issues_subtab == 0 {
        let mut status_row_1 = row().w_full().gap(4.0);
        let mut status_row_2 = row().w_full().gap(4.0);
        for (idx, st) in PrStatusFilter::ALL.into_iter().enumerate() {
            let on = s.pr_filter_status == st;
            let pill = row()
                .key(format!("pr-status-filter/{}", st.key()))
                .role("button")
                .tab_stop(k)
                .label(format!("Filter by status: {}", st.label()))
                .grow(1.0)
                .h(26.0)
                .px(6.0)
                .radius(6.0)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if on { c.layer_02 } else { Color::TRANSPARENT })
                .border(1.0, if on { c.border_strong } else { c.border_weak })
                .on_press(move |s: &mut AppState| s.set_pr_filter_status(st))
                .child(
                    text(st.label())
                        .font(if on { k.ty.small_medium } else { k.ty.small })
                        .color(if on { c.text_strong } else { c.text_muted })
                        .truncate(),
                );
            if idx < 3 {
                status_row_1 = status_row_1.child(pill);
            } else {
                status_row_2 = status_row_2.child(pill);
            }
        }
        popover = popover
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        text("Status")
                            .px(4.0)
                            .font(k.ty.small)
                            .color(c.text_faint),
                    )
                    .child(status_row_1)
                    .child(status_row_2),
            )
            .child(h_hairline(k));
    }

    // Server filter inside Filters (matching Electron's `PullRequestListFilters` `All servers`
    // submenu): shown whenever >1 live environment is connected or a server filter is active.
    let mut live_envs = s.pr_filter_environments();
    if let Some(selected_eid) = s.pr_filter_env_id.as_deref()
        && !live_envs.iter().any(|(id, _)| id == selected_eid)
    {
        live_envs.push((selected_eid.to_owned(), s.pr_env_label(selected_eid)));
    }
    if live_envs.len() > 1 || s.pr_filter_env_id.is_some() {
        let terms = search_terms(s);
        let (all_servers_count, per_env_counts): (usize, HashMap<String, usize>) =
            if s.pr_issues_subtab == 0 {
                let mut all_seen: HashSet<String> = HashSet::new();
                let mut per_seen: HashMap<String, HashSet<String>> = HashMap::new();
                for item in s.all_live_env_prs() {
                    if pr_matches_filters_in_env(s, item.env_id, item.pr, &terms)
                        && is_queued_in_env(s, item.env_id, item.pr)
                    {
                        let key = item.pr.key().to_ascii_lowercase();
                        all_seen.insert(key.clone());
                        per_seen
                            .entry(item.env_id.to_owned())
                            .or_default()
                            .insert(key);
                    }
                }
                (
                    all_seen.len(),
                    per_seen.into_iter().map(|(k, v)| (k, v.len())).collect(),
                )
            } else {
                let mut all_seen: HashSet<(String, String, String, String)> = HashSet::new();
                let mut per_seen: HashMap<String, HashSet<(String, String, String, String)>> =
                    HashMap::new();
                for item in s.all_live_env_issues() {
                    if issue_matches_filters_in_env(s, item.env_id, item.issue, &terms) {
                        let id = crate::app::issue_identity(item.issue);
                        all_seen.insert(id.clone());
                        per_seen
                            .entry(item.env_id.to_owned())
                            .or_default()
                            .insert(id);
                    }
                }
                (
                    all_seen.len(),
                    per_seen.into_iter().map(|(k, v)| (k, v.len())).collect(),
                )
            };
        let all_servers_active = s.pr_filter_env_id.is_none();
        let mut server_list = col().w_full().gap(2.0).child(
            menu_row(
                "pr-env-filter-all".to_owned(),
                "All servers".to_owned(),
                "All servers".to_owned(),
                all_servers_count,
                all_servers_active,
                if all_servers_active {
                    icon(&ICON_CHECK, 11.5).color(c.info.fg)
                } else {
                    el()
                },
            )
            .on_press(|s: &mut AppState| s.set_pr_filter_env(None)),
        );
        for (eid, label) in live_envs {
            let active = s.pr_filter_env_id.as_deref() == Some(eid.as_str());
            let count = per_env_counts.get(&eid).copied().unwrap_or(0);
            let click_eid = eid.clone();
            server_list = server_list.child(
                menu_row(
                    format!("pr-env-filter/{eid}"),
                    format!("Filter by server {label}"),
                    label,
                    count,
                    active,
                    if active {
                        icon(&ICON_CHECK, 11.5).color(c.info.fg)
                    } else {
                        status_dot(c.success.fg)
                    },
                )
                .on_press(move |s: &mut AppState| s.set_pr_filter_env(Some(click_eid.clone()))),
            );
        }
        popover = popover
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        text("Server")
                            .px(4.0)
                            .font(k.ty.small)
                            .color(c.text_faint),
                    )
                    .child(server_list),
            )
            .child(h_hairline(k));
    }

    popover = popover
        .child(
            text("Projects")
                .px(4.0)
                .font(k.ty.small)
                .color(c.text_faint),
        )
        .child(menu_list);

    el().key("pr-proj-dropdown-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.pr_project_menu_open = false)
        .child(
            col()
                .pin(Some((w - 294.0).max(10.0)), Some(108.0), None, None)
                .child(popover),
        )
}

/// Below this width the page shows its list or what is open from it, not both.
const SINGLE_PANE_W: f32 = 720.0;

pub fn prs_issues_workspace(s: &AppState, stage_w: f32, stage_h: f32, k: &Kit) -> El {
    let _pr_index_pin = s.pin_pr_project_index();
    let single = stage_w < SINGLE_PANE_W;
    s.pr_page_single_pane.set(single);
    let on_prs = s.pr_issues_subtab == 0;
    let list_w = if single { stage_w } else { (stage_w * 0.31).clamp(330.0, 420.0) };
    let mut page = row().key("prs-issues-workspace").w_full().grow(1.0).min_h(0.0);
    let detail_open = if on_prs {
        s.pr_page_detail_open && pr_page::has_page_pr(s)
    } else {
        s.issue_view.is_some()
    };
    if !single || !detail_open {
        page = page.child(if on_prs {
            pr_page::queue(s, list_w, k)
        } else {
            issues_list(s, list_w, k)
        });
    }
    if !single || detail_open {
        let w = if single { stage_w } else { stage_w - list_w };
        page = page.child(if on_prs {
            // Return is for the pull request that was open once its list is back,
            // unless navigation explicitly focused another target (e.g. narrow ⌘F).
            pr_page::detail(s, w, stage_h, k).on_unmount(|s: &mut AppState, tx: &mut Tx| {
                if s.active_tab == WorkspaceTab::PullRequests
                    && s.pr_issues_subtab == 0
                    && s.pr_page_shows_only_list()
                    && s.pending_focus_key.is_none()
                    && !s.pr_search_query.focused
                    && let Some(view) = s.active_pr_view.as_ref()
                {
                    tx.focus(pr_row_key(&view_entry(s, view)), false);
                }
            })
        } else {
            issue_view::pane(s, w, k)
        });
    }
    if s.pr_project_menu_open {
        page = page.child(project_menu(s, list_w, k));
    }
    page
}

/// Scrolls `list` and remembers where it was, so coming back to the page lands there.
pub(crate) fn remembered_scroll(s: &AppState, list: El, k: &Kit) -> El {
    let subtab = s.pr_issues_subtab;
    let positions = std::rc::Rc::clone(&s.prs_scroll_positions);
    let guard = std::rc::Rc::clone(&s.prs_scroll_restore_guard);
    scroll_pane(
        "prs-area",
        "prs-scroll",
        col()
            .key("prs-scroll")
            .scroll(ScrollSpec::default())
            .on_scroll_offset(move |pos: ScrollPos| {
                if pos.max[1] > 1.0 && *guard.borrow() != Some(subtab) {
                    positions.borrow_mut().insert(subtab, pos.offset[1]);
                }
            })
            .child(list),
        k,
    )
}

/// Why there are no issues to list, with a way on when loading them failed.
fn issues_empty(s: &AppState, k: &Kit) -> El {
    let mut failed = false;
    let has_any = s.any_env_has_issues();
    let (title, hint) = if !has_any && !s.any_pr_env_is_live() {
        ("No issues", "Connect to a server to see them.")
    } else if s.issues_loading() {
        ("Loading issues…", "")
    } else if let Some(error) = s.any_issue_refresh_error().filter(|_| !has_any) {
        failed = true;
        ("Couldn’t load the issues", error)
    } else if !s.pr_search_query.text.trim().is_empty() {
        ("Nothing matches", "Try another search.")
    } else if !s.pr_filter_project_ids.is_empty() || s.pr_filter_env_id.is_some() {
        ("No issues in the filters you picked", "Clear filters to see the others.")
    } else {
        match s.pr_filter_state.as_str() {
            "open" => ("No open issues", "New ones show up here."),
            "closed" => ("No closed issues", "Issues show up here once they are closed."),
            _ => ("No issues", "Connect GitHub, GitLab or Linear on the server to see them."),
        }
    };
    let action = failed.then(|| {
        row().pt(6.0).child(
            small_button("issues-retry", "Try again", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.refresh_issues())
                .build(k),
        )
    });
    centered_status(None, title, Some(hint), action, k)
        .key("issues-empty")
        .py(18.0)
}

fn issue_row(s: &AppState, item: EnvIssue<'_>, k: &Kit) -> El {
    let issue = item.issue;
    let env_id = item.env_id;
    let can_operate = s.env_can(Some(env_id), "orchestration:operate");
    let c = &k.c;
    let open = s.is_issue_open_in_env(env_id, issue);
    let (_, project) = s.resolved_issue_project_in_env(env_id, issue);
    let rel = format_relative_time(&issue.updated_at);
    let dark = crate::ui::theme::is_dark(k);
    let ver = (
        s.issue_list_rev(),
        env_id,
        &issue.scope,
        &issue.key,
        dark,
        open,
        can_operate,
        &project,
        &rel,
    );
    crate::ui::custom::memo(issue_row_key(issue), ver, || {
        let pick_env = env_id.to_owned();
        let pick_scope = issue.scope.clone();
        let pick_key = issue.key.clone();
        let start_env = env_id.to_owned();
        let start_scope = issue.scope.clone();
        let start_key = issue.key.clone();
        let mut facts = vec![issue.display_key.clone(), project.clone()];
        match issue.comment_count {
            0 => {}
            1 => facts.push("1 comment".to_owned()),
            n => facts.push(format!("{n} comments")),
        }
        let mut sub = row().w_full().h(18.0).gap(6.0).center_y().clip_x().child(
            text(facts.join(" · "))
                .font(k.ty.small)
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
        for label in issue.labels.iter().take(1) {
            sub = sub.child(
                Badge::new(label.name.clone())
                    .tinted(BadgeVariant::Subtle, k)
                    .build(k)
                    .shrink_by(0.0),
            );
        }
        pressable(row(), open, k)
            .role("button")
            .label(format!("{} {}, {}", issue.display_key, issue.title, issue.state.name))
            // The palette moves focus to the issue it opened, which has to show.
            .focus_ring(2.0, -2.0, c.border_focus)
            .focus_ring_always()
            .w_full()
            .px(9.0)
            .py(7.0)
            .gap(9.0)
            .radius(8.0)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let Some((eid, entry)) = s.find_env_issue(
                    (!pick_env.is_empty()).then_some(pick_env.as_str()),
                    &pick_scope,
                    &pick_key,
                ) else {
                    return;
                };
                let mods = tx.mods();
                match safe_external_url(&entry.url) {
                    Some(url) if mods.cmd || mods.ctrl => open_external_url(&url),
                    _ => s.open_issue_in_env((!eid.is_empty()).then_some(eid), &entry),
                }
            })
            .child(row().pt(5.0).child(status_dot(if is_closed(issue) {
                merged_color(k)
            } else {
                c.success.fg
            })))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(issue.title.clone())
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .font(k.ty.ui_medium)
                                    .color(if open { c.text_strong } else { c.text_base })
                                    .truncate(),
                            )
                            .child(
                                text(rel.clone())
                                    .font(k.ty.small)
                                    .color(c.text_faint)
                                    .shrink_by(0.0),
                            ),
                    )
                    .child(sub),
            )
            .child(icon_tooltip(
                IconButton::new(&ICON_SPARK)
                    .label("Start thread")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .disabled(!can_operate)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some((eid, entry)) = s.find_env_issue(
                            (!start_env.is_empty()).then_some(start_env.as_str()),
                            &start_scope,
                            &start_key,
                        ) {
                            s.start_issue_thread_in_env(
                                (!eid.is_empty()).then_some(eid),
                                &entry,
                                tx,
                            );
                        }
                    })
                    .build(k)
                    .shrink_by(0.0),
                format!("issue-start/{}/{}", issue.scope, issue.key),
                issue_view::START_THREAD_HINT,
                None,
                Placement::Left,
            ))
    })
}

fn issues_list(s: &AppState, w: f32, k: &Kit) -> El {
    let c = &k.c;
    let issues = shown_env_issues(s);
    let filter_btn = |state: &'static str, label: &'static str| {
        small_button(
            format!("pr-filter-{state}"),
            label,
            if s.pr_filter_state == state {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Ghost
            },
        )
        .on_press(move |s: &mut AppState| s.set_pr_filter_state(state))
        .build(k)
    };
    let states = row()
        .key("issue-states")
        .w_full()
        .px(10.0)
        .pb(6.0)
        .gap(2.0)
        .child(filter_btn("all", "All"))
        .child(filter_btn("open", "Open"))
        .child(filter_btn("closed", "Closed"));
    let mut list = col().w_full().px(8.0).pb(8.0).gap(1.0);
    list = if issues.is_empty() {
        list.child(issues_empty(s, k))
    } else {
        list.children(issues.into_iter().map(|issue| issue_row(s, issue, k)))
    };
    col()
        .key("issue-list")
        .w(w)
        .h_full()
        .min_h(0.0)
        .shrink_by(0.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], c.border_weak)
        .child(page_head(s, w, k))
        .child(states)
        .child(remembered_scroll(s, list, k))
}

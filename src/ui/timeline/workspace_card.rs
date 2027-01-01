#![forbid(unsafe_code)]



use std::hash::{Hash, Hasher};

use rune::{
    Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, text,
};
use rune_kit::{Kit, Placement};

use crate::app::{
    AppState, ThreadCardMenu,
};
use crate::protocol::{
    PullRequestCheck, ResolvedThreadPr, ThreadShell, editor_display_label, middle_truncate,
    pr_is_behind, pr_mergeability_is_blocked, pr_mergeability_is_conflicting,
    pr_mergeability_is_known, pr_token_eq,
};
use crate::ui::inspector::BranchPicker;
use crate::ui::prs_issues_view::eq_folded;
use crate::ui::theme::{
    FastHasher, ICON_ALERT_TRIANGLE, ICON_BRANCH, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT,
    ICON_CHEVRON_UP, ICON_COMPOSE, ICON_DIFF, ICON_FOLDER_GIT, ICON_MONITOR, ICON_PR,
    CONTROL_H_LG, ICON_PR_MERGED, ICON_WRENCH, SCROLL_FADE, TabStop as _, diff_stat, editor_icon,
    elevate_floating, group_label, h_hairline, icon_tile, icon_tooltip, is_dark, loading_spinner,
    merged_color, meta_font, meta_medium_font, num, pr_look, pr_state_rank,
};

/// A commit on its line, for the menu of Git actions.
static ICON_COMMIT: rune::Icon = rune::Icon {
    name: "r3-commit",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M1.8 8H5.4M10.6 8H14.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

/// Resolves semantic PR health icon, color, and concise status label from the richest available
/// source (`active_pr_view`/`cached_pr_views`, `pull_requests` list, thread link snapshot, or
/// `ResolvedThreadPr`):
/// - Merged: purple
/// - Closed / Draft: muted gray
/// - Conflicts / Changes requested / Failing CI: red (`c.danger.fg`, triangle glyph for conflicts)
/// - Pending CI / Review required / Behind / Blocked: amber (`c.warning.fg`)
/// - Approved / Passing / Mergeable / Clean open: green (`c.success.fg`)
pub(crate) fn pr_health_visual(
    s: &AppState,
    thread: Option<&ThreadShell>,
    pr: &ResolvedThreadPr,
    k: &Kit,
) -> (&'static rune::Icon, Color, &'static str) {
    let c = &k.c;
    let src = s.resolve_live_thread_pr_sources(thread, pr);

    if src.state.is_some_and(|st| st.eq_ignore_ascii_case("merged")) {
        return (&ICON_PR_MERGED, merged_color(k), "Merged");
    }
    if src.state.is_some_and(|st| st.eq_ignore_ascii_case("closed")) {
        return (&ICON_PR, c.text_faint, "Closed");
    }
    if !pr.repository.is_empty()
        && s.is_pr_known_closed_or_merged(
            &s.environment.environment_id,
            thread,
            &pr.repository,
            pr.number,
        )
    {
        if s.is_pr_known_merged_globally(&pr.repository, pr.number) {
            return (&ICON_PR_MERGED, merged_color(k), "Merged");
        }
        return (&ICON_PR, c.text_faint, "Closed");
    }
    if src.is_draft {
        return (&ICON_PR, c.text_muted, "Draft");
    }

    let detail = src.detail;
    let entry = src.entry;
    let link_snap = src.link_snap;

    let detail_mergeability = detail
        .map(|d| d.mergeability.as_str())
        .filter(|m| pr_mergeability_is_known(Some(m)));
    let entry_mergeability = entry
        .map(|e| e.mergeability.as_str())
        .filter(|m| pr_mergeability_is_known(Some(m)));
    let mergeability = if src.prefer_entry {
        entry_mergeability.or(detail_mergeability)
    } else {
        detail_mergeability.or(entry_mergeability)
    }
    .or_else(|| {
        link_snap
            .and_then(|sn| sn.mergeability.as_deref())
            .filter(|m| pr_mergeability_is_known(Some(m)))
    })
    .or_else(|| {
        pr.mergeability
            .as_deref()
            .filter(|m| pr_mergeability_is_known(Some(m)))
    });
    let detail_merge_state = detail.and_then(|d| d.merge_state_status.as_deref());
    let detail_base_cmp = detail.and_then(|d| d.base_comparison.as_deref());
    let detail_rebase = detail.and_then(|d| d.rebase_required);
    let entry_rebase = entry.and_then(|e| e.rebase_required);
    let rebase_required = if src.prefer_entry {
        entry_rebase.or(detail_rebase)
    } else {
        detail_rebase.or(entry_rebase)
    }
    .or_else(|| link_snap.and_then(|sn| sn.rebase_required))
    .or(pr.rebase_required);

    let detail_checks = detail.and_then(|d| PullRequestCheck::overall(&d.checks));
    let entry_checks = entry.and_then(|e| e.checks_state.as_deref());
    let checks = if src.prefer_entry {
        entry_checks.or(detail_checks)
    } else {
        detail_checks.or(entry_checks)
    }
    .or_else(|| link_snap.and_then(|sn| sn.checks_state.as_deref()))
    .or(pr.checks_state.as_deref());

    let detail_review = detail.and_then(|d| d.review_decision.as_deref());
    let entry_review = entry.and_then(|e| e.review_decision.as_deref());
    let review = if src.prefer_entry {
        entry_review.or(detail_review)
    } else {
        detail_review.or(entry_review)
    }
    .or_else(|| link_snap.and_then(|sn| sn.review_decision.as_deref()))
    .or(pr.review_decision.as_deref());

    let detail_mq = detail.and_then(|d| d.merge_queue.as_ref());
    let entry_mq = entry.and_then(|e| e.merge_queue.as_deref());
    let merge_queue = if src.prefer_entry {
        entry_mq.or(detail_mq)
    } else {
        detail_mq.or(entry_mq)
    };
    if pr_mergeability_is_conflicting(mergeability)
        || pr_mergeability_is_conflicting(detail_merge_state)
    {
        return (&ICON_ALERT_TRIANGLE, c.danger.fg, "Conflicts");
    }
    if merge_queue.is_some_and(|mq| mq.is_unmergeable()) {
        return (&ICON_ALERT_TRIANGLE, c.danger.fg, "Merge queue blocked");
    }
    if eq_folded(review, "changes-requested") {
        return (&ICON_PR, c.danger.fg, "Changes requested");
    }
    if eq_folded(checks, "failing") || eq_folded(checks, "failure") || eq_folded(checks, "error") {
        return (&ICON_PR, c.danger.fg, "Checks failing");
    }
    if merge_queue.is_some() {
        return (&ICON_PR_MERGED, c.info.fg, "Queued to merge");
    }
    if pr_is_behind(mergeability, rebase_required, detail_base_cmp)
        || pr_token_eq(detail_merge_state, "behind")
    {
        return (&ICON_PR, c.warning.fg, "Behind base");
    }
    if eq_folded(checks, "pending") {
        return (&ICON_PR, c.warning.fg, "Checks pending");
    }
    if eq_folded(review, "review-required") {
        return (&ICON_PR, c.warning.fg, "Review needed");
    }
    if pr_mergeability_is_blocked(mergeability) || pr_mergeability_is_blocked(detail_merge_state) {
        return (&ICON_PR, c.warning.fg, "Blocked");
    }
    if eq_folded(review, "approved") {
        return (&ICON_PR, c.success.fg, "Ready to merge");
    }
    (&ICON_PR, c.success.fg, "Open")
}


/// The tallest the pull request list gets before it scrolls: about nine rows.
const PR_LIST_MAX_H: f32 = 272.0;
const PR_LIST_PAD: f32 = 6.0;
const PR_ROW_GAP: f32 = 2.0;
/// Two rows and a bit, the least a list in the card is worth.
const LIST_MIN_H: f32 = 64.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrListRow {
    Heading,
    PullRequest,
}

impl PrListRow {
    fn height(self) -> f32 {
        match self {
            Self::Heading => 22.0,
            Self::PullRequest => 28.0,
        }
    }
}

/// The height of a list of `rows`: all of them if they fit in `max_h`, else up to partway through
/// a pull request, so what follows shows that it goes on and no group looks empty.
fn pr_list_height(rows: &[PrListRow], max_h: f32) -> f32 {
    let mut cut = max_h;
    let mut y = 0.0;
    for row in rows {
        let partway = y + row.height() * 0.6;
        if *row == PrListRow::PullRequest && partway <= max_h {
            cut = partway;
        }
        y += row.height() + PR_ROW_GAP;
    }
    let natural = y - PR_ROW_GAP + PR_LIST_PAD;
    if natural <= max_h { natural } else { cut }
}

/// The height of a row that does something.
const ROW_H: f32 = CONTROL_H_LG;
/// The size of the glyph at the end of a row.
const TRAILING_GLYPH: f32 = 12.0;

/// What is left of a row's padding after a button of `size` at its end, so that the glyph in the
/// button is under those that stand in the rows on their own.
fn trailing_pad(size: f32) -> f32 {
    8.0 + (TRAILING_GLYPH - size) * 0.5
}

/// What has become of a pull request, in a word.
fn pr_state_badge(state: &str, k: &Kit) -> El {
    let look = pr_look(Some(state), false, k);
    row()
        .h(18.0)
        .px(6.0)
        .radius(k.radius.xs)
        .center()
        .shrink_by(0.0)
        .fill(look.color.alpha(0.12))
        .child(text(look.label).font(meta_medium_font(k)).color(look.color))
}

#[allow(clippy::too_many_arguments)]
fn card_toggle_row(
    key: &'static str,
    aria_label: impl Into<String>,
    glyph: &'static rune::Icon,
    glyph_color: Color,
    title: impl Into<String>,
    open: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .key(key)
        .role("button")
        .label(aria_label)
        .w_full()
        .h(ROW_H)
        .px(8.0)
        .gap(10.0)
        .radius(k.radius.md)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .fill(if open { c.layer_02 } else { Color::TRANSPARENT })
        .on_press(on_press)
        .child(icon(glyph, 14.0).color(glyph_color))
        .child(
            text(title.into())
                .grow(1.0)
                .shrink()
                .font(k.ty.ui)
                .color(c.text_base)
                .truncate(),
        )
        .child(
            icon(
                if open { &ICON_CHEVRON_UP } else { &ICON_CHEVRON_DOWN },
                TRAILING_GLYPH,
            )
            .color(c.text_faint),
        )
}

fn card_list_section(
    card: El,
    divider_key: &'static str,
    section_key: &'static str,
    header: El,
    list: El,
    k: &Kit,
) -> El {
    card.child(h_hairline(k).key(divider_key)).child(
        col()
            .key(section_key)
            .w_full()
            .shrink()
            .min_h(0.0)
            .child(header)
            .child(list),
    )
}

/// Electron-style floating top-right Thread Workspace & Git card:
/// Environment host + worktree folder, Open in Editor dropdown, Thread Actions (Settle/Snooze/Pin/Fork/Archive),
/// Branch switcher, Commit/push/PR menu, and Changes `+N -M` link to Diff view.
pub(super) fn render_thread_workspace_card(s: &AppState, k: &Kit) -> Option<El> {
    if !s.thread_card_shown() {
        return None;
    }
    let thr = s.active_thread()?;
    let preparing_wt = s.is_active_thread_preparing_worktree();
    let branch_open = !preparing_wt && s.thread_card_menu == Some(ThreadCardMenu::Branch);
    if branch_open {
        return Some(build_thread_workspace_card(s, thr, preparing_wt, true, true, k));
    }
    let primary_editor = s.primary_editor_id();
    let wt_setup_failed = preparing_wt
        && s.active_worktree_setup()
            .is_some_and(|snap| snap.phase == "failed");
    let branch_label_owned = if preparing_wt {
        Some(s.preparing_worktree_branch_label())
    } else {
        None
    };
    let branch_raw = branch_label_owned.as_deref().unwrap_or_else(|| {
        s.vcs_status
            .as_ref()
            .and_then(|status| status.ref_name.as_deref())
            .or(thr.branch.as_deref())
            .filter(|b| !b.trim().is_empty())
            .unwrap_or("No branch")
    });
    let (changes_base_label, ins, del) = s.resolved_vcs_changes();
    let linked_prs: Vec<ResolvedThreadPr> = thr
        .active_pull_requests()
        .into_iter()
        .map(|pr| s.resolved_live_thread_pr(Some(thr), &pr))
        .collect();
    let branch_pr = s.vcs_pull_request();
    let mut vh = FastHasher::new();
    is_dark(k).hash(&mut vh);
    thr.id.hash(&mut vh);
    s.threads.rev().hash(&mut vh);
    s.archived_threads.rev().hash(&mut vh);
    s.pull_requests.rev().hash(&mut vh);
    s.master_feed.rev.hash(&mut vh);
    s.environment.label.hash(&mut vh);
    primary_editor.hash(&mut vh);
    preparing_wt.hash(&mut vh);
    wt_setup_failed.hash(&mut vh);
    branch_raw.hash(&mut vh);
    changes_base_label.hash(&mut vh);
    ins.hash(&mut vh);
    del.hash(&mut vh);
    std::mem::discriminant(&s.thread_card_menu).hash(&mut vh);
    if let Some(m) = s.thread_card_menu {
        std::mem::discriminant(&m).hash(&mut vh);
    }
    if let Some(pr) = branch_pr.as_ref() {
        let resolved_branch_pr = linked_prs
            .iter()
            .find(|p| {
                p.number == pr.number
                    && (p.repository.is_empty()
                        || pr.repository.is_empty()
                        || p.repository.eq_ignore_ascii_case(&pr.repository))
            })
            .cloned()
            .unwrap_or_else(|| s.resolved_live_thread_pr(Some(thr), pr));
        (
            1u8,
            resolved_branch_pr.number,
            resolved_branch_pr.repository.as_str(),
            resolved_branch_pr.state.as_deref(),
            resolved_branch_pr.is_draft,
        )
            .hash(&mut vh);
        let (ic, col, lbl) = pr_health_visual(s, Some(thr), &resolved_branch_pr, k);
        (ic.name, col.r.to_bits(), col.g.to_bits(), col.b.to_bits(), col.a.to_bits(), lbl)
            .hash(&mut vh);
    } else {
        0u8.hash(&mut vh);
    }
    s.vcs_status
        .as_ref()
        .and_then(|st| st.pr.as_ref())
        .map(|p| p.state.as_str())
        .hash(&mut vh);
    linked_prs.len().hash(&mut vh);
    for pr in &linked_prs {
        let (ic, col, lbl) = pr_health_visual(s, Some(thr), pr, k);
        (
            pr.number,
            pr.repository.as_str(),
            pr.state.as_deref(),
            pr.is_draft,
            pr.title.as_deref(),
            ic.name,
            col.r.to_bits(),
            col.g.to_bits(),
            col.b.to_bits(),
            col.a.to_bits(),
            lbl,
        )
            .hash(&mut vh);
    }
    let mut exp_xor = 0u64;
    for g in &s.thread_card_expanded_pr_groups {
        let mut gh = FastHasher::new();
        g.hash(&mut gh);
        exp_xor ^= gh.finish();
    }
    (s.thread_card_expanded_pr_groups.len(), exp_xor).hash(&mut vh);
    let side_chats = s.thread_side_chats(&thr.id);
    side_chats.len().hash(&mut vh);
    for sc in &side_chats {
        (sc.id.as_str(), sc.title.as_str(), sc.is_busy()).hash(&mut vh);
    }
    s.connection.is_live().hash(&mut vh);
    if let Some(res) = s.fresh_host_resources() {
        1u8.hash(&mut vh);
        res.hash_for_memo(&mut vh);
    } else {
        0u8.hash(&mut vh);
    }
    if let Some(hp) = s.host_pressure.as_ref() {
        1u8.hash(&mut vh);
        hp.hash_for_memo(&mut vh);
    } else {
        0u8.hash(&mut vh);
    }
    let card_ver = vh.finish();
    Some(crate::ui::custom::memo("thread-workspace-card", card_ver, || {
        build_thread_workspace_card(s, thr, preparing_wt, false, false, k)
    }))
}

fn build_thread_workspace_card(
    s: &AppState,
    thr: &ThreadShell,
    preparing_wt: bool,
    branch_open: bool,
    set_root_key: bool,
    k: &Kit,
) -> El {
    let c = &k.c;

    let env_label = if s.environment.label.trim().is_empty() {
        "Local machine".to_owned()
    } else {
        s.environment.label.clone()
    };
    let primary_editor = s.primary_editor_id();
    let editor_label = editor_display_label(&primary_editor).to_owned();

    let wt_setup_failed = preparing_wt
        && s.active_worktree_setup()
            .is_some_and(|snap| snap.phase == "failed");
    let branch_label_owned = if preparing_wt {
        Some(s.preparing_worktree_branch_label())
    } else {
        None
    };
    let branch_raw = branch_label_owned.as_deref().unwrap_or_else(|| {
        s.vcs_status
            .as_ref()
            .and_then(|status| status.ref_name.as_deref())
            .or(thr.branch.as_deref())
            .filter(|b| !b.trim().is_empty())
            .unwrap_or("No branch")
    });
    let branch_display = middle_truncate(branch_raw, 28);

    let (changes_base_label, ins, del) = s.resolved_vcs_changes();

    let mut top_section = col().w_full().px(8.0).py(8.0).gap(2.0);

    // Row 1: Environment host + worktree/files button
    top_section = top_section.child(
        row()
            .w_full()
            .h(ROW_H)
            .pl(8.0)
            .pr(trailing_pad(24.0))
            .gap(10.0)
            .center_y()
            .child(icon(&ICON_MONITOR, 14.0).color(c.icon_muted))
            .child(
                text(env_label)
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .truncate(),
            )
            .child(
                icon_tile(
                    24.0,
                    k.radius.sm,
                    "Browse workspace files",
                    &ICON_FOLDER_GIT,
                    14.0,
                    c.icon_muted,
                    k,
                )
                .key("card-open-files")
                .on_press(|s: &mut AppState| s.open_right_panel_files()),
            ),
    );

    // Row 2: Open in Editor + chevron dropdown
    let editor_open = s.thread_card_menu == Some(ThreadCardMenu::Editor);
    top_section = top_section.child(
        row()
            .w_full()
            .h(ROW_H)
            .pl(8.0)
            .pr(trailing_pad(22.0))
            .gap(10.0)
            .radius(k.radius.md)
            .center_y()
            .fill(if editor_open {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.layer_02)
            .child(
                row()
                    .key("card-open-editor")
                    .role("button")
                    .label(format!("Open in {editor_label}"))
                    .grow(1.0)
                    .shrink()
                    .h_full()
                    .gap(10.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut AppState| s.open_in_editor(None))
                    .child(icon(editor_icon(&primary_editor), 14.5).color(c.text_base))
                    .child(
                        text(format!("Open in {editor_label}"))
                            .font(k.ty.ui)
                            .color(c.text_base)
                            .truncate(),
                    ),
            )
            .child(
                icon_tile(
                    22.0,
                    k.radius.xs,
                    "Choose editor",
                    if editor_open {
                        &ICON_CHEVRON_UP
                    } else {
                        &ICON_CHEVRON_DOWN
                    },
                    TRAILING_GLYPH,
                    c.text_faint,
                    k,
                )
                .key("card-editor-menu-toggle")
                .hover_fill(c.layer_03)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_workspace_card_menu(s, ThreadCardMenu::Editor, tx);
                }),
            ),
    );

    // Row 3: Actions + chevron dropdown
    let actions_open = s.thread_card_menu == Some(ThreadCardMenu::Actions);
    top_section = top_section.child(card_toggle_row(
        "card-actions-toggle",
        "Thread actions",
        &ICON_WRENCH,
        c.text_base,
        "Actions",
        actions_open,
        |s: &mut AppState, tx: &mut Tx| {
            crate::ui::native_menus::open_workspace_card_menu(s, ThreadCardMenu::Actions, tx);
        },
        k,
    ));

    // Bottom Git Section
    let mut git_section = col().w_full().px(8.0).py(8.0).gap(2.0);

    // Row 4: Branch switcher (or live worktree creation status while provisioning)
    git_section = git_section.child(if preparing_wt {
        row()
            .key("card-branch-toggle")
            .w_full()
            .h(ROW_H)
            .px(8.0)
            .gap(10.0)
            .radius(k.radius.md)
            .center_y()
            .child(if wt_setup_failed {
                icon(&ICON_ALERT_TRIANGLE, 14.0).color(c.danger.fg)
            } else {
                loading_spinner(13.5, c.text_muted)
            })
            .child(
                text(branch_display)
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.ui)
                    .color(if wt_setup_failed {
                        c.danger.fg
                    } else {
                        c.text_muted
                    })
                    .truncate(),
            )
    } else {
        card_toggle_row(
            "card-branch-toggle",
            format!("Branch {branch_raw}"),
            &ICON_BRANCH,
            c.text_muted,
            branch_display,
            branch_open,
            |s: &mut AppState, tx: &mut Tx| {
                s.toggle_thread_card_menu(ThreadCardMenu::Branch);
                if s.thread_card_menu == Some(ThreadCardMenu::Branch) {
                    s.refresh_vcs();
                    tx.focus("card-branch-filter", false);
                }
            },
            k,
        )
    });

    if branch_open {
        let submenu = col()
            .key("card-branch-submenu")
            .w_full()
            .px(6.0)
            .py(6.0)
            .radius(k.radius.md)
            .fill(c.bg_deep)
            .border(1.0, c.border_weak)
            .child(
                BranchPicker {
                    prefix: "card-branch",
                    max_h: 180.0,
                    filter: |s| &s.branch_filter,
                    filter_mut: |s| &mut s.branch_filter,
                    close: Some(|s| s.thread_card_menu = None),
                }
                .build(s, k),
            );
        git_section = git_section.child(submenu);
    }

    // Row 5: the branch's pull request, which opens it
    let same_pr = |a: &crate::protocol::ResolvedThreadPr, b: &crate::protocol::ResolvedThreadPr| {
        a.number == b.number
            && (a.repository.is_empty()
                || b.repository.is_empty()
                || a.repository.eq_ignore_ascii_case(&b.repository))
    };
    let linked_prs: Vec<ResolvedThreadPr> = thr
        .active_pull_requests()
        .into_iter()
        .map(|pr| s.resolved_live_thread_pr(Some(thr), &pr))
        .collect();
    let branch_pr = s.vcs_pull_request();
    let branch_pr_apart = !linked_prs.is_empty()
        && branch_pr.as_ref().is_some_and(|pr| !linked_prs.iter().any(|p| same_pr(p, pr)));
    if let Some(pr) = branch_pr.clone() {
        let pr = linked_prs
            .iter()
            .find(|p| same_pr(p, &pr))
            .cloned()
            .unwrap_or_else(|| s.resolved_live_thread_pr(Some(thr), &pr));
        let (pr_icon, pr_color, health) = pr_health_visual(s, Some(thr), &pr, k);
        let state = match health {
            "Merged" | "Closed" | "Draft" => health,
            _ => s
                .vcs_status
                .as_ref()
                .and_then(|status| status.pr.as_ref())
                .map(|pr| pr.state.as_str())
                .filter(|state| !state.is_empty())
                .unwrap_or("open"),
        };
        let badge = pr_state_badge(state, k);
        // Beside others linked to the thread, it says whose it is.
        let label = if branch_pr_apart {
            format!("Branch PR #{}", pr.number)
        } else {
            format!("PR #{}", pr.number)
        };
        let tid = thr.id.clone();
        git_section = git_section.child(
            row()
                .key("card-branch-pr")
                .role("button")
                .label(format!("Open pull request #{}", pr.number))
                .tab_stop(k)
                .w_full()
                .h(ROW_H)
                .px(8.0)
                .gap(10.0)
                .radius(k.radius.md)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_thread_pr(Some(tid.clone()), pr.clone());
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(pr_icon, 14.0).color(pr_color))
                .child(
                    text(label)
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(badge)
                .child(icon(&ICON_CHEVRON_RIGHT, TRAILING_GLYPH).color(c.text_faint)),
        );
    }

    // Row 6: Commit & push (native menu)
    let git_open = s.thread_card_menu == Some(ThreadCardMenu::Git);
    let git_label = if branch_pr.is_some() {
        "Commit & push"
    } else {
        "Commit, push & PR"
    };
    git_section = git_section.child(card_toggle_row(
        "card-git-toggle",
        git_label,
        &ICON_COMMIT,
        c.text_muted,
        git_label,
        git_open,
        |s: &mut AppState, tx: &mut Tx| {
            crate::ui::native_menus::open_workspace_card_menu(s, ThreadCardMenu::Git, tx);
        },
        k,
    ));

    // Row 7: Changes vs origin/... +N -M
    git_section = git_section.child(
        row()
            .key("card-changes-btn")
            .role("button")
            .label("View thread changes")
            .w_full()
            .h(ROW_H)
            .px(8.0)
            .gap(10.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                if s.is_master_focused_thread_chat_sheet_open()
                    && let Some((env, tid)) = s
                        .master_top_sheet_thread()
                        .map(|(e, t)| (e.to_owned(), t.to_owned()))
                {
                    s.master_peek_diff(env, tid);
                    s.focus_active_master_composer_in_window(tx);
                } else {
                    s.open_right_panel_diff();
                    s.apply_pending_layout_effects(tx);
                }
            })
            .child(icon(&ICON_DIFF, 14.0).color(c.text_muted))
            .child(text("Changes").font(k.ty.ui).color(c.text_base).shrink_by(0.0))
            .child(
                text(changes_base_label)
                    .grow(1.0)
                    .shrink()
                    .font(meta_font(k))
                    .color(c.text_faint)
                    .truncate(),
            )
            .child(if ins + del > 0 {
                diff_stat(ins, del, k)
            } else if preparing_wt {
                text("Pending").font(meta_font(k)).color(c.text_faint).shrink_by(0.0)
            } else {
                text("None").font(meta_font(k)).color(c.text_faint).shrink_by(0.0)
            }),
    );

    let mut card_col = col()
        .w_full()
        // In a short window the lists give up height before the card runs off the page.
        .shrink()
        .min_h(0.0)
        .clip_rounded(k.radius.lg)
        .radius(k.radius.lg)
        .fill(c.surface_float)
        .border(1.0, c.border_weak)
        .child(top_section)
        .child(h_hairline(k))
        .child(git_section);
    if set_root_key {
        card_col = card_col.key("thread-workspace-card");
    }

    if !linked_prs.is_empty() {
        // Group linked PRs cleanly by state (Open -> Draft -> Merged -> Closed, newest #number first)
        // so open PRs stay pinned at the top instead of getting buried in dozens of merged PRs.
        let mut buckets: [Vec<&ResolvedThreadPr>; 4] = Default::default();
        for pr in &linked_prs {
            buckets[usize::from(pr_state_rank(pr))].push(pr);
        }
        for bucket in &mut buckets {
            bucket.sort_by(|a, b| b.number.cmp(&a.number).then_with(|| a.repository.cmp(&b.repository)));
        }
        let [open_prs, draft_prs, merged_prs, closed_prs] = buckets;

        let groups: [(&str, Vec<&ResolvedThreadPr>, bool); 4] = [
            ("open", open_prs, true),
            ("draft", draft_prs, true),
            ("merged", merged_prs, false),
            ("closed", closed_prs, false),
        ];
        let active_group_count = groups.iter().filter(|g| !g.1.is_empty()).count();
        let has_active_open = !groups[0].1.is_empty() || !groups[1].1.is_empty();
        let collapse_historical_by_default = has_active_open && linked_prs.len() > 6;

        let summary_parts: Vec<String> = groups
            .iter()
            .filter(|(_, items, _)| !items.is_empty())
            .map(|(g_key, items, _)| format!("{} {g_key}", items.len()))
            .collect();
        let mut pr_header = row()
            .key("card-linked-prs-hdr")
            .w_full()
            .px(16.0)
            .pt(8.0)
            .pb(4.0)
            .gap(6.0)
            .center_y()
            .child({
                let count = linked_prs.len();
                let label = match (count, branch_pr_apart) {
                    (1, false) => "Pull request",
                    (1, true) => "Linked pull request",
                    (_, false) => "Pull requests",
                    (_, true) => "Linked pull requests",
                };
                // The counts of each state beside it say more than how many there are.
                group_label(label, (count > 1 && active_group_count < 2).then_some(count), k)
            });
        if active_group_count > 1 {
            pr_header = pr_header.child(el().grow(1.0)).child(
                text(summary_parts.join(" · "))
                    .font(meta_font(k))
                    .color(c.text_faint)
                    .truncate(),
            );
        }

        let mut rows = Vec::new();
        let mut pr_list = col()
            .key("card-linked-prs")
            .w_full()
            .px(8.0)
            .pb(PR_LIST_PAD)
            .gap(PR_ROW_GAP);

        for (g_key, items, always_open) in groups {
            if items.is_empty() {
                continue;
            }
            let look = pr_look(Some(g_key), false, k);
            let g_label = look.label;
            let collapsible = !always_open && collapse_historical_by_default;
            let expanded = !collapsible || s.thread_card_expanded_pr_groups.contains(g_key);
            if active_group_count > 1 || collapsible {
                rows.push(PrListRow::Heading);
                let g_key_owned = g_key.to_owned();
                let mut g_hdr = row()
                    .key(format!("card-pr-group/{g_key}"))
                    .w_full()
                    .h(PrListRow::Heading.height())
                    .shrink_by(0.0)
                    .px(8.0)
                    .gap(5.0)
                    .radius(k.radius.xs)
                    .center_y();
                if collapsible {
                    g_hdr = g_hdr
                        .role("button")
                        .label(format!("Toggle {g_label} pull requests"))
                        .tab_stop(k)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState| {
                            s.toggle_thread_card_pr_group(&g_key_owned);
                        })
                        .child(
                            icon(
                                if expanded {
                                    &ICON_CHEVRON_DOWN
                                } else {
                                    &ICON_CHEVRON_RIGHT
                                },
                                10.0,
                            )
                            .color(c.text_faint),
                        );
                }
                g_hdr = g_hdr
                    .child(el().size(6.0, 6.0).radius(3.0).fill(look.color))
                    .child(group_label(g_label, Some(items.len()), k));
                pr_list = pr_list.child(g_hdr);
            }
            if expanded {
                for pr in items {
                    rows.push(PrListRow::PullRequest);
                    let (pr_ic, pr_color, pr_status_label) =
                        pr_health_visual(s, Some(thr), pr, k);
                    let tid_pr = thr.id.clone();
                    let pr_open = pr.clone();
                    let pr_row_title = pr
                        .title
                        .clone()
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| format!("Pull request #{}", pr.number));
                    let pr_key = format!("card-pr/{}/{}", pr.repository, pr.number);
                    let pr_row = row()
                        .role("button")
                        .label(format!("Open PR #{} ({pr_status_label})", pr.number))
                        .tab_stop(k)
                        .w_full()
                        .h(PrListRow::PullRequest.height())
                        .shrink_by(0.0)
                        .px(8.0)
                        .gap(7.0)
                        .radius(k.radius.sm)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.open_thread_pr(Some(tid_pr.clone()), pr_open.clone());
                            s.apply_pending_layout_effects(tx);
                        })
                        .child(icon(pr_ic, 12.5).color(pr_color))
                        .child(
                            num(format!("#{}", pr.number), meta_medium_font(k), pr_color),
                        )
                        .child(
                            text(pr_row_title)
                                .grow(1.0)
                                .shrink()
                                .font(meta_font(k))
                                .color(c.text_base)
                                .truncate(),
                        );
                    pr_list = pr_list.child(icon_tooltip(
                        pr_row,
                        pr_key,
                        format!("PR #{} · {pr_status_label}", pr.number),
                        None,
                        Placement::Left,
                    ));
                }
            }
        }
        let pr_list_h = pr_list_height(&rows, PR_LIST_MAX_H);
        pr_list = pr_list
            .h(pr_list_h)
            .shrink()
            .min_h(LIST_MIN_H.min(pr_list_h))
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(SCROLL_FADE);
        card_col = card_list_section(
            card_col,
            "card-prs-divider",
            "card-prs-section",
            pr_header,
            pr_list,
            k,
        );
    }

    // Electron `ThreadRelationshipsControl`: Side Chats section so closed side chats can be reopened.
    let side_chats = s.thread_side_chats(&thr.id);
    if !side_chats.is_empty() {
        let running_count = side_chats.iter().filter(|t| t.is_busy()).count();
        let label = if side_chats.len() == 1 {
            group_label("Side chat", None, k)
        } else {
            group_label("Side chats", Some(side_chats.len()), k)
        };
        let sc_header = row()
            .key("card-side-chats-hdr")
            .w_full()
            .px(16.0)
            .pt(8.0)
            .pb(4.0)
            .center_y()
            .child(label)
            .children((running_count > 0).then(|| {
                row().grow(1.0).justify_end().child(
                    text(format!("{running_count} running")).font(meta_font(k)).color(c.text_accent),
                )
            }));
        let sc_list_h =
            pr_list_height(&vec![PrListRow::PullRequest; side_chats.len()], 140.0);
        let mut sc_list = col()
            .key("card-side-chats")
            .w_full()
            .h(sc_list_h)
            .shrink()
            .min_h(LIST_MIN_H.min(sc_list_h))
            .px(8.0)
            .pb(PR_LIST_PAD)
            .gap(PR_ROW_GAP)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(SCROLL_FADE);
        for sc in side_chats {
            let sc_id = sc.id.clone();
            let sc_busy = sc.is_busy();
            let sc_title = if sc.title.trim().is_empty() {
                "Side chat".to_owned()
            } else {
                sc.title.clone()
            };
            let mut sc_row = row()
                .key(format!("card-side-chat/{sc_id}"))
                .role("button")
                .label(format!("Open side chat: {sc_title}"))
                .tab_stop(k)
                .w_full()
                .h(PrListRow::PullRequest.height())
                .shrink_by(0.0)
                .px(8.0)
                .gap(7.0)
                .radius(k.radius.sm)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.reopen_existing_side_chat(&sc_id);
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(&ICON_COMPOSE, 12.5).color(c.icon_muted))
                .child(
                    text(sc_title)
                        .grow(1.0)
                        .shrink()
                        .font(meta_font(k))
                        .color(c.text_base)
                        .truncate(),
                );
            if sc_busy {
                sc_row = sc_row.child(el().size(6.0, 6.0).radius(3.0).fill(c.text_accent));
            }
            sc_list = sc_list.child(sc_row);
        }
        card_col = card_list_section(
            card_col,
            "card-sc-divider",
            "card-sc-section",
            sc_header,
            sc_list,
            k,
        );
    }

    if let Some(load) = crate::ui::host_pressure::machine_load_rows(s, "card", k) {
        card_col = card_col
            .child(h_hairline(k).key("card-load-div"))
            .child(col().w_full().px(14.0).py(8.0).child(load));
    }

    elevate_floating(card_col, k)
}

#[cfg(test)]
mod tests {
    use super::PrListRow::{Heading, PullRequest};
    use super::*;

    #[test]
    fn pull_request_list_shows_the_rows_under_its_last_heading() {
        // One open and one merged: the merged one used to be cut off under its heading.
        assert_eq!(
            pr_list_height(&[Heading, PullRequest, Heading, PullRequest], 272.0),
            22.0 + 28.0 + 22.0 + 28.0 + 3.0 * PR_ROW_GAP + PR_LIST_PAD
        );

        let mut rows = vec![Heading];
        rows.extend([PullRequest; 7]);
        rows.push(Heading);
        rows.extend([PullRequest; 5]);
        for max_h in 100..320 {
            let height = pr_list_height(&rows, max_h as f32);
            assert!(height <= max_h as f32);
            let mut top = 0.0;
            for row in &rows {
                let bottom = top + row.height();
                let cut_here = top < height && height < bottom + PR_ROW_GAP;
                assert!(!cut_here || *row == PullRequest, "cut in a heading at {height}");
                top = bottom + PR_ROW_GAP;
            }
        }
    }
}

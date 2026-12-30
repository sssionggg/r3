#![forbid(unsafe_code)]

use std::collections::HashSet;

use rune::{Color, Cursor, El, ScrollSpec, col, icon, row, text};
use rune_kit::{HoverCard, Kit, Placement};

use crate::app::AppState;
use crate::ui::theme::{
    ICON_BRANCH, ICON_FOLDER_GIT, ICON_MONITOR, SCROLL_FADE, h_rule, is_dark, pr_look,
    pr_state_rank, provider_badge_mark,
};

use super::*;

fn icon_slot(mark: El) -> El {
    row().w(16.0).shrink_by(0.0).center().child(mark)
}

/// Floating Electron Thread Hover Card (`SidebarThreadTooltip`) anchored beside a hovered
/// sidebar thread row or its PR badge. Displays full title, project, environment host, branch,
/// worktree basename, provider/model, and every linked PR with click-to-open in the Right Panel.
pub fn mount_pr_hover_card(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(tid) = s.pr_hover.active.as_deref() else {
        return;
    };
    let Some(thread) = s
        .threads
        .iter()
        .find(|t| t.id == tid)
        .or_else(|| s.thread_search_extra_threads.iter().find(|t| t.id == tid))
        .or_else(|| s.archived_threads.iter().find(|t| t.id == tid))
    else {
        return;
    };

    let c = &k.c;
    let dark = is_dark(k);
    let project_title = s
        .project_for(&thread.project_id)
        .map(|p| p.title.as_str())
        .unwrap_or("No project");
    let env_label = s.environment.label.trim();
    let show_env = !env_label.is_empty() && env_label != "Not connected";
    let branch = thread.branch.as_deref().filter(|b| !b.trim().is_empty());
    let worktree_name = thread
        .worktree_path
        .as_deref()
        .filter(|w| !w.trim().is_empty())
        .map(|w| w.trim_end_matches('/').rsplit('/').next().unwrap_or(w));

    let provider_id = thread.model_selection.provider_label();
    let model_display = s.model_name(&thread.model_selection);
    let show_model = !model_display.is_empty() && model_display != "default";

    // One width for every row's icon, so the text beside them starts on one line.
    let meta_row = |mark: Option<El>, label: String| {
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .children(mark.map(icon_slot))
            .child(
                text(label)
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
            )
    };
    let mut meta = col()
        .key("thread-hover-meta")
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(6.0)
        .child(
            text(thread.title.clone())
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .wrap(),
        )
        .child(meta_row(
            Some(project_monogram_badge(project_title, 15.0, k)),
            project_title.to_owned(),
        ));

    if show_env {
        meta = meta.child(meta_row(
            Some(icon(&ICON_MONITOR, 13.0).color(c.text_faint)),
            env_label.to_owned(),
        ));
    }
    if let Some(br) = branch {
        meta = meta.child(meta_row(
            Some(icon(&ICON_BRANCH, 13.0).color(c.text_faint)),
            br.to_owned(),
        ));
    }
    if let Some(wt) = worktree_name {
        meta = meta.child(meta_row(
            Some(icon(&ICON_FOLDER_GIT, 13.0).color(c.text_faint)),
            wt.to_owned(),
        ));
    }
    if show_model {
        let badge = (!provider_id.is_empty() && provider_id != "default")
            .then(|| provider_badge_mark(provider_id, 14.0, dark, k));
        meta = meta.child(meta_row(badge, model_display));
    }

    let mut prs: Vec<_> = thread
        .active_pull_requests()
        .into_iter()
        .map(|pr| s.resolved_live_thread_pr(Some(thread), &pr))
        .collect();
    let mut body = col().w_full().gap(4.0).child(meta);

    if !prs.is_empty() {
        // Open PRs first, then drafts, then merged, then closed (matching Electron `openFirstPullRequestListLines`).
        prs.sort_by(|a, b| {
            pr_state_rank(a)
                .cmp(&pr_state_rank(b))
                .then_with(|| b.number.cmp(&a.number))
        });

        let mut list = col()
            .key("pr-hover-list")
            .w_full()
            .max_h(220.0)
            .gap(1.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(SCROLL_FADE);

        let mut seen_pr_keys: HashSet<(String, u64)> = HashSet::new();
        let mut seen_numbers: HashSet<u64> = HashSet::new();
        for (idx, pr) in prs.into_iter().enumerate() {
            let dedup_key = (pr.repository.to_ascii_lowercase(), pr.number);
            if !seen_pr_keys.insert(dedup_key) {
                continue;
            }
            let row_key = if seen_numbers.insert(pr.number) {
                format!("pr-hover-row/{}", pr.number)
            } else {
                format!("pr-hover-row/{}/{}/{}", pr.number, pr.repository, idx)
            };
            let look = pr_look(pr.state.as_deref(), pr.is_draft, k);
            let title_str = pr
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .or_else(|| (!pr.repository.is_empty()).then(|| pr.repository.clone()))
                .unwrap_or_else(|| format!("Pull request #{}", pr.number));
            let tid_open = tid.to_owned();
            let pr_open = pr.clone();

            let item = row()
                .key(row_key)
                .role("button")
                .label(format!("Inspect PR #{}: {title_str}", pr.number))
                .w_full()
                .px(6.0)
                .py(5.0)
                .gap(7.0)
                .radius(6.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_02)
                .fill(Color::TRANSPARENT)
                .on_press(move |s: &mut AppState| {
                    s.open_thread_pr(Some(tid_open.clone()), pr_open.clone());
                })
                .child(icon_slot(icon(look.icon, 12.5).color(look.color)))
                .child(
                    text(format!("#{}", pr.number))
                        .font(k.ty.small_medium.mono())
                        .color(c.text_base),
                )
                .child(
                    text(title_str)
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                );

            list = list.child(item);
        }

        body = body.child(h_rule(k).my(2.0)).child(list);
    }

    let anchor_key = if !s.search.text.trim().is_empty() {
        format!("search-result/{tid}")
    } else {
        format!("thread/{tid}")
    };

    HoverCard::new("pr-badge-hover")
        .anchor_key(anchor_key)
        .placement(Placement::RightStart)
        .gutter(8.0)
        .width(340.0)
        .label("Thread details")
        .open(true)
        .on_hover(|s: &mut AppState, over| s.on_pr_hover_card_hover(over))
        .child(body)
        .build_overlay(k, layer);
}

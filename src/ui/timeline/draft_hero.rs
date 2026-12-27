#![forbid(unsafe_code)]

use rune::{Color, Cursor, El, Key, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{Kit, Placement, Popover, TextInput};

use crate::app::AppState;
use crate::ui::composer::{composer, composer_width};
use crate::ui::sidebar::project_monogram_badge;
use crate::ui::theme::{
    ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_FOLDER, ICON_MONITOR, ICON_SEARCH,
    CONTROL_H_LG, CONTROL_H_MD, ICON_SHIELD, SCROLL_FADE, close_icon_btn, h_rule, icon_tooltip,
    menu_option_row, pill_segment, pill_track, pr_look, selection_fill, status_dot,
};

type DraftBasePrRow = (u64, String, String, String, String, bool);

fn draft_base_picker_items(s: &AppState, thread_id: &str) -> (Vec<DraftBasePrRow>, Vec<String>) {
    let query = s.draft_hero_base_search.text.trim();
    let q_lower = query.to_ascii_lowercase();
    let prs = s.draft_base_pr_matches(thread_id, query);
    let mut branches: Vec<String> = s
        .draft_thread_base_ref_candidates(thread_id)
        .into_iter()
        .filter(|cand| q_lower.is_empty() || cand.to_ascii_lowercase().contains(&q_lower))
        .collect();
    if q_lower.is_empty() && branches.len() > 16 {
        branches.truncate(16);
    }
    (prs, branches)
}

/// Searchable base-branch & `#PR` picker anchored above `draft-hero-base-branch-btn`.
/// Supports searching by branch name or PR number (e.g. `3892` or `#3892`) to base a new
/// worktree directly on a PR's head branch.
pub fn mount_draft_hero_base_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.draft_hero_base_menu_open || !s.is_active_thread_draft_hero() {
        return;
    }
    let Some(thr) = s.active_thread() else {
        return;
    };
    if !s.draft_thread_uses_worktree(&thr.id) {
        return;
    }
    let c = &k.c;
    let current_base = s.resolve_worktree_base_ref(&thr.project_id, Some(&thr.id), None);
    let (prs, branches) = draft_base_picker_items(s, &thr.id);
    let query_text = s.draft_hero_base_search.text.trim();
    let query_is_pr_num = {
        let stripped = query_text
            .to_ascii_lowercase()
            .strip_prefix("pr")
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| query_text.to_owned());
        let digits = stripped.trim_start_matches('#').trim();
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };
    // When searching by a PR number, show matching PRs first; otherwise show branches first.
    let prs_first = query_is_pr_num && !prs.is_empty();

    let mut pick_refs: Vec<String> = Vec::with_capacity(prs.len() + branches.len());
    if prs_first {
        for (_, _, _, base_ref, _, _) in &prs {
            pick_refs.push(base_ref.clone());
        }
        for b in &branches {
            pick_refs.push(b.clone());
        }
    } else {
        for b in &branches {
            pick_refs.push(b.clone());
        }
        for (_, _, _, base_ref, _, _) in &prs {
            pick_refs.push(base_ref.clone());
        }
    }

    let total_rows = pick_refs.len();
    let cursor = if total_rows == 0 {
        0
    } else {
        s.draft_hero_base_cursor.min(total_rows - 1)
    };
    let pick_refs_key = pick_refs.clone();

    let mut search_bar = row()
        .w_full()
        .h(28.0)
        .px(7.0)
        .gap(5.0)
        .radius(6.5)
        .center_y()
        .fill(c.bg_base)
        .border(
            1.0,
            if s.draft_hero_base_search.focused {
                c.border_focus
            } else {
                c.border_weak
            },
        )
        .child(icon(&ICON_SEARCH, 12.0).color(c.text_faint))
        .child(
            TextInput::new(&s.draft_hero_base_search)
                .plain()
                .width(None)
                .label("Search base branch or pull request number")
                .placeholder("Search branch or #PR…")
                .on_edit(|s: &mut AppState| &mut s.draft_hero_base_search)
                .on_change(|s: &mut AppState, _| {
                    s.draft_hero_base_cursor = 0;
                })
                .on_key_preview(move |s: &mut AppState, ev, tx| match ev.key {
                    Key::Down if !pick_refs_key.is_empty() => {
                        s.draft_hero_base_cursor =
                            (s.draft_hero_base_cursor + 1) % pick_refs_key.len();
                        true
                    }
                    Key::Up if !pick_refs_key.is_empty() => {
                        s.draft_hero_base_cursor = if s.draft_hero_base_cursor == 0 {
                            pick_refs_key.len() - 1
                        } else {
                            s.draft_hero_base_cursor - 1
                        };
                        true
                    }
                    Key::Enter => {
                        if let Some(chosen) = pick_refs_key
                            .get(s.draft_hero_base_cursor)
                            .or_else(|| pick_refs_key.first())
                            .cloned()
                        {
                            s.set_draft_thread_base_ref(chosen);
                            s.apply_pending_layout_effects(tx);
                            true
                        } else {
                            false
                        }
                    }
                    Key::Escape => {
                        s.draft_hero_base_menu_open = false;
                        s.draft_hero_base_search = TextEdit::new("");
                        s.draft_hero_base_cursor = 0;
                        s.request_focus_composer();
                        s.apply_pending_layout_effects(tx);
                        true
                    }
                    _ => false,
                })
                .build(k)
                .key("draft-hero-base-search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if !s.draft_hero_base_search.text.is_empty() {
        search_bar = search_bar.child(
            close_icon_btn(18.0, "Clear branch search", k).on_press(|s: &mut AppState| {
                s.draft_hero_base_search = TextEdit::new("");
                s.draft_hero_base_cursor = 0;
            }),
        );
    }

    let section_hdr = |label: &'static str| {
        text(label)
            .px(7.0)
            .pt(4.0)
            .pb(2.0)
            .font(k.ty.small_medium)
            .color(c.text_faint)
    };

    let mut list = col().w_full().gap(1.5);
    let mut row_idx = 0usize;

    let append_prs = |mut list: El, row_idx: &mut usize| -> El {
        if prs.is_empty() {
            return list;
        }
        list = list.child(section_hdr("Pull requests"));
        for (num, title, head, base_ref, state, is_draft) in &prs {
            let active = *base_ref == current_base;
            let highlighted = *row_idx == cursor;
            *row_idx += 1;
            let look = pr_look(Some(state.as_str()), *is_draft, k);
            let pick = base_ref.clone();
            let title_text = if title.is_empty() {
                head.clone()
            } else {
                title.clone()
            };
            let item = row()
                .key(format!("draft-hero-base-pr/{num}"))
                .role("button")
                .label(format!("PR #{num} {title_text} ({head})"))
                .w_full()
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .radius(6.5)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    selection_fill(k)
                } else if highlighted {
                    c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.set_draft_thread_base_ref(pick.clone());
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(look.icon, 13.0).color(look.color).shrink_by(0.0))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            row()
                                .w_full()
                                .gap(5.0)
                                .center_y()
                                .child(
                                    text(format!("#{num}"))
                                        .font(k.ty.small_medium.mono())
                                        .color(c.text_strong)
                                        .shrink_by(0.0),
                                )
                                .child(
                                    text(title_text)
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .font(k.ty.small)
                                        .color(c.text_base)
                                        .truncate(),
                                ),
                        )
                        .child(
                            text(head.clone())
                                .font(k.ty.small.mono())
                                .color(c.text_faint)
                                .truncate(),
                        ),
                )
                .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)));
            list = list.child(item);
        }
        list
    };

    let append_branches = |mut list: El, row_idx: &mut usize| -> El {
        if branches.is_empty() {
            return list;
        }
        if !prs.is_empty() {
            list = list.child(section_hdr("Branches"));
        }
        for cand in &branches {
            let active = *cand == current_base;
            let highlighted = *row_idx == cursor;
            *row_idx += 1;
            let cand_pick = cand.clone();
            let item = menu_option_row(
                format!("draft-hero-base-opt/{cand}"),
                format!("Base branch {cand}"),
                active,
                28.0,
                k,
            )
            .gap(8.0)
            .radius(6.5)
            .fill(if active {
                selection_fill(k)
            } else if highlighted {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.set_draft_thread_base_ref(cand_pick.clone());
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(&ICON_BRANCH, 12.5).color(c.text_muted))
            .child(
                text(cand.clone())
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active {
                        k.ty.small_medium.mono()
                    } else {
                        k.ty.small.mono()
                    })
                    .color(c.text_base)
                    .truncate(),
            )
            .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)));
            list = list.child(item);
        }
        list
    };

    if prs_first {
        list = append_prs(list, &mut row_idx);
        if !prs.is_empty() && !branches.is_empty() {
            list = list.child(h_rule(k).my(3.0));
        }
        list = append_branches(list, &mut row_idx);
    } else {
        list = append_branches(list, &mut row_idx);
        if !prs.is_empty() && !branches.is_empty() {
            list = list.child(h_rule(k).my(3.0));
        }
        list = append_prs(list, &mut row_idx);
    }

    if total_rows == 0 {
        list = list.child(
            row().w_full().px(8.0).py(10.0).child(
                text("No matching branches or pull requests")
                    .font(k.ty.small)
                    .color(c.text_faint),
            ),
        );
    }

    let est_h = (prs.len() as f32 * 44.0)
        + (branches.len() as f32 * 30.0)
        + if !prs.is_empty() && !branches.is_empty() {
            52.0
        } else if !prs.is_empty() {
            24.0
        } else {
            0.0
        };
    let mut scroll_list = col()
        .w_full()
        .max_h(260.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .child(list);
    if est_h > 260.0 {
        scroll_list = scroll_list.h(260.0);
    }

    let body = col().w_full().gap(5.0).child(search_bar).child(scroll_list);

    Popover::new("draft-hero-base-popover")
        .anchor_key("draft-hero-base-branch-btn")
        .placement(Placement::TopStart)
        .gutter(6.0)
        .padding(6.0)
        .width(320.0)
        .label("Base branch or pull request")
        .open(true)
        .on_close(|s: &mut AppState| {
            s.draft_hero_base_menu_open = false;
            s.draft_hero_base_search = TextEdit::new("");
            s.draft_hero_base_cursor = 0;
        })
        .child(body)
        .build_overlay(k, layer);
}

fn workspace_mode(worktree: bool, k: &Kit) -> El {
    let c = &k.c;
    let choice = |want_worktree: bool, label: &'static str, key, help| {
        let selected = want_worktree == worktree;
        let ink = if selected { c.text_base } else { c.text_muted };
        let glyph = if want_worktree { &ICON_BRANCH } else { &ICON_FOLDER };
        icon_tooltip(
            pill_segment("", label, selected, Some(icon(glyph, 13.0).color(ink)), k)
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .h(26.0)
                .px(9.0)
                .gap(5.0)
                .radius(6.0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if !selected {
                        s.toggle_draft_thread_worktree();
                        s.apply_pending_layout_effects(tx);
                    }
                }),
            key,
            help,
            Some("⇧⌘X"),
            Placement::Bottom,
        )
    };
    pill_track(k)
        .key("draft-workspace-mode")
        .gap(2.0)
        .radius(8.0)
        .child(choice(
            false,
            "Local",
            "draft-hero-local-btn",
            "Use the project’s working directory",
        ))
        .child(choice(
            true,
            "Worktree",
            "draft-hero-worktree-toggle",
            "Create a new Git worktree for this thread",
        ))
}

fn project_choice(s: &AppState, width: f32, k: &Kit) -> El {
    let c = &k.c;
    let thread = s.active_thread();
    let project = thread.and_then(|t| s.project_for(&t.project_id));
    let name = project.map_or("Project", |p| p.title.as_str());
    let scratch = thread.is_some_and(|t| s.is_draft_thread_no_project(&t.id));
    let (key, label) = if scratch {
        ("draft-hero-choose-project-btn", "Choose a project")
    } else {
        ("draft-hero-project-trigger", name)
    };
    let open = s.draft_hero_project_menu_open;
    let trigger = row()
        .key(key)
        .role("button")
        .label(format!("Choose project, {label}"))
        .focusable(true)
        .focus_ring(2.0, 1.0, c.border_focus)
        .h(CONTROL_H_LG)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer)
        .fill(if open { c.layer_02 } else { c.layer_01 })
        .border(1.0, if open { c.border_strong } else { c.border_weak })
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            crate::ui::native_menus::open_draft_project_menu(s, key, tx);
        })
        .child(if scratch {
            icon(&ICON_FOLDER, 15.0).color(c.icon_muted)
        } else {
            project_monogram_badge(label, 18.0, k)
        })
        .child(
            text(label.to_owned())
                .max_w((width - 260.0).clamp(96.0, 320.0))
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 13.0).color(c.icon_muted));

    let mut choices = row()
        .key("draft-project-choice")
        .center_y()
        .gap(6.0)
        .child(trigger);
    if scratch {
        if let Some(folder) = &s.scratch_workspace_root {
            choices = choices.child(
                text(format!("Scratch · {folder}"))
                    .max_w((width - 185.0).max(80.0))
                    .truncate()
                    .font(k.ty.ui)
                    .color(c.text_muted),
            );
        }
    } else if s.scratch_workspace_root.is_some() {
        choices = choices.child(
            row()
                .key("draft-hero-no-project-btn")
                .role("button")
                .label("Start without a project")
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .press_on_return()
                .h(CONTROL_H_LG)
                .px(10.0)
                .center_y()
                .radius(k.radius.md)
                .hover_fill(c.hover)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.set_draft_thread_project(None);
                    s.apply_pending_layout_effects(tx);
                })
                .child(
                    text("Start without a project")
                        .font(k.ty.ui)
                        .color(c.text_muted),
                ),
        );
    }
    choices
}

/// Environment selector popover anchored above `draft-hero-env-label` (Electron
/// `BranchToolbarEnvironmentSelector` parity) when >1 live environment is connected.
pub fn mount_draft_hero_env_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.draft_hero_env_menu_open || !s.is_active_thread_draft_hero() {
        return;
    }
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == crate::app::Reach::Live)
        .collect();
    if live_envs.len() <= 1 {
        return;
    }
    let c = &k.c;
    let mut list = col().w_full().gap(2.0).child(
        text("Run new thread on")
            .px(8.0)
            .pt(4.0)
            .pb(2.0)
            .font(k.ty.small_medium)
            .color(c.text_faint),
    );
    for env in live_envs {
        let eid = env.environment_id.clone();
        let active = env.is_focused;
        list = list.child(
            menu_option_row(
                format!("draft-hero-env-opt/{eid}"),
                env.label.clone(),
                active,
                28.0,
                k,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.switch_draft_environment(&eid);
                s.apply_pending_layout_effects(tx);
            })
            .child(status_dot(c.success.fg))
            .child(
                text(env.label)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if active { c.text_strong } else { c.text_base })
                    .truncate(),
            )
            .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent))),
        );
    }
    Popover::new("draft-hero-env-popover")
        .anchor_key("draft-hero-env-label")
        .placement(Placement::TopEnd)
        .gutter(6.0)
        .padding(4.0)
        .width(240.0)
        .label("Switch environment")
        .open(true)
        .child(list)
        .on_close(|s: &mut AppState| s.draft_hero_env_menu_open = false)
        .build_overlay(k, layer);
}

fn workspace_controls(s: &AppState, width: f32, k: &Kit) -> El {
    let c = &k.c;
    let Some(thr) = s.active_thread() else {
        return el();
    };
    let scratch = s.is_draft_thread_no_project(&thr.id);
    let worktree = s.draft_thread_uses_worktree(&thr.id);
    let host = s.draft_hero_environment_label();
    let mut bar = row()
        .key(format!("draft-hero-workspace-bar/{}", thr.id))
        .w_full()
        .max_w(crate::ui::custom::chat_column_w())
        .gap(8.0)
        .center_y();

    if !scratch {
        bar = bar.child(workspace_mode(worktree, k));
    }
    if worktree {
        let base = s.resolve_worktree_base_ref(&thr.project_id, Some(&thr.id), None);
        let compact = width < 505.0;
        let display = if base == "HEAD" {
            "Default branch".to_owned()
        } else if compact
            && base.chars().count() > 15
            && let Some((_, short)) = base.rsplit_once('/')
        {
            // Leave the distinguishing part of a long remote ref visible.
            format!("…/{short}")
        } else {
            base.clone()
        };
        bar = bar.child(icon_tooltip(
            row()
                .role("button")
                .label(format!("Choose the base branch, currently {base}"))
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .h(CONTROL_H_MD)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(k.radius.md)
                .hover_fill(c.hover)
                .cursor(Cursor::Pointer)
                .fill(if s.draft_hero_base_menu_open {
                    c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.toggle_draft_base_menu(tx);
                })
                .children((!compact).then(|| text("from").font(k.ty.small).color(c.text_muted)))
                .child(
                    text(display)
                        .max_w(if compact {
                            (width - 335.0).max(60.0)
                        } else {
                            (width - 405.0).min(180.0)
                        })
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(icon(&ICON_CHEVRON_DOWN, 12.0).color(c.icon_muted)),
            "draft-hero-base-branch-btn",
            format!("Base branch · {base}"),
            Some("⇧⌘G"),
            Placement::Bottom,
        ));
    }
    let multi_env = s.live_environment_count() > 1;
    let mut host_el = row()
        .gap(5.0)
        .shrink()
        .min_w(0.0)
        .center_y()
        .child(icon(&ICON_MONITOR, 14.0).color(if multi_env { c.success.fg } else { c.icon_muted }))
        .children((!worktree || width >= 505.0).then(|| {
            text(host.clone())
                .font(if multi_env { k.ty.small_medium } else { k.ty.small })
                .color(if multi_env { c.text_base } else { c.text_muted })
                .shrink()
                .min_w(0.0)
                .truncate()
        }));
    if multi_env {
        host_el = host_el
            .role("button")
            .label(format!("Switch environment, currently {host}"))
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_MD)
            .px(8.0)
            .radius(k.radius.md)
            .cursor(Cursor::Pointer)
            .fill(if s.draft_hero_env_menu_open {
                c.layer_02
            } else {
                c.layer_01
            })
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState| {
                s.draft_hero_env_menu_open = !s.draft_hero_env_menu_open;
            })
            .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.icon_muted));
    }
    bar = bar.child(el().grow(1.0)).child(icon_tooltip(
        host_el,
        "draft-hero-env-label",
        if multi_env {
            format!("Environment · {host} (click to switch)")
        } else {
            host
        },
        None,
        Placement::Bottom,
    ));

    let full_access = thr.runtime_mode == "full-access";
    let mode = crate::ui::theme::runtime_mode_label(&thr.runtime_mode);
    let help = if full_access {
        "Switch to supervised approvals"
    } else {
        "Switch to full access"
    };
    bar.child(icon_tooltip(
        row()
            .role("button")
            .label(format!("{mode}. {help}"))
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_MD)
            .px(9.0)
            .gap(6.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.toggle_draft_thread_runtime_mode();
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(&ICON_SHIELD, 14.0).color(if full_access {
                c.icon_muted
            } else {
                c.warning.fg
            }))
            .child(
                text(mode.to_owned())
                    .font(k.ty.small_medium)
                    .color(c.text_base),
            ),
        "draft-hero-runtime-toggle",
        help,
        None,
        Placement::Bottom,
    ))
}

pub(super) fn render_new_thread_hero_canvas(s: &AppState, stage_w: f32, k: &Kit) -> El {
    let width = composer_width(stage_w);
    let hero_top = col()
        .key("draft-hero-top")
        .w_full()
        .grow(1.0)
        .min_h(96.0)
        .px(20.0)
        .pb(18.0)
        .gap(13.0)
        .items_center()
        .justify_end()
        .child(
            text("What should we work on?")
                .key("draft-hero-heading")
                .font(rune::TextStyle::new(if width < 520.0 { 23.0 } else { 27.0 }, 600.0).lh(34.0))
                .color(k.c.text_strong),
        )
        .child(project_choice(s, width, k));
    let hero_bottom = col()
        .key("draft-hero-bottom")
        .w_full()
        .grow(1.15)
        .min_h(44.0)
        .px(20.0)
        .items_center()
        .child(workspace_controls(s, width, k));
    col()
        .key("new-thread-hero")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .child(hero_top)
        .child(composer(s, stage_w, k))
        .child(hero_bottom)
}

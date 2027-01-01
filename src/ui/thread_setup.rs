#![forbid(unsafe_code)]

//! The choices a new thread starts with: its project, Local or Worktree, the base branch, the
//! environment and the permissions. The draft hero and Hub's New Work popup both show them; each
//! describes itself with a [`ThreadSetup`] and arranges the parts its own way.

use rune::{Color, Cursor, El, Key, ScrollSpec, Tx, col, icon, row, text};
use rune_kit::{Kit, Placement, Popover, TextInput};

use crate::app::{AppState, BasePicker, BasePr, Reach};
use crate::ui::sidebar::project_monogram_badge;
use crate::ui::theme::{
    CONTROL_H_LG, CONTROL_H_MD, ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_FOLDER,
    ICON_MONITOR, ICON_SEARCH, ICON_SHIELD, SCROLL_FADE, close_icon_btn, h_rule, icon_tooltip,
    menu_option_row, pill_segment, pill_track, pr_look, runtime_mode_label, selection_fill,
    status_dot,
};

/// Below this width the base branch and the environment shorten their labels.
pub(super) const COMPACT_W: f32 = 505.0;

/// What one place that starts threads calls its controls, and what they do there.
pub(super) struct ThreadSetup {
    pub project_choice_key: &'static str,
    pub no_project_key: &'static str,
    pub mode_key: &'static str,
    pub local_key: &'static str,
    pub worktree_key: &'static str,
    pub env_key: &'static str,
    /// What the keys of the environment menu start with.
    pub env_menu: &'static str,
    pub runtime_key: &'static str,
    /// What the keys of the base branch's button and menu start with.
    pub base: &'static str,
    pub open_project_menu: fn(&mut AppState, &'static str, &mut Tx),
    pub start_without_project: fn(&mut AppState),
    pub set_worktree: fn(&mut AppState, bool),
    pub toggle_base_menu: fn(&mut AppState, &mut Tx),
    pub base_picker: fn(&mut AppState) -> &mut BasePicker,
    pub set_base_ref: fn(&mut AppState, String),
    /// Gives the keyboard back to the prompt, after Escape closed the base menu.
    pub focus_prompt: fn(&mut AppState),
    pub toggle_env_menu: fn(&mut AppState),
    pub close_env_menu: fn(&mut AppState),
    pub set_env: fn(&mut AppState, &str),
    pub toggle_runtime_mode: fn(&mut AppState),
}

/// The project a new thread is for.
pub(super) struct ProjectChoice<'a> {
    pub key: &'static str,
    pub label: &'a str,
    /// Whether `label` names a project, rather than asking for one.
    pub chosen: bool,
    pub menu_open: bool,
    pub scratch: bool,
    /// Where threads without a project run, when this server allows them.
    pub scratch_root: Option<&'a str>,
    pub label_max_w: f32,
    pub width: f32,
}

/// What the controls that open a menu or flip a setting have in common.
fn control(label: String, height: f32, k: &Kit) -> El {
    row()
        .role("button")
        .label(label)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .h(height)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer)
}

pub(super) fn project_choice(
    setup: &'static ThreadSetup,
    choice: &ProjectChoice,
    k: &Kit,
) -> El {
    let c = &k.c;
    let &ProjectChoice { key, label, menu_open, .. } = choice;
    let trigger = control(format!("Choose project, {label}"), CONTROL_H_LG, k)
        .key(key)
        .px(10.0)
        .gap(7.0)
        .fill(if menu_open { c.layer_02 } else { c.layer_01 })
        .border(1.0, if menu_open { c.border_strong } else { c.border_weak })
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState, tx: &mut Tx| (setup.open_project_menu)(s, key, tx))
        .child(if choice.chosen {
            project_monogram_badge(label, 18.0, k)
        } else {
            icon(&ICON_FOLDER, 15.0).color(c.icon_muted)
        })
        .child(
            text(label.to_owned())
                .max_w(choice.label_max_w)
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 13.0).color(c.icon_muted));

    let without_project = choice.scratch_root.map(|folder| {
        if choice.scratch {
            return text(format!("Scratch · {folder}"))
                .max_w((choice.width - 185.0).max(80.0))
                .truncate()
                .font(k.ty.ui)
                .color(c.text_muted);
        }
        control("Start without a project".to_owned(), CONTROL_H_LG, k)
            .key(setup.no_project_key)
            .press_on_return()
            .px(10.0)
            .hover_fill(c.hover)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                (setup.start_without_project)(s);
                s.apply_pending_layout_effects(tx);
            })
            .child(text("Start without a project").font(k.ty.ui).color(c.text_muted))
    });
    row()
        .key(setup.project_choice_key)
        .center_y()
        .gap(6.0)
        .child(trigger)
        .children(without_project)
}

pub(super) fn workspace_mode(setup: &'static ThreadSetup, worktree: bool, k: &Kit) -> El {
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
                        (setup.set_worktree)(s, want_worktree);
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
        .key(setup.mode_key)
        .gap(2.0)
        .radius(8.0)
        .child(choice(false, "Local", setup.local_key, "Use the project’s working directory"))
        .child(choice(
            true,
            "Worktree",
            setup.worktree_key,
            "Create a new Git worktree for this thread",
        ))
}

/// The button that shows the base branch and opens its menu. `label_max_w` is for the branch.
pub(super) fn base_branch_button(
    setup: &'static ThreadSetup,
    base: &str,
    menu_open: bool,
    compact: bool,
    label_max_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let display = if base == "HEAD" {
        "Default branch".to_owned()
    } else if compact
        && base.chars().count() > 15
        && let Some((_, short)) = base.rsplit_once('/')
    {
        // Leave the distinguishing part of a long remote ref visible.
        format!("…/{short}")
    } else {
        base.to_owned()
    };
    icon_tooltip(
        control(format!("Choose the base branch, currently {base}"), CONTROL_H_MD, k)
            .px(8.0)
            .gap(5.0)
            .hover_fill(c.hover)
            .fill(if menu_open { c.layer_02 } else { Color::TRANSPARENT })
            .on_press(move |s: &mut AppState, tx: &mut Tx| (setup.toggle_base_menu)(s, tx))
            .children((!compact).then(|| text("from").font(k.ty.small).color(c.text_muted)))
            .child(
                text(display)
                    .max_w(label_max_w)
                    .font(k.ty.small_medium)
                    .color(c.text_base)
                    .truncate(),
            )
            .child(icon(&ICON_CHEVRON_DOWN, 12.0).color(c.icon_muted)),
        format!("{}-branch-btn", setup.base),
        format!("Base branch · {base}"),
        Some("⇧⌘G"),
        Placement::Bottom,
    )
}

pub(super) fn environment_label(host: &str, several: bool, k: &Kit) -> El {
    text(host.to_owned())
        .font(if several { k.ty.small_medium } else { k.ty.small })
        .color(if several { k.c.text_base } else { k.c.text_muted })
        .shrink()
        .min_w(0.0)
        .truncate()
}

/// The environment the thread will run on, which opens a menu when there are several. Without a
/// `label` it is the icon alone.
pub(super) fn environment_button(
    setup: &'static ThreadSetup,
    host: String,
    label: Option<El>,
    several: bool,
    menu_open: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut button = row()
        .gap(5.0)
        .shrink()
        .min_w(0.0)
        .center_y()
        .child(icon(&ICON_MONITOR, 14.0).color(if several { c.success.fg } else { c.icon_muted }))
        .children(label);
    if several {
        button = button
            .role("button")
            .label(format!("Switch environment, currently {host}"))
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_MD)
            .px(8.0)
            .radius(k.radius.md)
            .cursor(Cursor::Pointer)
            .fill(if menu_open { c.layer_02 } else { c.layer_01 })
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState| (setup.toggle_env_menu)(s))
            .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.icon_muted));
    }
    let help = if several {
        format!("Environment · {host} (click to switch)")
    } else {
        host
    };
    icon_tooltip(button, setup.env_key, help, None, Placement::Bottom)
}

pub(super) fn runtime_mode_button(
    setup: &'static ThreadSetup,
    runtime_mode: &str,
    k: &Kit,
) -> El {
    let c = &k.c;
    let full_access = runtime_mode == "full-access";
    let mode = runtime_mode_label(runtime_mode);
    let help = if full_access {
        "Switch to supervised approvals"
    } else {
        "Switch to full access"
    };
    icon_tooltip(
        control(format!("{mode}. {help}"), CONTROL_H_MD, k)
            .px(9.0)
            .gap(6.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                (setup.toggle_runtime_mode)(s);
                s.apply_pending_layout_effects(tx);
            })
            .child(
                icon(&ICON_SHIELD, 14.0)
                    .color(if full_access { c.icon_muted } else { c.warning.fg }),
            )
            .child(
                text(mode.to_owned()).font(k.ty.small_medium).color(c.text_base).nowrap(),
            ),
        setup.runtime_key,
        help,
        None,
        Placement::Bottom,
    )
}

/// The search field of the base menu. `refs` are what its rows pick, in the order shown.
fn base_search_bar(
    setup: &'static ThreadSetup,
    picker: &BasePicker,
    refs: Vec<String>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let border = if picker.search.focused { c.border_focus } else { c.border_weak };
    let clear = (!picker.search.text.is_empty()).then(|| {
        close_icon_btn(18.0, "Clear branch search", k)
            .on_press(move |s: &mut AppState| (setup.base_picker)(s).clear_search())
    });
    row()
        .w_full()
        .h(28.0)
        .px(7.0)
        .gap(5.0)
        .radius(6.5)
        .center_y()
        .fill(c.bg_base)
        .border(1.0, border)
        .child(icon(&ICON_SEARCH, 12.0).color(c.text_faint))
        .child(
            TextInput::new(&picker.search)
                .plain()
                .width(None)
                .label("Search base branch or pull request number")
                .placeholder("Search branch or #PR…")
                .on_edit(move |s: &mut AppState| &mut (setup.base_picker)(s).search)
                .on_change(move |s: &mut AppState, _| (setup.base_picker)(s).cursor = 0)
                .on_key_preview(move |s: &mut AppState, ev, tx| {
                    let picker = (setup.base_picker)(s);
                    match ev.key {
                        Key::Down if !refs.is_empty() => {
                            picker.cursor = (picker.cursor + 1) % refs.len();
                        }
                        Key::Up if !refs.is_empty() => {
                            picker.cursor = picker.cursor.checked_sub(1).unwrap_or(refs.len() - 1);
                        }
                        Key::Enter => {
                            let Some(chosen) = refs.get(picker.cursor).or(refs.first()) else {
                                return false;
                            };
                            (setup.set_base_ref)(s, chosen.clone());
                            s.apply_pending_layout_effects(tx);
                        }
                        Key::Escape => {
                            picker.close();
                            (setup.focus_prompt)(s);
                            s.apply_pending_layout_effects(tx);
                        }
                        _ => return false,
                    }
                    true
                })
                .build(k)
                .key(format!("{}-search", setup.base))
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(clear)
}

fn row_fill(active: bool, highlighted: bool, k: &Kit) -> Color {
    if active {
        selection_fill(k)
    } else if highlighted {
        k.c.layer_02
    } else {
        Color::TRANSPARENT
    }
}

fn base_pr_row(
    setup: &'static ThreadSetup,
    pr: &BasePr,
    active: bool,
    highlighted: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let BasePr { number, head_branch, .. } = pr;
    let title = if pr.title.is_empty() { head_branch } else { &pr.title };
    let look = pr_look(Some(pr.state.as_str()), pr.is_draft, k);
    let pick = pr.base_ref.clone();
    row()
        .key(format!("{}-pr/{number}", setup.base))
        .role("button")
        .label(format!("PR #{number} {title} ({head_branch})"))
        .w_full()
        .px(8.0)
        .py(5.0)
        .gap(8.0)
        .radius(6.5)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(row_fill(active, highlighted, k))
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            (setup.set_base_ref)(s, pick.clone());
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
                            text(format!("#{number}"))
                                .font(k.ty.small_medium.mono())
                                .color(c.text_strong)
                                .shrink_by(0.0),
                        )
                        .child(
                            text(title.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small)
                                .color(c.text_base)
                                .truncate(),
                        ),
                )
                .child(
                    text(head_branch.clone())
                        .font(k.ty.small.mono())
                        .color(c.text_faint)
                        .truncate(),
                ),
        )
        .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)))
}

fn base_branch_row(
    setup: &'static ThreadSetup,
    branch: &str,
    active: bool,
    highlighted: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let pick = branch.to_owned();
    menu_option_row(
        format!("{}-opt/{branch}", setup.base),
        format!("Base branch {branch}"),
        active,
        28.0,
        k,
    )
    .gap(8.0)
    .radius(6.5)
    .fill(row_fill(active, highlighted, k))
    .hover_fill(c.layer_02)
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        (setup.set_base_ref)(s, pick.clone());
        s.apply_pending_layout_effects(tx);
    })
    .child(icon(&ICON_BRANCH, 12.5).color(c.text_muted))
    .child(
        text(branch.to_owned())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(if active { k.ty.small_medium.mono() } else { k.ty.small.mono() })
            .color(c.text_base)
            .truncate(),
    )
    .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)))
}

/// Searchable base-branch & `#PR` picker anchored to the base branch's button. Supports searching
/// by branch name or pull request number (`3892` or `#3892`) to base a new worktree directly on a
/// pull request's head branch.
pub(super) fn base_branch_menu(
    setup: &'static ThreadSetup,
    picker: &BasePicker,
    current_base: &str,
    prs: &[BasePr],
    branches: &[String],
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = &k.c;
    // When searching by a pull request's number, those come first; otherwise the branches do.
    let prs_first = picker.searches_pr_number() && !prs.is_empty();
    let pr_refs = prs.iter().map(|pr| &pr.base_ref);
    let refs: Vec<String> = if prs_first {
        pr_refs.chain(branches).cloned().collect()
    } else {
        branches.iter().chain(pr_refs).cloned().collect()
    };
    let cursor = picker.cursor.min(refs.len().saturating_sub(1));
    let (first_pr, first_branch) =
        if prs_first { (0, prs.len()) } else { (branches.len(), 0) };

    let section = |label: &'static str| {
        text(label).px(7.0).pt(4.0).pb(2.0).font(k.ty.small_medium).color(c.text_faint)
    };
    let pr_rows = (!prs.is_empty()).then(|| section("Pull requests")).into_iter().chain(
        prs.iter().enumerate().map(|(i, pr)| {
            base_pr_row(setup, pr, pr.base_ref == current_base, first_pr + i == cursor, k)
        }),
    );
    let both = !prs.is_empty() && !branches.is_empty();
    let branch_rows = both.then(|| section("Branches")).into_iter().chain(
        branches.iter().enumerate().map(|(i, branch)| {
            base_branch_row(setup, branch, branch == current_base, first_branch + i == cursor, k)
        }),
    );
    let divider = both.then(|| h_rule(k).my(3.0));
    let list = col().w_full().gap(1.5);
    let list = if prs_first {
        list.children(pr_rows).children(divider).children(branch_rows)
    } else {
        list.children(branch_rows).children(divider).children(pr_rows)
    };
    let nothing = refs.is_empty().then(|| {
        row().w_full().px(8.0).py(10.0).child(
            text("No matching branches or pull requests").font(k.ty.small).color(c.text_faint),
        )
    });

    let headings_h = match (prs.is_empty(), branches.is_empty()) {
        (false, false) => 52.0,
        (false, true) => 24.0,
        (true, _) => 0.0,
    };
    let est_h = prs.len() as f32 * 44.0 + branches.len() as f32 * 30.0 + headings_h;
    let mut scroll_list = col()
        .w_full()
        .max_h(260.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(SCROLL_FADE)
        .child(list.children(nothing));
    if est_h > 260.0 {
        scroll_list = scroll_list.h(260.0);
    }

    Popover::new(format!("{}-popover", setup.base))
        .anchor_key(format!("{}-branch-btn", setup.base))
        .placement(Placement::TopStart)
        .gutter(6.0)
        .padding(6.0)
        .width(320.0)
        .label("Base branch or pull request")
        .open(true)
        .on_close(move |s: &mut AppState| (setup.base_picker)(s).close())
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(base_search_bar(setup, picker, refs, k))
                .child(scroll_list),
        )
        .build_overlay(k, layer);
}

/// Environment selector anchored to the environment's button (Electron
/// `BranchToolbarEnvironmentSelector` parity), when more than one is connected.
pub(super) fn environment_menu(
    setup: &'static ThreadSetup,
    s: &AppState,
    current_env: &str,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == Reach::Live)
        .collect();
    if live_envs.len() <= 1 {
        return;
    }
    let c = &k.c;
    let heading = text("Run new thread on")
        .px(8.0)
        .pt(4.0)
        .pb(2.0)
        .font(k.ty.small_medium)
        .color(c.text_faint);
    let options = live_envs.into_iter().map(|env| {
        let id = env.environment_id;
        let active = id == current_env;
        menu_option_row(
            format!("{}-opt/{id}", setup.env_menu),
            env.label.clone(),
            active,
            28.0,
            k,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            (setup.set_env)(s, &id);
            s.apply_pending_layout_effects(tx);
        })
        .child(status_dot(c.success.fg))
        .child(
            text(env.label)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(if active { k.ty.small_medium } else { k.ty.small })
                .color(if active { c.text_strong } else { c.text_base })
                .truncate(),
        )
        .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)))
    });
    Popover::new(format!("{}-popover", setup.env_menu))
        .anchor_key(setup.env_key)
        .placement(Placement::TopEnd)
        .gutter(6.0)
        .padding(4.0)
        .width(240.0)
        .label("Switch environment")
        .open(true)
        .child(col().w_full().gap(2.0).child(heading).children(options))
        .on_close(move |s: &mut AppState| (setup.close_env_menu)(s))
        .build_overlay(k, layer);
}

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, Spring, Tx, col, el, icon, row, text};
use rune_kit::diff::{DiffMode, DiffView, FoldRow, Mark};
use rune_kit::{ButtonVariant, Divider, Kit};

use crate::app::{AppState, DiffLoad, RefreshTarget, set_diff_mode};
use crate::protocol::{BranchCommit, DiffScope, format_relative_time, short_sha};
use crate::ui::custom::list_row;
use crate::ui::files_view::FindPanel;
use crate::ui::line_notes::note_card;
use crate::ui::theme::{
    ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, SCROLL_FADE, TabStop as _, centered_status,
    count_label, diff_kit, diff_stat, group_digits, pressable, refresh_icon_button, segmented,
    small_button, status_text,
};

const CHIP_GAP: f32 = 6.0;
/// Lines of chips before the files that are left go in a menu.
const CHIP_LINES: usize = 2;
/// Room for the button that opens that menu.
const MORE_W: f32 = 104.0;
const MENU_ROW_H: f32 = 28.0;

fn leaf_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn more_files(n: usize) -> String {
    count_label(n, "file", "files")
}

/// About how wide a file's chip is: its text is in one width of letter, and errs on the wide side.
fn chip_width(leaf: &str, additions: usize, deletions: usize) -> f32 {
    let digits = |n: usize| 1 + group_digits(n as u64).len();
    let letters = leaf.chars().count() + digits(additions) + digits(deletions);
    letters as f32 * 7.2 + 27.0
}

/// How many of the chips fit in `CHIP_LINES` lines of `room`, with the button for the rest.
fn chips_that_fit(widths: impl Iterator<Item = f32> + Clone, room: f32) -> usize {
    let fit = |last_line: f32| {
        let (mut line, mut x, mut n) = (1, 0.0, 0);
        for w in widths.clone() {
            // A chip wider than the panel still gets a line of its own.
            if x > 0.0 && x + w > if line == CHIP_LINES { last_line } else { room } {
                if line == CHIP_LINES {
                    break;
                }
                line += 1;
                x = 0.0;
            }
            x += w + CHIP_GAP;
            n += 1;
        }
        n
    };
    let all = widths.clone().count();
    if fit(room) == all { all } else { fit(room - MORE_W).max(1) }
}

/// The changed files after the first `skip`, over the diff, and what closes them on a press beside
/// them.
fn files_menu(s: &AppState, skip: usize, k: &Kit) -> [El; 2] {
    let c = &k.c;
    let close = el()
        .key("diff-files-menu-outside")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.diff_files_menu = None);

    let mut names = std::collections::hash_map::DefaultHasher::new();
    for file in s.diff_state.files() {
        (file.path(), file.additions(), file.deletions()).hash(&mut names);
    }
    let count = s.diff_state.files().len() - skip;
    let row_kit = k.clone();
    let rows = col()
        .key("diff-files-vlist")
        .w_full()
        .growth(GrowthSpec { spring: Spring::NONE, edge: rune::edge::NO_MASK })
        .virtual_rows_version(names.finish())
        .virtual_rows(
            count,
            MENU_ROW_H,
            move |s: &AppState, i| {
                let path = s.diff_state.files().get(skip + i).map_or("", |f| f.path());
                Cow::Owned(format!("diff-file/{path}"))
            },
            move |s: &AppState, i| {
                let Some(file) = s.diff_state.files().get(skip + i) else { return el() };
                let built = menu_row(file.path(), file.additions(), file.deletions(), &row_kit);
                list_row("diff-files-vlist", &format!("diff-file/{}", file.path()), built)
            },
        );
    let menu = col()
        .key("diff-files-menu")
        .role("menu")
        .label("More changed files")
        .pin(Some(12.0), Some(6.0), Some(12.0), None)
        .max_w(460.0)
        .h((count as f32 * MENU_ROW_H + 10.0).min(300.0))
        .px(5.0)
        .py(5.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .drop_shadow(0.0, 6.0, 20.0, Color::BLACK.alpha(0.24))
        .focusable(true)
        .no_focus_ring()
        .on_key(|s: &mut AppState, ev, _| {
            let escape = ev.key == rune::Key::Escape;
            if escape {
                s.diff_files_menu = None;
            }
            escape
        })
        .child(
            col()
                .key("diff-files-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(SCROLL_FADE)
                .child(rows),
        );
    [close, menu]
}

fn menu_row(path: &str, additions: usize, deletions: usize, k: &Kit) -> El {
    let c = &k.c;
    let leaf = leaf_of(path);
    let folder = path[..path.len() - leaf.len()].trim_end_matches('/').to_owned();
    let open = path.to_owned();
    pressable(
        row()
            .key(format!("diff-file/{path}"))
            .role("menuitem")
            .label(format!("Go to the changes in {path}"))
            .w_full()
            .h(MENU_ROW_H)
            .px(8.0)
            .gap(8.0)
            .radius(k.radius.sm)
            .center_y(),
        false,
        k,
    )
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        s.scroll_diff_to_file(&open, tx);
    })
    .child(text(leaf.to_owned()).font(k.ty.small.mono()).color(c.text_base).shrink_by(0.0))
    .child(
        text(folder)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.small)
            .color(c.text_faint)
            .truncate(),
    )
    .child(diff_stat(additions, deletions, k))
}

fn scope_bar(s: &AppState, k: &Kit) -> Option<El> {
    let turns = s.checkpoint_turns();
    let commits = s.has_git_diff_scopes();
    if turns.is_empty() && !commits {
        return None;
    }
    let pill = |scope: DiffScope| {
        let (key, label) = match &scope {
            DiffScope::Turn(n) => (format!("diff-turn/{n}"), scope.title()),
            DiffScope::Uncommitted => ("diff-uncommitted".to_owned(), scope.title()),
            _ => ("diff-all".to_owned(), "All changes".to_owned()),
        };
        let active = s.diff_scope == scope;
        small_button(key, label, scope_variant(active))
            .on_press(move |s: &mut AppState| s.select_diff_scope(scope.clone()))
            .build(k)
            .shrink_by(0.0)
            .a11y_selected(active)
    };
    Some(
        row()
            .key("diff-scope")
            .w_full()
            .h(34.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .fill(k.c.bg_deep)
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE)
            .child(pill(DiffScope::All))
            .children(commits.then(|| pill(DiffScope::Uncommitted)))
            .children(commits.then(|| commit_button(s, k)))
            .children(turns.into_iter().map(|n| pill(DiffScope::Turn(n)))),
    )
}

fn scope_variant(active: bool) -> ButtonVariant {
    if active { ButtonVariant::Neutral } else { ButtonVariant::Ghost }
}

/// Opens the list of commits, and names the one on screen.
fn commit_button(s: &AppState, k: &Kit) -> El {
    let open = s.diff_commits.menu_open;
    let active = matches!(s.diff_scope, DiffScope::Commit(_));
    let label = if active { s.diff_scope.title() } else { "Commit".to_owned() };
    let chevron = if open { &ICON_CHEVRON_UP } else { &ICON_CHEVRON_DOWN };
    small_button("diff-commit", label, scope_variant(active || open))
        .trailing_with(move |color| icon(chevron, 10.0).color(color))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.toggle_diff_commits();
            if s.diff_commits.menu_open {
                tx.focus("diff-commits-menu", false);
            }
        })
        .build(k)
        .shrink_by(0.0)
        .a11y_selected(active)
}

/// The commits to pick from, over the diff, and what closes them on a press beside them.
fn commits_menu(s: &AppState, k: &Kit) -> [El; 2] {
    let c = &k.c;
    let close = el()
        .key("diff-commits-menu-outside")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.diff_commits.menu_open = false);
    let menu = col()
        .key("diff-commits-menu")
        .role("menu")
        .label("Commits on this branch")
        .pin(Some(8.0), Some(4.0), Some(8.0), None)
        .max_w(460.0)
        .px(5.0)
        .py(5.0)
        .radius(k.radius.md)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .drop_shadow(0.0, 6.0, 20.0, Color::BLACK.alpha(0.24))
        .focusable(true)
        .no_focus_ring()
        .on_key(|s: &mut AppState, ev, _| {
            let escape = ev.key == rune::Key::Escape;
            if escape {
                s.diff_commits.menu_open = false;
            }
            escape
        });
    let said = |key: &'static str, words: String| {
        text(words)
            .key(key)
            .w_full()
            .px(8.0)
            .py(6.0)
            .font(k.ty.small)
            .color(c.text_muted)
            .wrap()
    };
    let known = &s.diff_commits;
    let failed = known.error.as_ref().map(|error| {
        row()
            .key("diff-commits-error")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(said("diff-commits-error-text", error.clone()).grow(1.0).shrink().min_w(0.0))
            .child(
                small_button("diff-commits-retry", "Try again", ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| s.load_diff_commits())
                    .build(k)
                    .shrink_by(0.0),
            )
    });
    let Some(list) = &known.list else {
        let waiting = failed.is_none().then(|| said("diff-commits-loading", "Loading commits…".to_owned()));
        return [close, menu.children(failed).children(waiting)];
    };
    let count = list.commits.len();
    if count == 0 {
        let none = said("diff-commits-none", "This branch has no commits of its own yet.".to_owned());
        return [close, menu.children(failed).child(none)];
    }
    let mut version = std::collections::hash_map::DefaultHasher::new();
    (&list.commits, &s.diff_scope).hash(&mut version);
    let row_kit = k.clone();
    let rows = col()
        .key("diff-commits-vlist")
        .w_full()
        .growth(GrowthSpec { spring: Spring::NONE, edge: rune::edge::NO_MASK })
        .virtual_rows_version(version.finish())
        .virtual_rows(
            count,
            MENU_ROW_H,
            |s: &AppState, i| {
                let sha = commit_at(s, i).map_or("", |commit| commit.sha.as_str());
                Cow::Owned(format!("diff-commit/{sha}"))
            },
            move |s: &AppState, i| {
                let Some(commit) = commit_at(s, i) else { return el() };
                let picked = matches!(&s.diff_scope, DiffScope::Commit(sha) if *sha == commit.sha);
                let built = commit_row(commit, picked, &row_kit);
                list_row("diff-commits-vlist", &format!("diff-commit/{}", commit.sha), built)
            },
        );
    let scroll = col()
        .key("diff-commits-scroll")
        .w_full()
        .h((count as f32 * MENU_ROW_H).min(300.0))
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(SCROLL_FADE)
        .child(rows);
    let older = list.truncated.then(|| {
        said("diff-commits-older", format!("Only the newest {} are listed.", count_label(count, "commit", "commits")))
    });
    [close, menu.children(failed).child(scroll).children(older)]
}

fn commit_at(s: &AppState, i: usize) -> Option<&BranchCommit> {
    s.diff_commits.list.as_ref()?.commits.get(i)
}

fn commit_row(commit: &BranchCommit, picked: bool, k: &Kit) -> El {
    let c = &k.c;
    let subject = match commit.subject.trim() {
        "" => "No message",
        subject => subject,
    };
    let scope = DiffScope::Commit(commit.sha.clone());
    pressable(
        row()
            .key(format!("diff-commit/{}", commit.sha))
            .role("menuitem")
            .label(format!("Show commit {}: {subject}", short_sha(&commit.sha)))
            .a11y_selected(picked)
            .w_full()
            .h(MENU_ROW_H)
            .px(8.0)
            .gap(8.0)
            .radius(k.radius.sm)
            .center_y(),
        picked,
        k,
    )
    .on_press(move |s: &mut AppState| s.select_diff_scope(scope.clone()))
    .child(
        text(short_sha(&commit.sha).to_owned())
            .font(k.ty.small.mono())
            .color(c.text_muted)
            .shrink_by(0.0),
    )
    .child(
        text(subject.to_owned())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.small)
            .color(c.text_base)
            .truncate(),
    )
    .child(
        text(format_relative_time(&commit.committed_at))
            .font(k.ty.small)
            .color(c.text_faint)
            .shrink_by(0.0),
    )
}

/// What stands in for the diff when it has no files.
fn nothing_to_show(s: &AppState) -> (&'static str, Option<&str>) {
    match &s.diff_load {
        DiffLoad::Loading { .. } => return ("Loading changes…", None),
        DiffLoad::Failed(error) => return ("Couldn’t load the changes", Some(error.as_str())),
        DiffLoad::Settled => {}
    }
    let unread = !s.can_load_scoped_diff() && !s.scoped_diffs.contains_key(&s.diff_scope);
    match &s.diff_scope {
        DiffScope::All => {
            ("No changes yet", Some("Files the agent edits in this thread show up here."))
        }
        DiffScope::Turn(_) if unread => (
            "No saved diff for this turn",
            Some("Connect to the server to load this checkpoint."),
        ),
        _ if unread => ("Not loaded yet", Some("Connect to the server to load these changes.")),
        DiffScope::Turn(_) => ("No changes in this turn", None),
        DiffScope::Uncommitted => ("Nothing uncommitted", Some("Every change here is in a commit.")),
        DiffScope::Commit(_) => ("No changes in this commit", None),
    }
}

fn diff_lines(s: &AppState, k: &Kit) -> El {
    let card_kit = k.clone();
    let mut view = DiffView::new(
        |s: &AppState| &s.diff_state,
        |s: &mut AppState| &mut s.diff_state,
    );
    if s.can_note_lines() {
        view = view.on_comment(|s: &mut AppState, lines, tx| {
            s.start_diff_note(lines);
            s.apply_pending_layout_effects(tx);
        });
    }
    view.key("thread-diff-view")
        .marks(|s, file, at| {
            let find = &s.diff_find;
            if !find.open || find.matches.is_empty() {
                return Vec::new();
            }
            let Some(span) = find.by_key.get(&rune_kit::diff::DiffLine { file, at }).cloned()
            else {
                return Vec::new();
            };
            find.matches[span.clone()]
                .iter()
                .enumerate()
                .map(|(offset, (_, range))| {
                    let kind = if span.start + offset == find.current {
                        Mark::Active
                    } else {
                        Mark::Match
                    };
                    (range.clone(), kind)
                })
                .collect()
        })
        .annotation(move |s: &AppState, a| {
            let Some(card) = note_card(s, &a.id, &card_kit) else {
                return el();
            };
            col().w_full().px(12.0).py(6.0).child(col().w_full().max_w(680.0).child(card))
        })
        .fold_row(FoldRow::LineInfo)
        .scroll_bar(true)
        .build(s, &diff_kit(k))
}

pub fn diff_workspace(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let split = s.diff_state.mode() == DiffMode::Split;
    let commits_open = s.diff_commits.menu_open && s.has_git_diff_scopes();
    let file_count = s.diff_state.files().len();
    let (adds, dels) = s
        .diff_state
        .files()
        .iter()
        .fold((0usize, 0usize), |(a, d), f| {
            (a + f.additions(), d + f.deletions())
        });

    let modes = segmented(
        "diff-mode-toggle",
        &[("diff-mode-unified", "Unified", false), ("diff-mode-split", "Split", true)],
        split,
        |s: &mut AppState, split, tx: &mut Tx| {
            tx.motion(rune::tok::motion::SNAPPY);
            set_diff_mode(s, split);
        },
        k,
    );

    let header = row()
        .key("diff-bar")
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .fill(c.bg_deep)
        .child(
            text(match file_count {
                0 if s.diff_load != DiffLoad::Settled => "Changes".to_owned(),
                0 => "No files changed".to_owned(),
                n => format!("{} changed", count_label(n, "file", "files")),
            })
            .font(k.ty.small_medium)
            .shrink()
            .min_w(0.0)
            .truncate()
            .color(c.text_muted),
        )
        .children((file_count > 0).then(|| diff_stat(adds, dels, k)))
        .children((file_count > 0 && matches!(s.diff_load, DiffLoad::Failed(_))).then(|| {
            status_text("Couldn’t refresh", c.warning.fg, k).key("diff-stale")
        }))
        .child(el().grow(1.0))
        .child(FindPanel::Diff.button(k))
        .child(refresh_icon_button(
            "diff-refresh",
            "Refresh diff",
            "Refreshing diff…",
            s.is_refresh_spinning(RefreshTarget::Diff),
            |s: &mut AppState| s.refresh_active_diff(),
            k,
        ))
        .child(modes);

    let body = if file_count == 0 {
        let (title, detail) = nothing_to_show(s);
        centered_status(
            None,
            title,
            detail,
            matches!(s.diff_load, DiffLoad::Failed(_)).then(|| {
                small_button("diff-retry", "Try again", ButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| s.refresh_active_diff())
                    .build(k)
            }),
            k,
        )
        .key("diff-empty")
        .grow(1.0)
        .min_h(0.0)
    } else {
        // Draggable changed-file chips so users can drag modified files straight to Finder / editors.
        let mut file_strip = row()
            .key("diff-drag-file-strip")
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(CHIP_GAP)
            .center_y()
            .fill(c.bg_deep)
            .flex_wrap();
        let files = s.diff_state.files();
        let shown = chips_that_fit(
            files.iter().map(|f| chip_width(leaf_of(f.path()), f.additions(), f.deletions())),
            s.right_panel_w.get() - 24.0,
        );
        for (idx, file) in files.iter().take(shown).enumerate() {
            let rel = file.path().to_owned();
            if rel.is_empty() {
                continue;
            }
            let leaf = leaf_of(&rel).to_owned();
            let rel_label = rel.clone();
            let drag_rel = rel.clone();
            let open_rel = rel;
            file_strip = file_strip.child(
                row()
                    .key(format!("diff-file-chip-{idx}"))
                    .role("button")
                    .px(7.0)
                    .py(3.0)
                    .gap(5.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .label(format!("Go to the changes in {rel_label}"))
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_01)
                    .hover_fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&drag_rel))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.scroll_diff_to_file(&open_rel, tx);
                    })
                    .child(
                        text(leaf)
                            .font(k.ty.small.mono())
                            .color(c.text_base),
                    )
                    .child(diff_stat(file.additions(), file.deletions(), k)),
            );
        }
        let more = files.len() - shown;
        let menu_open = more > 0 && s.diff_files_menu.is_some() && s.diff_files_menu == s.selected_thread;
        if more > 0 {
            file_strip = file_strip.child(
                row()
                    .key("diff-files-more")
                    .role("button")
                    .label(format!("Show {}", more_files(more)))
                    .px(7.0)
                    .py(3.0)
                    .gap(4.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .tab_stop(k)
                    .cursor(Cursor::Pointer)
                    .fill(if menu_open { c.layer_02 } else { Color::TRANSPARENT })
                    .hover_fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if menu_open {
                            s.diff_files_menu = None;
                        } else {
                            s.diff_files_menu = s.selected_thread.clone();
                            tx.focus("diff-files-menu", false);
                        }
                    })
                    .child(
                        text(format!("+{}", more_files(more)))
                            .font(k.ty.small_medium)
                            .color(c.text_muted),
                    )
                    .child(
                        icon(if menu_open { &ICON_CHEVRON_UP } else { &ICON_CHEVRON_DOWN }, 10.0)
                            .color(c.text_faint),
                    ),
            );
        }
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(file_strip)
            .child(Divider::horizontal().build(k))
            .children(s.is_diff_cut_short().then(|| {
                text("These changes are too long to show in full, so the end is missing.")
                    .key("diff-cut-short")
                    .w_full()
                    .px(12.0)
                    .py(7.0)
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap()
            }))
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(diff_lines(s, k))
                    .children(menu_open.then(|| files_menu(s, shown, k)).into_iter().flatten()),
            )
    };

    col()
        .key("diff-workspace")
        .focusable(true)
        .no_focus_ring()
        // Only change the default when crossing the breakpoint. Users can still
        // explicitly choose Split while docked, without a resize undoing the click.
        .on_layout(|s: &mut AppState, [_, _, width, _]| {
            if width < 720.0 {
                if s.wide_diff_mode.is_none() {
                    s.wide_diff_mode = Some(s.diff_state.mode());
                    s.diff_state.set_mode(DiffMode::Unified);
                }
            } else if let Some(mode) = s.wide_diff_mode.take() {
                s.diff_state.set_mode(mode);
            }
        })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(header)
        .children(scope_bar(s, k))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(Divider::horizontal().build(k))
                .children(FindPanel::Diff.bar(s, k))
                .child(body)
                .children(commits_open.then(|| commits_menu(s, k)).into_iter().flatten()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_take_two_lines_and_leave_room_for_the_rest() {
        let hundred = |n: usize| std::iter::repeat_n(100.0, n);
        // Four to a line of 430.
        assert_eq!(chips_that_fit(hundred(8), 430.0), 8);
        // One more, and the button takes the place of the last chip.
        assert_eq!(chips_that_fit(hundred(9), 430.0), 7);
        assert_eq!(chips_that_fit(hundred(400), 430.0), 7);
        assert_eq!(chips_that_fit(hundred(400), f32::INFINITY), 400);
        // However narrow the panel is, it names a file.
        assert_eq!(chips_that_fit(hundred(3), 80.0), 2);
        assert_eq!(chips_that_fit(hundred(0), 80.0), 0);
    }
}

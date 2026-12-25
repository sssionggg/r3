#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use rune::{
    Color, Cursor, El, GrowthSpec, ScrollSpec, Spring, Tx, col, el, icon, row, text,
};
use rune_kit::diff::{DiffLook, DiffMode, DiffView, FileDiff, FileStatus, FoldRow, Mark};
use rune_kit::{ButtonVariant, Divider, Kit, TextRole, file_icon};

use crate::app::{AppState, DiffLoad, RefreshTarget, set_diff_mode};
use crate::protocol::{BranchCommit, DiffScope, format_relative_time, short_sha};
use crate::ui::custom::list_row;
use crate::ui::files_view::FindPanel;
use crate::ui::line_notes::note_card;
use crate::ui::theme::{
    ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CHEVRON_UP, ICON_MAXIMIZE, SCROLL_FADE,
    TabStop as _, centered_status, count_label, diff_kit, elevate_floating, group_digits,
    h_hairline, is_dark, meta_font, meta_medium_font, mono_small, mono_tiny, num, pressable,
    refresh_icon_button, segmented, small_button, status_text, v_hairline,
};

const CHIP_GAP: f32 = 6.0;
/// Single compact row of chips before remaining files fold into the files popover.
const CHIP_LINES: usize = 1;
/// Below this panel width, the file chip strip collapses into a single `"N files ⌄"` button.
const NARROW_CHIPS_W: f32 = 380.0;
/// Room for the button that opens the overflow files popover.
const MORE_W: f32 = 92.0;
const MENU_ROW_H: f32 = 28.0;

fn leaf_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn more_files(n: usize) -> String {
    count_label(n, "file", "files")
}

/// Lines added and removed, omitting `+0` or `−0` when only one side changed.
fn compact_diff_stat(added: usize, removed: usize, k: &Kit) -> El {
    let c = &k.c;
    let mut out = row().gap(5.0).center_y().shrink_by(0.0);
    if added > 0 {
        out = out.child(num(
            format!("+{}", group_digits(added as u64)),
            meta_medium_font(k),
            c.success.fg,
        ));
    }
    if removed > 0 {
        out = out.child(num(
            format!("−{}", group_digits(removed as u64)),
            meta_medium_font(k),
            c.danger.fg,
        ));
    }
    if added == 0 && removed == 0 {
        out = out.child(num("0", meta_font(k), c.text_faint));
    }
    out
}

/// Blends `base` toward `hue` by `amount` in OKLab, matching `DiffLook::from_kit` line/gutter
/// tinting so custom word-diff trimming preserves exact theme harmony.
fn tint_oklab(base: Color, hue: Color, amount: f32) -> Color {
    let (a, b) = (base.to_oklab(), hue.to_oklab());
    let t = amount.clamp(0.0, 1.0);
    Color::from_oklab(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t))
}

/// Trims word-level diff highlight ranges so leading whitespace/indentation on a line is never
/// highlighted.
fn trimmed_word_changes(line_text: &str, changes: &[Range<usize>]) -> Vec<Range<usize>> {
    if changes.is_empty() || line_text.is_empty() {
        return Vec::new();
    }
    let indent_end = line_text
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let len = line_text.len();
    changes
        .iter()
        .filter_map(|r| {
            let start = r.start.max(indent_end).min(len);
            let end = r.end.min(len);
            (start < end).then_some(start..end)
        })
        .collect()
}

/// Strips leading-whitespace word-diff ranges once after parsing so `DiffView` renders native
/// O(1) word-diff spans without a per-line `.text_highlights(...)` scan over every hunk/line.
pub(crate) fn trim_diff_word_changes(files: &mut [FileDiff]) {
    for file in files {
        for hunk in &mut file.hunks {
            for line in &mut hunk.lines {
                if !line.changes.is_empty() {
                    line.changes = trimmed_word_changes(&line.text, &line.changes);
                }
            }
        }
    }
}

/// About how wide a file's chip is: its text is in one width of letter, and errs on the wide side.
fn chip_width(leaf: &str, additions: usize, deletions: usize) -> f32 {
    let side_digits = |n: usize| {
        if n > 0 {
            1 + group_digits(n as u64).len()
        } else {
            0
        }
    };
    let stats = match (side_digits(additions), side_digits(deletions)) {
        (0, 0) => 1,
        (a, b) => a + b,
    };
    let letters = leaf.chars().count() + stats;
    letters as f32 * 7.3 + 28.0
}

/// How many of the chips fit in `CHIP_LINES` lines of `room`, with the button for the rest.
fn chips_that_fit(widths: impl Iterator<Item = f32> + Clone, room: f32) -> usize {
    let fit = |last_line: f32| {
        let (mut line, mut x, mut n) = (1, 0.0, 0);
        for w in widths.clone() {
            let limit = if line == CHIP_LINES { last_line } else { room };
            if x + w > limit {
                if line == CHIP_LINES {
                    break;
                }
                if x > 0.0 {
                    line += 1;
                    x = 0.0;
                    if w > last_line {
                        break;
                    }
                } else {
                    break;
                }
            }
            x += w + CHIP_GAP;
            n += 1;
        }
        n
    };
    let all = widths.clone().count();
    if all == 0 {
        return 0;
    }
    if fit(room) == all {
        all
    } else if all == 1 {
        1
    } else {
        fit((room - MORE_W).max(0.0))
    }
}

/// The changed files after the first `skip`, over the diff, and what closes them on a press beside
/// them.
fn files_menu(s: &AppState, skip: usize, stats: std::rc::Rc<[(usize, usize)]>, k: &Kit) -> [El; 2] {
    let c = &k.c;
    let close = el()
        .key("diff-files-menu-outside")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.diff_files_menu = None);

    let mut names = std::collections::hash_map::DefaultHasher::new();
    for (file, &(adds, dels)) in s.diff_state.files().iter().zip(stats.iter()) {
        (file.path(), adds, dels).hash(&mut names);
    }
    let count = s.diff_state.files().len() - skip;
    let row_kit = crate::ui::custom::base_kit_rc(k);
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
                let (adds, dels) = stats
                    .get(skip + i)
                    .copied()
                    .unwrap_or_else(|| (file.additions(), file.deletions()));
                let built = menu_row(file.path(), adds, dels, &row_kit);
                list_row("diff-files-vlist", &format!("diff-file/{}", file.path()), built)
            },
        );
    let menu = elevate_floating(
        col()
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
            ),
        k,
    );
    [close, menu]
}

fn menu_row(path: &str, additions: usize, deletions: usize, k: &Kit) -> El {
    let c = &k.c;
    let leaf = leaf_of(path);
    let folder = path[..path.len() - leaf.len()].trim_end_matches('/').to_owned();
    let open = path.to_owned();
    let drag_rel = path.to_owned();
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
    .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&drag_rel))
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        s.scroll_diff_to_file(&open, tx);
    })
    .child(text(leaf.to_owned()).font(mono_small(k)).color(c.text_base).shrink_by(0.0))
    .child(
        text(folder)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(meta_font(k))
            .color(c.text_faint)
            .truncate(),
    )
    .child(compact_diff_stat(additions, deletions, k))
}

/// Inline scope strip mounted directly inside `diff-bar` so no separate stacked scope bar eats
/// vertical viewport height.
fn inline_scope_controls(s: &AppState, k: &Kit) -> Option<El> {
    let turns = s.checkpoint_turns();
    let commits = s.has_git_diff_scopes();
    if turns.is_empty() && !commits {
        return None;
    }
    let c = &k.c;
    let pill = |scope: DiffScope| {
        let (key, label) = match &scope {
            DiffScope::Turn(n) => (format!("diff-turn/{n}"), scope.title()),
            DiffScope::Uncommitted => ("diff-uncommitted".to_owned(), scope.title()),
            _ => ("diff-all".to_owned(), "All".to_owned()),
        };
        let active = s.diff_scope == scope;
        row()
            .key(key)
            .role("button")
            .label(label.clone())
            .a11y_selected(active)
            .tab_stop(k)
            .h(24.0)
            .px(7.0)
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if active { c.layer_02 } else { Color::TRANSPARENT })
            .hover_fill(if active { c.layer_02 } else { c.hover })
            .border(1.0, if active { c.border_weak } else { Color::TRANSPARENT })
            .on_press(move |s: &mut AppState| s.select_diff_scope(scope.clone()))
            .child(
                text(label)
                    .font(if active { meta_medium_font(k) } else { meta_font(k) })
                    .color(if active { c.text_strong } else { c.text_muted }),
            )
    };
    Some(
        row()
            .key("diff-scope")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(2.0)
            .center_y()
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
    let btn_k = crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_META_BTN, |k| {
        let mut out = k.clone();
        out.ty.small_medium = meta_medium_font(k);
        out
    });
    small_button("diff-commit", label, scope_variant(active || open))
        .trailing_with(move |color| icon(chevron, 10.0).color(color))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.toggle_diff_commits();
            if s.diff_commits.menu_open {
                tx.focus("diff-commits-menu", false);
            }
        })
        .build(&btn_k)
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
    let menu = elevate_floating(
        col()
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
            .focusable(true)
            .no_focus_ring()
            .on_key(|s: &mut AppState, ev, _| {
                let escape = ev.key == rune::Key::Escape;
                if escape {
                    s.diff_commits.menu_open = false;
                }
                escape
            }),
        k,
    );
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
    let row_kit = crate::ui::custom::base_kit_rc(k);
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
    let dk = diff_kit(k);
    let dark = is_dark(&dk);
    let bg = dk.c.bg_base;
    let add_hue = dk.role_color(TextRole::Added);
    let del_hue = dk.role_color(TextRole::Removed);
    let add_line = tint_oklab(bg, add_hue, if dark { 0.13 } else { 0.10 });
    let add_gutter = tint_oklab(bg, add_hue, if dark { 0.20 } else { 0.17 });
    let del_line = tint_oklab(bg, del_hue, if dark { 0.13 } else { 0.10 });
    let del_gutter = tint_oklab(bg, del_hue, if dark { 0.20 } else { 0.17 });
    let add_word = add_hue.alpha(if dark { 0.24 } else { 0.22 });
    let del_word = del_hue.alpha(if dark { 0.26 } else { 0.22 });

    let look = DiffLook::from_kit(&dk)
        .header(k.c.layer_01)
        .border(k.c.border_weak)
        .added(add_line, add_gutter, add_word)
        .removed(del_line, del_gutter, del_word);

    let card_kit = crate::ui::custom::base_kit_rc(k);
    let header_kit = std::rc::Rc::clone(&card_kit);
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
        .look(look)
        .header_height(36.0)
        .file_header(move |s: &AppState, f, collapsed| {
            let Some(file) = s.diff_state.files().get(f) else {
                return el();
            };
            let c = &header_kit.c;
            let path = file.path().to_owned();
            let leaf = leaf_of(&path).to_owned();
            let dir = path[..path.len() - leaf.len()].trim_end_matches('/').to_owned();
            let renamed_from = file
                .old_path
                .as_deref()
                .filter(|old| !old.is_empty() && *old != path.as_str())
                .map(str::to_owned);
            let mode_change = match (&file.old_mode, &file.new_mode) {
                (Some(a), Some(b)) if a != b => Some(format!("{a} → {b}")),
                _ => None,
            };
            let drag_path = path.clone();
            let toggle_label = format!(
                "{} {path}",
                if collapsed { "Expand" } else { "Collapse" }
            );
            let adds = file.additions();
            let dels = file.deletions();
            let status_badge = match file.status {
                FileStatus::Added => Some(("Added", c.success.fg)),
                FileStatus::Deleted => Some(("Deleted", c.danger.fg)),
                FileStatus::Renamed => Some(("Renamed", c.warning.fg)),
                FileStatus::Copied => Some(("Copied", c.text_muted)),
                FileStatus::Modified => None,
            };
            let has_line_stats = adds > 0 || dels > 0;
            col()
                .key(format!("diff-file-header/{path}"))
                .w_full()
                .h_full()
                .fill(c.layer_01)
                .border_sides([if f > 0 { 1.0 } else { 0.0 }, 0.0, 1.0, 0.0], c.border_weak)
                .child(
                    row()
                        .role("button")
                        .label(toggle_label)
                        .expanded(!collapsed)
                        .w_full()
                        .grow(1.0)
                        .min_w(0.0)
                        .px(10.0)
                        .gap(7.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.hover)
                        .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&drag_path))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            let stuck = s.diff_state.sticky_file() == Some(f);
                            let next = !s.diff_state.collapsed(f);
                            s.diff_state.set_collapsed(f, next);
                            if stuck {
                                s.diff_state.scroll_to_file(f, tx);
                            }
                        })
                        .child(
                            icon(
                                if collapsed { &ICON_CHEVRON_RIGHT } else { &ICON_CHEVRON_DOWN },
                                11.0,
                            )
                            .color(c.icon_muted)
                            .shrink_by(0.0),
                        )
                        .child(icon(file_icon(&leaf), 13.0).color(c.icon_muted).shrink_by(0.0))
                        .children(renamed_from.map(|old| {
                            text(format!("{old} →"))
                                .font(meta_font(&header_kit))
                                .color(c.text_faint)
                                .shrink()
                                .min_w(0.0)
                                .truncate_head()
                        }))
                        .child(
                            text(leaf)
                                .font(mono_small(&header_kit))
                                .color(c.text_strong)
                                .shrink_by(0.0),
                        )
                        .children((!dir.is_empty()).then(|| {
                            text(dir)
                                .font(meta_font(&header_kit))
                                .color(c.text_faint)
                                .shrink()
                                .min_w(0.0)
                                .truncate_head()
                        }))
                        .children(status_badge.map(|(lbl, col)| {
                            text(lbl)
                                .font(meta_medium_font(&header_kit))
                                .color(col)
                                .shrink_by(0.0)
                        }))
                        .children(mode_change.map(|modes| {
                            text(modes)
                                .font(mono_tiny(&header_kit))
                                .color(c.text_faint)
                                .shrink_by(0.0)
                        }))
                        .child(el().grow(1.0))
                        .children(has_line_stats.then(|| compact_diff_stat(adds, dels, &header_kit))),
                )
        })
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
        .build(s, &dk)
}

pub fn diff_workspace(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let split = s.diff_state.mode() == DiffMode::Split;
    let commits_open = s.diff_commits.menu_open && s.has_git_diff_scopes();
    let files = s.diff_state.files();
    let file_count = files.len();
    let panel_w = s.right_panel_w.get();
    let narrow_chips = panel_w < NARROW_CHIPS_W;
    let file_stats: std::rc::Rc<[(usize, usize)]> = files
        .iter()
        .map(|f| (f.additions(), f.deletions()))
        .collect::<Vec<_>>()
        .into();
    let (adds, dels) = file_stats
        .iter()
        .fold((0usize, 0usize), |(a, d), &(fa, fd)| (a + fa, d + fd));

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

    let narrow_split = split
        && s.wide_diff_mode.is_some()
        && s.is_right_panel_open()
        && !s.is_right_panel_maximized();

    let scope_inline = inline_scope_controls(s, k);
    let collapsed_files_menu_open = narrow_chips
        && file_count > 0
        && s.diff_files_menu.is_some()
        && s.diff_files_menu == s.selected_thread;

    let files_summary_or_btn = if narrow_chips && file_count > 0 {
        row()
            .key("diff-files-more")
            .role("button")
            .label(format!("Show {}", more_files(file_count)))
            .h(24.0)
            .px(8.0)
            .gap(4.0)
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .fill(if collapsed_files_menu_open { c.layer_02 } else { c.layer_01 })
            .hover_fill(c.layer_02)
            .border(1.0, c.border_weak)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if collapsed_files_menu_open {
                    s.diff_files_menu = None;
                } else {
                    s.diff_files_menu = s.selected_thread.clone();
                    tx.focus("diff-files-menu", false);
                }
            })
            .child(
                text(more_files(file_count))
                    .font(meta_medium_font(k))
                    .color(c.text_base),
            )
            .child(
                icon(
                    if collapsed_files_menu_open { &ICON_CHEVRON_UP } else { &ICON_CHEVRON_DOWN },
                    10.0,
                )
                .color(c.text_faint),
            )
    } else {
        text(match file_count {
            0 if s.diff_load != DiffLoad::Settled => "Changes".to_owned(),
            0 => "No files changed".to_owned(),
            n if scope_inline.is_some() => count_label(n, "file", "files"),
            n => format!("{} changed", count_label(n, "file", "files")),
        })
        .font(meta_medium_font(k))
        .shrink_by(if scope_inline.is_some() { 0.0 } else { 1.0 })
        .min_w(0.0)
        .truncate()
        .color(c.text_muted)
    };

    let mut header = row()
        .key("diff-bar")
        .w_full()
        .h(38.0)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .fill(c.bg_deep);
    if let Some(scope) = scope_inline {
        header = header.child(scope);
        if file_count > 0 {
            header = header
                .child(v_hairline(k).key("diff-scope-div").h(14.0).shrink_by(0.0))
                .child(files_summary_or_btn)
                .children(
                    (!narrow_chips && panel_w >= 560.0).then(|| compact_diff_stat(adds, dels, k)),
                );
        }
    } else {
        header = header
            .child(files_summary_or_btn)
            .children((file_count > 0).then(|| compact_diff_stat(adds, dels, k)))
            .child(el().grow(1.0));
    }
    let header = header
        .children((file_count > 0 && matches!(s.diff_load, DiffLoad::Failed(_))).then(|| {
            status_text("Couldn’t refresh", c.warning.fg, k).key("diff-stale")
        }))
        .child(FindPanel::Diff.button(k))
        .child(refresh_icon_button(
            "diff-refresh",
            "Refresh diff",
            "Refreshing diff…",
            s.is_refresh_spinning(RefreshTarget::Diff),
            |s: &mut AppState| s.refresh_active_diff(),
            k,
        ))
        .children(narrow_split.then(|| {
            small_button("diff-expand-split", "Expand", ButtonVariant::Outline)
                .icon(&ICON_MAXIMIZE)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.wide_diff_mode = Some(DiffMode::Split);
                    s.toggle_right_panel_maximized();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .shrink_by(0.0)
        }))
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
    } else if narrow_chips {
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .children(s.is_diff_cut_short().then(|| {
                text("These changes are too long to show in full, so the end is missing.")
                    .key("diff-cut-short")
                    .w_full()
                    .px(12.0)
                    .py(7.0)
                    .font(meta_font(k))
                    .color(c.text_muted)
                    .wrap()
            }))
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(diff_lines(s, k))
                    .children(
                        collapsed_files_menu_open
                            .then(|| files_menu(s, 0, std::rc::Rc::clone(&file_stats), k))
                            .into_iter()
                            .flatten(),
                    ),
            )
    } else {
        // Single-line draggable changed-file chips so users can drag modified files straight to
        // Finder / editors without burning vertical height on multi-row chip stacks.
        let mut file_strip = row()
            .key("diff-drag-file-strip")
            .w_full()
            .px(10.0)
            .py(5.0)
            .gap(CHIP_GAP)
            .center_y()
            .fill(c.bg_deep);
        let shown = chips_that_fit(
            files
                .iter()
                .zip(file_stats.iter())
                .map(|(f, &(fa, fd))| chip_width(leaf_of(f.path()), fa, fd)),
            panel_w - 20.0,
        );
        for (idx, (file, &(fa, fd))) in files
            .iter()
            .zip(file_stats.iter())
            .take(shown)
            .enumerate()
        {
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
                    .shrink_by(0.0)
                    .label(format!("Go to the changes in {rel_label}"))
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_01)
                    .hover_fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&drag_rel))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.scroll_diff_to_file(&open_rel, tx);
                    })
                    .child(text(leaf).font(mono_small(k)).color(c.text_base))
                    .child(compact_diff_stat(fa, fd, k)),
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
                    .shrink_by(0.0)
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
                        text(if shown == 0 {
                            more_files(more)
                        } else {
                            format!("+{}", more_files(more))
                        })
                            .font(meta_medium_font(k))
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
            .child(h_hairline(k))
            .children(s.is_diff_cut_short().then(|| {
                text("These changes are too long to show in full, so the end is missing.")
                    .key("diff-cut-short")
                    .w_full()
                    .px(12.0)
                    .py(7.0)
                    .font(meta_font(k))
                    .color(c.text_muted)
                    .wrap()
            }))
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(diff_lines(s, k))
                    .children(
                        menu_open
                            .then(|| files_menu(s, shown, std::rc::Rc::clone(&file_stats), k))
                            .into_iter()
                            .flatten(),
                    ),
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
    fn chips_take_one_line_and_leave_room_for_the_rest() {
        let hundred = |n: usize| std::iter::repeat_n(100.0, n);
        // Four to a line of 430.
        assert_eq!(chips_that_fit(hundred(4), 430.0), 4);
        // One more, and the button takes the place of the last chip.
        assert_eq!(chips_that_fit(hundred(5), 430.0), 3);
        assert_eq!(chips_that_fit(hundred(400), 430.0), 3);
        assert_eq!(chips_that_fit(hundred(400), f32::INFINITY), 400);
        // When even a single chip cannot fit alongside the overflow menu, fall back to the menu.
        assert_eq!(chips_that_fit(hundred(3), 80.0), 0);
        // A lone file still renders its chip.
        assert_eq!(chips_that_fit(hundred(1), 80.0), 1);
        assert_eq!(chips_that_fit(hundred(0), 80.0), 0);
    }

    #[test]
    fn word_diff_highlights_skip_leading_indentation() {
        assert_eq!(trimmed_word_changes("    let x = 1;", &[0..4, 8..9]), vec![8..9]);
        assert_eq!(
            trimmed_word_changes("\t\tfoo(bar)", std::slice::from_ref(&(0..5))),
            vec![2..5]
        );
        assert_eq!(
            trimmed_word_changes("    ", std::slice::from_ref(&(0..4))),
            Vec::<Range<usize>>::new()
        );
        assert_eq!(
            trimmed_word_changes("abc", std::slice::from_ref(&(0..3))),
            vec![0..3]
        );
        let mut files = vec![FileDiff::from_texts("a.rs", "    let a = 1;\n", "        let b = 1;\n")];
        trim_diff_word_changes(&mut files);
        for line in &files[0].hunks[0].lines {
            let indent = line.text.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
            for range in &line.changes {
                assert!(range.start >= indent, "change {range:?} overlapped indent {indent}");
            }
        }
    }
}

#![forbid(unsafe_code)]

//! Asks what to commit, and where, before anything is committed or pushed.

use std::borrow::Cow;
use std::hash::{Hash, Hasher};

use rune::{Cursor, El, GrowthSpec, ScrollSpec, Spring, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Callout, Dialog, Kit, TextArea};

use crate::app::{AppState, COMMIT_MESSAGE_FIELD};
use crate::protocol::VcsWorkingFile;
use crate::ui::custom::list_row;
use crate::ui::theme::{
    Button, ICON_BRANCH, TabStop as _, check_box, count_label, diff_stat, field_kit, meta_text, small_button,
};

const FILE_ROW_H: f32 = 28.0;
/// Files on screen before their list scrolls.
const FILES_VISIBLE: f32 = 8.5;

fn file_row(file: &VcsWorkingFile, picked: bool, k: &Kit) -> El {
    let c = &k.c;
    // The name first, as in the Git panel: a long path cut at the end would hide it.
    let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", file.path.as_str()));
    let path = file.path.clone();
    row()
        .key(format!("confirm-commit-file/{}", file.path))
        .role("checkbox")
        .label(file.path.clone())
        .checked(picked)
        .w_full()
        .h(FILE_ROW_H)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .tab_stop(k)
        .on_press(move |s: &mut AppState| s.toggle_commit_file(&path))
        .child(check_box(picked, k))
        .child(
            text(name.to_owned())
                .font(k.ty.small.mono())
                .color(if picked { c.text_base } else { c.text_muted })
                .shrink()
                .truncate(),
        )
        .child(
            text(dir.to_owned())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small.mono())
                .color(c.text_faint)
                .truncate(),
        )
        .child(diff_stat(file.insertions, file.deletions, k).shrink_by(0.0))
}

fn files_section(s: &AppState, k: &Kit) -> Option<El> {
    let c = &k.c;
    let tree = &s.vcs_status.as_ref()?.working_tree;
    let files = s.commit_files();
    if files.is_empty() {
        let count = tree.file_count.filter(|n| *n > 0)?;
        return Some(
            text(format!(
                "{}, too many to list here. All of them are committed.",
                count_label(count, "changed file", "changed files"),
            ))
            .key("confirm-commit-files-omitted")
            .font(k.ty.small)
            .color(c.text_muted)
            .wrap(),
        );
    }
    let picked = s.picked_commit_files().len();
    let all = picked == files.len();
    let mut version = std::collections::hash_map::DefaultHasher::new();
    for file in files {
        (&file.path, file.insertions, file.deletions).hash(&mut version);
    }
    s.pending_commit.as_ref()?.left_out.hash(&mut version);
    let row_kit = k.clone();
    let list = col()
        .key("confirm-commit-files")
        .w_full()
        .growth(GrowthSpec { spring: Spring::NONE, edge: rune::edge::NO_MASK })
        .virtual_rows_version(version.finish())
        .virtual_rows(
            files.len(),
            FILE_ROW_H,
            move |s: &AppState, i| {
                let path = s.commit_files().get(i).map_or("", |f| f.path.as_str());
                Cow::Owned(format!("confirm-commit-file/{path}"))
            },
            move |s: &AppState, i| {
                let Some(file) = s.commit_files().get(i) else { return el() };
                let picked = s
                    .pending_commit
                    .as_ref()
                    .is_some_and(|pending| !pending.left_out.contains(&file.path));
                let built = file_row(file, picked, &row_kit);
                list_row("confirm-commit-files", &format!("confirm-commit-file/{}", file.path), built)
            },
        );
    Some(
        col()
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(text("Files").font(k.ty.small_medium).color(c.text_muted))
                    .child(
                        meta_text(
                            if all {
                                format!("All {}", files.len())
                            } else {
                                format!("{picked} of {}", files.len())
                            },
                            k,
                        )
                        .key("confirm-commit-count"),
                    )
                    .child(el().grow(1.0))
                    .child(
                        small_button(
                            "confirm-commit-toggle-all",
                            if all { "Choose none" } else { "Choose all" },
                            ButtonVariant::Ghost,
                        )
                        .on_press(|s: &mut AppState| s.toggle_all_commit_files())
                        .build(k),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .h((files.len() as f32).min(FILES_VISIBLE) * FILE_ROW_H + 2.0)
                    .radius(k.radius.md)
                    .border(1.0, c.border_base)
                    .clip_rounded(k.radius.md)
                    .child(
                        col()
                            .key("confirm-commit-files-scroll")
                            .w_full()
                            .h_full()
                            .scroll(ScrollSpec { stick_bottom: false })
                            .child(list),
                    ),
            ),
    )
}

pub fn mount_confirm_commit(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let (Some(pending), Some(plan)) = (&s.pending_commit, s.commit_plan()) else {
        return;
    };
    let c = &k.c;
    let mut body = col().w_full().gap(14.0).child(
        row()
            .key("confirm-commit-branch")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(icon(&ICON_BRANCH, 13.0).color(c.icon_muted))
            .child(
                text(plan.branch.clone().unwrap_or_else(|| "No branch".to_owned()))
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small_medium.mono())
                    .color(c.text_base)
                    .truncate(),
            )
            .children(plan.on_default.then(|| meta_text("Default branch", k))),
    );
    if let Some((title, why)) = &plan.warning {
        let mut callout = Callout::warning().title(title.clone()).description(why.clone());
        if let Some(now) = &plan.moved_to {
            callout = callout.action(
                small_button(
                    "confirm-commit-use-branch",
                    match now {
                        Some(now) => format!("Continue on {now}"),
                        None => "Continue without a branch".to_owned(),
                    },
                    ButtonVariant::Neutral,
                )
                .on_press(|s: &mut AppState| s.accept_moved_branch())
                .build(k),
            );
        }
        body = body.child(callout.build(k).key("confirm-commit-warning"));
    }
    body = body.children(plan.note.as_ref().map(|note| {
        text(note.clone())
            .key("confirm-commit-note")
            .font(k.ty.ui)
            .color(c.text_muted)
            .wrap()
    }));
    if plan.dirty {
        body = body
            .child(
                TextArea::new(&pending.message)
                    .width(None)
                    .label("Commit message")
                    .placeholder("Commit message, or leave blank to have one written")
                    .auto_grow(2, 6)
                    .return_inserts_newline(true)
                    .on_edit(|s: &mut AppState| s.commit_dialog_message())
                    .on_submit(|s: &mut AppState, _: &mut Tx| s.confirm_commit_default())
                    .build(&field_kit(k))
                    .key(COMMIT_MESSAGE_FIELD)
                    .w_full(),
            )
            .children(files_section(s, k));
    }

    let (blocked, button) = if plan.prefers_new_branch {
        (&plan.new_branch_blocked, "confirm-commit-new-branch")
    } else {
        (&plan.here_blocked, "confirm-commit-btn")
    };
    let mut footer = row().w_full().gap(8.0).center_y().child(
        text(blocked.clone().unwrap_or_else(|| "⌘↩".to_owned()))
            .key("confirm-commit-hint")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.small)
            .color(if blocked.is_some() { c.text_muted } else { c.text_faint })
            .truncate(),
    );
    footer = footer.child(
        Button::new("Cancel")
            .variant(ButtonVariant::Neutral)
            .on_press(AppState::cancel_commit)
            .build(k)
            .press_on_return()
            .key("confirm-commit-cancel"),
    );
    let look = |key: &str| {
        if key == button { ButtonVariant::Contrast } else { ButtonVariant::Outline }
    };
    let here = Button::new(plan.here_label.clone())
        .variant(look("confirm-commit-btn"))
        .disabled(plan.here_blocked.is_some())
        .on_press(|s: &mut AppState| s.confirm_commit(false))
        .build(k)
        .press_on_return()
        .key("confirm-commit-btn");
    let new_branch = plan.new_branch_label.map(|label| {
        Button::new(label)
            .variant(look("confirm-commit-new-branch"))
            .disabled(plan.new_branch_blocked.is_some())
            .on_press(|s: &mut AppState| s.confirm_commit(true))
            .build(k)
            .press_on_return()
            .key("confirm-commit-new-branch")
    });
    // The better choice is last, where the eye ends up.
    footer = if plan.prefers_new_branch {
        footer.child(here).children(new_branch)
    } else {
        footer.children(new_branch).child(here)
    };

    Dialog::new("confirm-commit", plan.title)
        .open(true)
        .width(580.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::cancel_commit)
        .build(k, layer);
}

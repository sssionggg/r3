#![forbid(unsafe_code)]

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, Key, LineFill, ScrollSpec, SurfaceFit, Tx, col, el, icon, row, text};
use rune_kit::{
    ButtonVariant, CodeEditor, CodeView, ControlSize, Divider, IconButton,
    IconButtonVariant, Kit, Placement, TextInput, Tree, TreeItem, TreeStyle, file_icon,
};

use crate::app::{AppState, FileTreeNode, FolderNote, RefreshTarget};
use crate::protocol::{format_byte_size, language_for_path};
use crate::ui::theme::{
    CONTROL_H_SM, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, ICON_CLOSE, ICON_COPY, ICON_FILE_TREE,
    ICON_FOLDER, ICON_IMAGE, ICON_PEN, ICON_SEARCH, ICON_WRAP_TEXT, TabStop as _, centered_status,
    code_kit, count_label, group_label, icon_tooltip, loading_spinner, meta_font, meta_medium_font,
    meta_text, num, pressable, refresh_icon_button, scroll_pane, small_button, status_dot,
    status_text,
};

#[derive(Clone, Copy)]
pub(super) enum FindPanel {
    Files,
    Diff,
}

impl FindPanel {
    fn prefix(self) -> &'static str {
        match self {
            Self::Files => "files-find",
            Self::Diff => "diff-find",
        }
    }

    fn close(self, s: &mut AppState) {
        match self {
            Self::Files => s.close_files_find(),
            Self::Diff => s.close_diff_find(),
        }
    }

    fn step(self, s: &mut AppState, delta: isize, tx: &mut Tx) {
        match self {
            Self::Files => s.step_files_find(delta, tx),
            Self::Diff => s.step_diff_find(delta, tx),
        }
    }

    pub(super) fn button(self, k: &Kit) -> El {
        let label = match self {
            Self::Files => "Find in file",
            Self::Diff => "Find in diff",
        };
        icon_tooltip(
            IconButton::new(&ICON_SEARCH)
                .label(label)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| match self {
                    Self::Files => s.open_files_find(),
                    Self::Diff => s.open_diff_find(),
                })
                .build(k),
            self.prefix(),
            label,
            None,
            Placement::Bottom,
        )
    }

    pub(super) fn bar(self, s: &AppState, k: &Kit) -> Option<El> {
        let (query, count, empty) = match self {
            Self::Files if s.files_find.open => (
                &s.files_find.query,
                s.files_find.count_label(),
                s.files_find.matches.is_empty(),
            ),
            Self::Diff if s.diff_find.open => (
                &s.diff_find.query,
                s.diff_find.count_label(),
                s.diff_find.matches.is_empty(),
            ),
            _ => return None,
        };
        let prefix = self.prefix();
        let input = TextInput::new(query)
            .plain()
            .width(None)
            .placeholder("Find…")
            .on_edit(move |s: &mut AppState| match self {
                Self::Files => &mut s.files_find.query,
                Self::Diff => &mut s.diff_find.query,
            })
            .on_change(move |s: &mut AppState, tx| self.step(s, 0, tx))
            .on_submit(move |s: &mut AppState, tx: &mut Tx| {
                self.step(s, if tx.mods().shift { -1 } else { 1 }, tx);
            })
            .on_key_preview(move |s: &mut AppState, ev, _| {
                if ev.key == Key::Escape {
                    self.close(s);
                    return true;
                }
                false
            })
            .build(k)
            .key(format!("{prefix}-input"))
            .grow(1.0)
            .shrink()
            .min_w(0.0);
        let control = |glyph, name: &'static str, label: &'static str, delta: isize| {
            IconButton::new(glyph)
                .label(label)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(empty && delta != 0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if delta == 0 {
                        self.close(s);
                    } else {
                        self.step(s, delta, tx);
                        tx.focus(format!("{prefix}-input"), false);
                    }
                })
                .build(k)
                .key(format!("{prefix}-{name}"))
        };
        Some(
            row()
                .key(format!("{prefix}-bar"))
                .w_full()
                .h(34.0)
                .px(8.0)
                .gap(4.0)
                .center_y()
                .fill(k.c.layer_01)
                .child(icon(&ICON_SEARCH, 13.0).color(k.c.icon_muted))
                .child(input)
                .child(
                    text(count)
                        .key(format!("{prefix}-count"))
                        .font(k.ty.small)
                        .color(if empty {
                            k.c.warning.fg
                        } else {
                            k.c.text_muted
                        }),
                )
                .child(control(&ICON_CHEVRON_UP, "prev", "Previous match", -1))
                .child(control(&ICON_CHEVRON_DOWN, "next", "Next match", 1))
                .child(control(&ICON_CLOSE, "close", "Close find", 0)),
        )
    }
}

/// Search matches listed at once.
const MATCHES_SHOWN: usize = 40;

/// The edge between the tree and the open file, which is dragged to share the panel between them.
fn tree_resize_handle(k: &Kit) -> El {
    row()
        .key("files-tree-resize-div")
        .role("separator")
        .label("Resize file tree")
        .w(6.0)
        .shrink_by(0.0)
        .items_stretch()
        .fill(k.c.bg_deep)
        .hover_fill(k.c.border_focus.alpha(0.55))
        .cursor(Cursor::ResizeColumn)
        .on_drag(|s: &mut AppState, drag, _| {
            if drag.phase == rune::Phase::Down {
                if drag.clicks == 2 {
                    s.files_tree_w = None;
                }
                drag.data = s.files_tree_width();
            } else if drag.dx != 0.0 {
                s.resize_files_tree(drag.data + drag.dx);
            }
        })
        .child(Divider::vertical().build(k))
}

/// Asks which text to keep when someone else changed the file that is being edited.
fn changed_on_disk_strip(k: &Kit) -> El {
    let c = &k.c;
    // The files pane is narrow, so the choices go under the text.
    col()
        .key("file-changed-on-disk")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(c.layer_01)
        .child(
            text("This file changed on disk while you were editing it.")
                .w_full()
                .font(k.ty.small)
                .color(c.warning.fg)
                .wrap(),
        )
        .child(
            row()
                .gap(6.0)
                .flex_wrap()
                .child(
                    small_button("file-use-disk", "Use the version on disk", ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| {
                            s.discard_file_edits();
                            s.update_files_find();
                        })
                        .build(k),
                )
                .child(
                    small_button("file-overwrite", "Overwrite with mine", ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.overwrite_changed_file())
                        .build(k),
                ),
        )
}

/// The workspace's folders and files. Folders load as they are opened.
fn file_tree(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    if s.file_tree.model.is_empty() {
        let root_loading = matches!(s.file_tree.root_note(), Some(FolderNote::Loading));
        let (title, hint) = match s.file_tree.root_note() {
            Some(FolderNote::Loading) => ("Loading files…", ""),
            Some(FolderNote::Empty) => ("This folder is empty", ""),
            Some(FolderNote::Failed) => {
                ("Couldn't list the files", "Press Refresh to try again.")
            }
            None => ("No files listed", "Select a thread in a project, then press Refresh."),
        };
        let heading = if root_loading {
            row()
                .gap(7.0)
                .center_y()
                .child(loading_spinner(13.0, c.text_muted))
                .child(text(title).font(k.ty.ui_medium).color(c.text_muted))
        } else {
            text(title).font(k.ty.ui_medium).color(c.text_muted)
        };
        let mut empty = col()
            .key("files-tree-empty")
            .w_full()
            .px(12.0)
            .py(14.0)
            .gap(4.0)
            .child(heading);
        if !hint.is_empty() {
            empty = empty.child(text(hint).font(k.ty.small).color(c.text_faint).wrap());
        }
        return empty;
    }

    let mut style = TreeStyle::from_kit(k);
    style.selected = c.layer_02;
    style.indent = 12.0;
    let (folder, file, dim) = (c.icon_base, c.icon_muted, c.text_faint);
    let note_font = k.ty.small;
    Tree::new(
        |s: &AppState| &s.file_tree.model,
        |s: &mut AppState| &mut s.file_tree.model,
        FileTreeNode::label,
    )
    .name("Files")
    .style(style)
    .row(move |node, _| {
        let mut item = TreeItem::new(node.name.clone());
        item = if node.dir {
            item.icon(&ICON_FOLDER).icon_color(folder)
        } else {
            item.icon(file_icon(&node.name)).icon_color(file)
        };
        if node.ignored {
            item = item.label_color(dim).icon_color(dim);
        }
        if let Some(note) = node.note {
            let trailing = match note {
                FolderNote::Loading => row()
                    .gap(5.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(loading_spinner(11.0, dim))
                    .child(text("Loading…").font(note_font).color(dim).shrink_by(0.0)),
                FolderNote::Empty => text("Empty").font(note_font).color(dim).shrink_by(0.0),
                FolderNote::Failed => text("Can't open").font(note_font).color(dim).shrink_by(0.0),
            };
            item = item.trailing(trailing);
        }
        item
    })
    .open_on_click(true)
    .drag_out(|s: &AppState, path| s.drag_item_for_workspace_file(path))
    .on_open(|s: &mut AppState, path, _| s.open_workspace_file(path.to_owned()))
    .on_toggle(|s: &mut AppState, path, open, _| s.set_workspace_folder_open(path, open))
    .scroll_bar(true)
    .build(s, k)
    .w_full()
    .grow(1.0)
    .min_h(0.0)
    .px(6.0)
    .py(6.0)
}

fn search_results(s: &AppState, k: &Kit) -> El {
    let mut vh = crate::ui::theme::FastHasher::new();
    crate::ui::theme::is_dark(k).hash(&mut vh);
    s.selected_file.hash(&mut vh);
    s.file_search_matches.len().hash(&mut vh);
    for m in s.file_search_matches.iter().take(MATCHES_SHOWN) {
        m.path.hash(&mut vh);
        m.line_number.hash(&mut vh);
        m.line_content.hash(&mut vh);
    }
    let ver = vh.finish();
    let list_content = crate::ui::custom::memo("files-search-results", ver, || {
        let c = &k.c;
        let mut list_content = col().w_full().px(8.0).py(8.0).gap(3.0);
        list_content = list_content.child(
            row()
                .w_full()
                .px(6.0)
                .py(4.0)
                .gap(6.0)
                .center_y()
                .child(match s.file_search_matches.len() {
                    0 => text("No file contains that.").font(k.ty.small).color(c.text_muted).wrap(),
                    n => group_label("Matches", Some(n), k),
                }),
        );

        for (idx, m) in s.file_search_matches.iter().take(MATCHES_SHOWN).enumerate() {
            let path_click = m.path.clone();
            let line_click = m.line_number;
            let path_drag = m.path.clone();
            let active = s.selected_file.as_deref() == Some(m.path.as_str());
            let mut item = pressable(col(), active, k)
                .key(format!("file-match-{idx}"))
                .role("button")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(2.0)
                .radius(k.radius.sm)
                .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&path_drag))
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                    s.open_workspace_file_at_line(path_click.clone(), line_click);
                    s.apply_pending_layout_effects(tx);
                });
            item = item
                .child(
                    text(format!("{}:{}", m.path, m.line_number))
                        .font(k.ty.small.mono())
                        .color(c.text_base)
                        .truncate_head(),
                )
                .child(
                    text(m.line_content.trim().to_owned())
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                );
            list_content = list_content.child(item);
        }
        if s.file_search_matches.len() > MATCHES_SHOWN {
            list_content = list_content.child(row().px(6.0).py(4.0).child(
                meta_text(format!("Showing the first {MATCHES_SHOWN}. Search for something longer to narrow it down."), k).wrap(),
            ));
        }
        list_content
    });

    scroll_pane(
        "files-list-area",
        "files-list-scroll",
        col().scroll(ScrollSpec::default()).child(list_content),
        k,
    )
}

/// Computes the byte range covering 0-based inclusive logical lines `start_line..=end_line`
/// in O(1) using precomputed `line_starts`.
fn byte_range_for_lines(
    src: &str,
    line_starts: &[usize],
    start_line: usize,
    end_line: usize,
) -> Option<(usize, usize)> {
    if src.is_empty() {
        return None;
    }
    let start = *line_starts.get(start_line)?;
    let end = line_starts
        .get(end_line + 1)
        .map_or(src.len(), |next| next.saturating_sub(1))
        .max(start);
    Some((start, end))
}

pub fn files_workspace(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    s.file_view_line_px.set(k.ty.mono.line_px());

    // Left pane: folder tree & content search
    // A worktree's own folder has a generated name, so the project names the tree.
    let root_name = s
        .active_thread()
        .and_then(|t| s.project_for(&t.project_id))
        .or_else(|| s.projects.first())
        .map_or("Files", |p| p.title.as_str())
        .to_owned();

    let mut tree_header = row()
        .w_full()
        .h(36.0)
        .pl(12.0)
        .pr(8.0)
        .gap(6.0)
        .center_y()
        .fill(c.bg_deep)
        .child(
            text(root_name)
                .key("files-root-name")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        );

    tree_header = tree_header.child(refresh_icon_button(
        "files-refresh",
        "Refresh files",
        "Refreshing files…",
        s.is_refresh_spinning(RefreshTarget::Files),
        AppState::refresh_workspace_files,
        k,
    ));

    let mut search_bar = row()
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .child(
            TextInput::new(&s.file_search_query)
                .width(None)
                .leading_icon(&ICON_SEARCH)
                .placeholder("Search in files")
                .on_edit(|s: &mut AppState| &mut s.file_search_query)
                .on_submit(|s: &mut AppState, _| s.run_file_search())
                .on_key_preview(|s: &mut AppState, ev, _| {
                    ev.key == rune::Key::Escape && s.clear_file_search()
                })
                .build(k)
                .grow(1.0)
                .shrink()
                .key("files-search-input"),
        );

    if !s.file_search_query.text.is_empty() || s.showing_file_search() {
        search_bar = search_bar.child(icon_tooltip(
            IconButton::new(&ICON_CLOSE)
                .label("Clear search")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut AppState| {
                    s.clear_file_search();
                })
                .build(k),
            "files-search-clear",
            "Clear search",
            Some("Esc"),
            Placement::Bottom,
        ));
    }
    // The pane is narrow, so the button makes way for what was typed once it has run.
    if s.file_search_done.as_deref() != Some(s.file_search_query.text.trim()) {
        search_bar = search_bar.child(
            small_button("files-search-btn", "Find", ButtonVariant::Neutral)
                .on_press(|s: &mut AppState| s.run_file_search())
                .build(k),
        );
    }

    // Search results take the tree's place until the search is cleared.
    let list = if s.showing_file_search() {
        search_results(s, k)
    } else {
        file_tree(s, k)
    };

    let tree_shown = s.files_tree_shown();
    let changed = s.file_has_changes();
    let left_pane = col()
        .key("files-tree-pane")
        .w(s.files_tree_width())
        .shrink_by(0.0)
        .min_h(0.0)
        .fill(c.bg_deep)
        .child(tree_header)
        .child(Divider::horizontal().build(k))
        .child(search_bar)
        .child(Divider::horizontal().build(k))
        .child(list);

    // Right pane: native image preview for raster images, or syntax-highlighted CodeView.
    let right_pane = if let Some(path) = s.selected_file.as_deref() {
        let image_key = s.selected_file_image_key.as_deref();
        let preview_image = image_key.and_then(|key| s.attachment_previews.get(key));
        let lang = language_for_path(path);
        let (view_text, view_text_hash, line_starts) = s.file_view_text_cached();
        let line_count = if s.file_editing {
            s.file_line_count()
        } else {
            line_starts.len()
        };
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));

        let header_meta_label = if s.selected_file_loading {
            "Loading…".to_owned()
        } else if let Some(key) = image_key {
            let dims = preview_image
                .and_then(|img| img.size())
                .filter(|[w, h]| *w > 0 && *h > 0);
            let size_str = s
                .attachment_raw_bytes
                .get(key)
                .map(|b| format_byte_size(b.len() as u64));
            match (dims, size_str) {
                (Some([w, h]), Some(sz)) => format!("{w} × {h} · {sz}"),
                (Some([w, h]), None) => format!("{w} × {h}"),
                (None, Some(sz)) => format!("Image · {sz}"),
                (None, None) => "Image".to_owned(),
            }
        } else {
            count_label(line_count, "line", "lines")
        };

        let header_drag_path = path.to_owned();
        let tree_toggle = if tree_shown {
            icon_tooltip(
                IconButton::new(&ICON_FILE_TREE)
                    .label("Hide file tree")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::Neutral)
                    .on_press(|s: &mut AppState| s.files_tree_open = Some(false))
                    .build(k),
                "files-tree-toggle",
                "Hide file tree",
                None,
                Placement::Bottom,
            )
        } else {
            // Make the collapsed tree toggle clearly discoverable on narrow panels (< 700px).
            icon_tooltip(
                row()
                    .role("button")
                    .tab_stop(k)
                    .label("Show file tree")
                    .h(CONTROL_H_SM)
                    .px(7.0)
                    .gap(5.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .shrink_by(0.0)
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_01)
                    .hover_fill(c.layer_02)
                    .press_fill(c.layer_03)
                    .border(1.0, c.border_weak)
                    .on_press(|s: &mut AppState| s.files_tree_open = Some(true))
                    .child(icon(&ICON_FILE_TREE, 13.0).color(c.text_base))
                    .child(
                        text("Files")
                            .font(meta_medium_font(k))
                            .color(c.text_muted)
                            .nowrap(),
                    ),
                "files-tree-toggle",
                "Show file tree",
                None,
                Placement::Bottom,
            )
        };
        let mut file_header = row()
            .w_full()
            .h(36.0)
            .pl(8.0)
            .pr(12.0)
            .gap(8.0)
            .center_y()
            .fill(c.bg_deep)
            .child(tree_toggle)
            .child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(7.0)
                    .center_y()
                    .drag_out(move |s: &AppState| s.drag_item_for_workspace_file(&header_drag_path))
                    .child(
                        icon(
                            if image_key.is_some() {
                                &ICON_IMAGE
                            } else {
                                file_icon(name)
                            },
                            14.0,
                        )
                        .color(c.icon_muted),
                    )
                    // The filename leads strongly; the parent directory sits quieter beside it.
                    .child(
                        text(name.to_owned())
                            .key("file-header-name")
                            .shrink_by(0.01)
                            .min_w(0.0)
                            .font(k.ty.ui_medium)
                            .color(c.text_strong)
                            .truncate(),
                    )
                    .children(changed.then(|| {
                        status_dot(c.warning.fg)
                            .key("file-unsaved")
                            .role("img")
                            .label("Unsaved changes")
                            .shrink_by(0.0)
                    }))
                    .child(
                        text(dir.to_owned())
                            .key("file-header-dir")
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(meta_font(k))
                            .color(c.text_faint.alpha(0.85))
                            .truncate_head(),
                    ),
            )
            .child(num(header_meta_label, meta_font(k), c.text_faint));

        if let Some((start_0, end_0)) = s.selected_file_highlight_lines {
            let label = if start_0 == end_0 {
                format!("L{}", start_0 + 1)
            } else {
                format!("L{}–{}", start_0 + 1, end_0 + 1)
            };
            file_header = file_header.child(status_text(label, c.text_accent, k));
        }
        if s.selected_file_truncated {
            file_header = file_header.child(status_text("Truncated", c.warning.fg, k));
        }
        if s.selected_file_read_only && image_key.is_none() {
            file_header = file_header.child(meta_text("Read-only", k));
        }

        if let Some(key) = image_key {
            if preview_image.is_some() {
                let copy_key = key.to_owned();
                let lb_key = key.to_owned();
                let lb_title = name.to_owned();
                file_header = file_header
                    .child(
                        small_button("file-image-copy", "Copy", ButtonVariant::Outline)
                            .icon(&ICON_COPY)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.copy_image_to_clipboard(&copy_key, tx);
                            })
                            .build(k),
                    )
                    .child(
                        small_button("file-image-zoom", "Zoom", ButtonVariant::Outline)
                            .on_press(move |s: &mut AppState| {
                                s.open_image_lightbox(&lb_key, &lb_title);
                            })
                            .build(k),
                    );
            }
        } else {
            if !s.selected_file_loading && s.selected_file_error.is_none() {
                let wrap_on = s.files_word_wrap;
                let wrap_label = if wrap_on {
                    "Disable word wrap"
                } else {
                    "Enable word wrap"
                };
                file_header = file_header
                    .child(icon_tooltip(
                        IconButton::new(&ICON_WRAP_TEXT)
                            .label(wrap_label)
                            .variant(if wrap_on {
                                IconButtonVariant::Neutral
                            } else {
                                IconButtonVariant::GhostMuted
                            })
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut AppState| {
                                s.files_word_wrap = !s.files_word_wrap;
                            })
                            .build(k)
                            .a11y_selected(wrap_on),
                        "file-wrap",
                        wrap_label,
                        None,
                        Placement::Bottom,
                    ))
                    .child(FindPanel::Files.button(k));
            }
            let can_write = s.can("filesystem:write")
                && !s.selected_file_loading
                && s.selected_file_error.is_none()
                && !s.selected_file_read_only
                && !s.selected_file_truncated;

            if s.file_editing {
                // Leaving the editor and saving are two things: without changes only one of them
                // does anything.
                let can_save =
                    changed && !s.file_edit.saving && !s.file_edit.changed_on_disk;
                let leave = if changed { ("Discard", "file-discard") } else { ("Done", "file-done") };
                file_header = file_header
                    .child(
                        small_button(
                            leave.1,
                            leave.0,
                            if changed {
                                ButtonVariant::Ghost
                            } else {
                                ButtonVariant::Outline
                            },
                        )
                        .disabled(s.file_edit.saving)
                        .on_press(|s: &mut AppState| {
                            s.discard_file_edits();
                            s.update_files_find();
                        })
                        .build(k),
                    )
                    .child(icon_tooltip(
                        small_button(
                            "",
                            if s.file_edit.saving { "Saving…" } else { "Save" },
                            if changed {
                                ButtonVariant::Contrast
                            } else {
                                ButtonVariant::Ghost
                            },
                        )
                        .disabled(!can_save)
                        .on_press(|s: &mut AppState| s.save_editing_file())
                        .build(k),
                        "file-save",
                        if s.file_edit.changed_on_disk {
                            "Choose which version to keep first"
                        } else if changed {
                            "Save changes"
                        } else {
                            "Nothing to save yet"
                        },
                        can_save.then_some("⌘S"),
                        Placement::Bottom,
                    ));
            } else {
                let edit_tip = if can_write {
                    "Edit file"
                } else if s.selected_file_loading {
                    "Loading file…"
                } else if s.selected_file_error.is_some() {
                    "Cannot edit a file that failed to load"
                } else if s.selected_file_read_only {
                    "This file is read-only"
                } else if s.selected_file_truncated {
                    "Truncated files cannot be edited inline"
                } else {
                    "This sign-in cannot edit files"
                };
                let mut edit_btn = row()
                    .role("button")
                    .label("Edit")
                    .h(CONTROL_H_SM)
                    .px(8.0)
                    .gap(5.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .shrink_by(0.0)
                    .fill(if can_write { c.layer_01 } else { Color::TRANSPARENT })
                    .border(1.0, if can_write { c.border_weak } else { c.border_muted })
                    .child(icon(&ICON_PEN, 11.5).color(if can_write {
                        c.icon_muted
                    } else {
                        c.text_faint.alpha(0.55)
                    }))
                    .child(
                        text("Edit")
                            .font(meta_medium_font(k))
                            .color(if can_write {
                                c.text_base
                            } else {
                                c.text_faint.alpha(0.6)
                            }),
                    );
                if can_write {
                    edit_btn = edit_btn
                        .tab_stop(k)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .press_fill(c.layer_03)
                        .on_press(|s: &mut AppState| s.start_editing_file());
                } else {
                    edit_btn = edit_btn.disabled(true).cursor(Cursor::Default);
                }
                file_header = file_header.child(icon_tooltip(
                    edit_btn,
                    "file-edit",
                    edit_tip,
                    None,
                    Placement::Bottom,
                ));
            }
        }

        let body = if s.selected_file_loading {
            centered_status(
                Some(loading_spinner(14.0, c.text_muted)),
                format!("Loading {name}…"),
                None,
                None,
                k,
            )
            .key("file-code-loading")
            .grow(1.0)
            .min_h(0.0)
        } else if let Some(err) = s.selected_file_error.as_deref() {
            centered_status(None, format!("Could not open {name}"), Some(err), None, k)
                .key("file-code-error")
                .grow(1.0)
                .min_h(0.0)
        } else if let Some(key) = image_key {
            if let Some(img) = preview_image {
                let lb_key = key.to_owned();
                let lb_title = name.to_owned();
                let ctx_key = key.to_owned();
                let ctx_title = name.to_owned();
                col()
                    .key("file-image-preview")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .px(20.0)
                    .py(20.0)
                    .gap(10.0)
                    .center()
                    .child(
                        col()
                            .key("file-image-frame")
                            .role("image")
                            .label(name.to_owned())
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .px(12.0)
                            .py(12.0)
                            .radius(10.0)
                            .fill(c.layer_01)
                            .border(1.0, c.border_weak)
                            .cursor(Cursor::Pointer)
                            .on_press(move |s: &mut AppState| {
                                s.open_image_lightbox(&lb_key, &lb_title);
                            })
                            .on_secondary_press(move |s: &mut AppState, at, tx| {
                                crate::ui::native_menus::open_image_context_menu(
                                    s,
                                    ctx_key.clone(),
                                    ctx_title.clone(),
                                    false,
                                    at,
                                    tx,
                                );
                            })
                            .child(
                                el().key("file-image-pixels")
                                    .w_full()
                                    .grow(1.0)
                                    .min_h(0.0)
                                    .pixels_fit(img.pixels(), SurfaceFit::Fit),
                            ),
                    )
                    .child(
                        text("Click image to zoom")
                            .font(k.ty.small)
                            .color(c.text_faint),
                    )
            } else {
                centered_status(
                    Some(loading_spinner(14.0, c.text_muted)),
                    format!("Decoding {name}…"),
                    None,
                    None,
                    k,
                )
                .key("file-image-decoding")
                .grow(1.0)
                .min_h(0.0)
            }
        } else {
            let find = &s.files_find;
            let wrap = s.files_word_wrap;
            let code = if s.file_editing {
                let marks = find.matches.iter().enumerate().map(|(i, (_, range))| {
                    k.find_highlight(range.clone(), i == find.current)
                });
                CodeEditor::new(&s.file_editor)
                    .text_highlights(marks)
                    .on_change(|s: &mut AppState, _| s.update_files_find())
                    .key(format!("file-code-editor-{path}"))
                    .label(format!("Edit {path}"))
                    .language_opt(lang.map(str::to_owned))
                    .line_numbers(true)
                    .wrap_anywhere(wrap)
                    .style(k.ty.mono)
                    .plain()
                    .scroll_bar(true)
                    .on_edit(|s: &mut AppState| {
                        s.file_dirty = true;
                        &mut s.file_editor
                    })
                    .build(&code_kit(k))
            } else {
                let key = format!("file-code-view-{path}");
                let build_code_view = || {
                    let marks = find.matches.iter().enumerate().map(|(i, (_, range))| {
                        k.find_highlight(range.clone(), i == find.current)
                    });
                    let mut view = CodeView::shared(view_text.clone())
                        .by_line(true)
                        .line_starts(&line_starts)
                        .text_highlights(marks)
                        .key(key.clone())
                        .language_opt(lang.map(str::to_owned))
                        .line_numbers(true)
                        .wrap_anywhere(wrap)
                        .style(k.ty.mono)
                        .plain()
                        .scroll_bar(true);
                    if let Some((start_0, end_0)) = s.selected_file_highlight_lines {
                        let max_line = line_count.saturating_sub(1);
                        let clamped_start = start_0.min(max_line);
                        let clamped_end = end_0.min(max_line).max(clamped_start);
                        view = view.active_line(Some(clamped_start));
                        if let Some((b_start, b_end)) = byte_range_for_lines(
                            view_text.as_ref(),
                            &line_starts,
                            clamped_start,
                            clamped_end,
                        ) && b_end > b_start
                        {
                            view = view
                                .line_fill(
                                    LineFill::new(b_start, b_end)
                                        .bg(c.bg_accent.alpha(0.16))
                                        .left_bar(2.5, c.bg_accent),
                                )
                                .line_fills_include_gutter(true);
                        }
                    }
                    view.build(&code_kit(k))
                };
                if wrap {
                    // Wrapped CodeView tracks measured viewport width via rune-kit's gutter cache
                    // on layout/resize, so build directly (syntax & gutter plans stay cached inside).
                    build_code_view()
                } else {
                    let mut ch = crate::ui::theme::FastHasher::new();
                    crate::ui::theme::is_dark(k).hash(&mut ch);
                    path.hash(&mut ch);
                    lang.hash(&mut ch);
                    view_text_hash.hash(&mut ch);
                    view_text.len().hash(&mut ch);
                    line_count.hash(&mut ch);
                    s.selected_file_highlight_lines.hash(&mut ch);
                    find.matches.len().hash(&mut ch);
                    if !find.matches.is_empty() {
                        find.current.hash(&mut ch);
                        for (_, r) in &find.matches {
                            r.start.hash(&mut ch);
                            r.end.hash(&mut ch);
                        }
                    }
                    let code_ver = ch.finish();
                    crate::ui::custom::memo(key.clone(), code_ver, build_code_view)
                }
            };

            scroll_pane(
                "file-code-area",
                "file-code-scroll",
                col().scroll(ScrollSpec::default()).child(code),
                k,
            )
            .motion(rune::Spring::NONE)
            .focusable(true)
            .no_focus_ring()
        };

        col()
            .key("files-viewer-pane")
            .motion(rune::Spring::NONE)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .min_h(0.0)
            .fill(c.bg_deep)
            .child(file_header)
            .child(Divider::horizontal().build(k))
            .children(FindPanel::Files.bar(s, k))
            .children(
                (s.file_editing && s.file_edit.changed_on_disk)
                    .then(|| [changed_on_disk_strip(k), Divider::horizontal().build(k)])
                    .into_iter()
                    .flatten(),
            )
            .child(body)
    } else {
        col()
            .key("files-viewer-empty")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .min_h(0.0)
            .center()
            .px(24.0)
            .fill(c.bg_deep)
            .child(
                text("Select a file to view it")
                    .font(k.ty.ui)
                    .color(c.text_muted)
                    .align(rune::Align::Center)
                    .wrap(),
            )
    };

    row()
        .key("files-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .children(
            tree_shown
                .then(|| [left_pane, tree_resize_handle(k)])
                .into_iter()
                .flatten(),
        )
        .child(right_pane)
}

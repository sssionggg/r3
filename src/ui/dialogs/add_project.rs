#![forbid(unsafe_code)]

use rune::{Color, Cursor, El, Icon, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::{
    ADD_PROJECT_INPUT_KEY, ActiveModal, AddProjectSourceAction, AddProjectStep, AppState,
    can_navigate_up, ensure_browse_directory_path, get_browse_directory_path,
    new_project_folder_name, new_project_path_preview, new_project_repository_name,
    source_control_provider_label,
};
use crate::ui::theme::*;

use super::{field_label, mount_palette_overlay};

#[derive(Clone, Copy)]
enum BannerTone {
    Info,
    Warning,
    Danger,
}

fn row_title_color(selected: bool, k: &Kit) -> Color {
    if selected {
        k.c.text_strong
    } else {
        k.c.text_base
    }
}

fn row_icon_color(selected: bool, k: &Kit) -> Color {
    if selected {
        k.c.icon_accent
    } else {
        k.c.icon_muted
    }
}

fn action_row(key: String, label: String, selected: bool, k: &Kit) -> El {
    pressable(
        row()
            .key(key)
            .role("button")
            .label(label)
            .a11y_selected(selected)
            .w_full()
            .min_h(40.0)
            .px(10.0)
            .py(7.0)
            .gap(10.0)
            .center_y()
            .radius(8.0),
        selected,
        k,
    )
}

fn browse_row(
    key: String,
    label: String,
    selected: bool,
    glyph: &'static Icon,
    icon_size: f32,
    k: &Kit,
) -> El {
    action_row(key, label, selected, k)
        .min_h(34.0)
        .py(5.0)
        .child(
            row()
                .size(20.0, 20.0)
                .center()
                .child(icon(glyph, icon_size).color(row_icon_color(selected, k))),
        )
}

fn row_text(
    title: String,
    subtitle: String,
    subtitle_mono: bool,
    selected: bool,
    ready: bool,
    k: &Kit,
) -> El {
    let title_color = if !ready {
        k.c.text_muted
    } else {
        row_title_color(selected, k)
    };
    let sub_font = if subtitle_mono {
        k.ty.small.mono()
    } else {
        k.ty.small
    };
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(1.5)
        .child(
            text(title)
                .w_full()
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(title_color)
                .truncate(),
        )
        .child(
            text(subtitle)
                .w_full()
                .font(sub_font)
                .color(k.c.text_muted)
                .truncate(),
        )
}

fn section_heading(label: &'static str, first: bool, k: &Kit) -> El {
    field_label(label, k)
        .key(format!("add-proj-heading/{label}"))
        .px(10.0)
        .pt(if first { 2.0 } else { 10.0 })
        .pb(4.0)
}

fn heading_bar(label: &'static str, pt: f32, trailing: Option<El>, k: &Kit) -> El {
    let mut r = row()
        .w_full()
        .px(10.0)
        .pt(pt)
        .pb(4.0)
        .gap(8.0)
        .center_y()
        .child(field_label(label, k));
    if let Some(trailing) = trailing {
        r = r.child(el().grow(1.0)).child(trailing);
    }
    r
}

fn spinner_label(label: impl Into<String>, size: f32, color: Color, k: &Kit) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(loading_spinner(size, color))
        .child(text(label.into()).font(k.ty.small).color(color))
}

fn summary_card(
    key: &'static str,
    glyph: &'static Icon,
    title: String,
    subtitle: String,
    muted: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    row()
        .key(key)
        .w_full()
        .px(10.0)
        .py(9.0)
        .gap(10.0)
        .center_y()
        .radius(9.0)
        .fill(c.layer_02.alpha(0.65))
        .border(1.0, c.border_weak)
        .child(
            row()
                .size(28.0, 28.0)
                .radius(7.0)
                .center()
                .fill(c.bg_accent.alpha(0.14))
                .child(icon(glyph, 15.0).color(c.icon_accent)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .w_full()
                        .font(k.ty.ui_medium)
                        .color(if muted { c.text_muted } else { c.text_strong })
                        .truncate(),
                )
                .child(
                    text(subtitle)
                        .w_full()
                        .font(k.ty.small.mono())
                        .color(if muted { c.text_faint } else { c.text_muted })
                        .truncate(),
                ),
        )
}

fn inline_banner(tone: BannerTone, message: String, k: &Kit) -> El {
    let c = &k.c;
    let (glyph, icon_color, text_color, fill, border) = match tone {
        BannerTone::Info => (
            &ICON_PLUS,
            c.icon_accent,
            c.text_muted,
            c.layer_02.alpha(0.6),
            None,
        ),
        BannerTone::Warning => (
            &ICON_ALERT_TRIANGLE,
            c.warning.fg,
            c.warning.fg,
            c.warning.bg.alpha(0.28),
            Some(c.warning.fg.alpha(0.35)),
        ),
        BannerTone::Danger => (
            &ICON_ALERT_TRIANGLE,
            c.danger.fg,
            c.danger.fg,
            c.danger.bg.alpha(0.35),
            Some(c.danger.fg.alpha(0.45)),
        ),
    };
    let mut r = row()
        .w_full()
        .px(10.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .fill(fill)
        .child(icon(glyph, 13.5).color(icon_color))
        .child(
            text(message)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(text_color)
                .wrap(),
        );
    if let Some(border) = border {
        r = r.border(1.0, border);
    }
    r
}

fn header_icon_btn(key: &'static str, label: &'static str, glyph: &'static Icon, k: &Kit) -> El {
    icon_tile(26.0, 6.0, label, glyph, 15.0, k.c.icon_muted, k).key(key)
}

fn submit_button(
    label: &'static str,
    shortcut: &'static str,
    loading: bool,
    disabled: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let bg = if disabled { c.layer_02 } else { c.bg_accent };
    let fg = if disabled { c.text_muted } else { Color::WHITE };
    let mut btn = row()
        .key("add-project-submit")
        .role("button")
        .label(label)
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .fill(bg)
        .cursor(if disabled {
            Cursor::Default
        } else {
            Cursor::Pointer
        });
    if !disabled {
        btn = btn
            .hover_fill(c.bg_accent.alpha(0.88))
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.add_project_submit_primary();
                s.apply_pending_layout_effects(tx);
            });
    }
    if loading {
        btn = btn.child(loading_spinner(12.5, fg));
    }
    btn = btn.child(text(label).font(k.ty.small_medium).color(fg));
    if !loading {
        btn = btn.child(
            row()
                .h(18.0)
                .px(4.5)
                .radius(4.0)
                .center()
                .fill(if disabled {
                    c.layer_03
                } else {
                    Color::WHITE.alpha(0.18)
                })
                .child(
                    text(shortcut)
                        .font(k.ty.small)
                        .color(if disabled { c.text_faint } else { fg }),
                ),
        );
    }
    btn
}

fn build_header(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let is_sources = matches!(s.add_project.step, AddProjectStep::Sources);
    let can_operate = s.can("orchestration:operate");
    let trimmed = s.add_project.input.text.trim();
    let placeholder = match &s.add_project.step {
        AddProjectStep::Sources => "Add a project or type a path (~/, /)",
        AddProjectStep::NewProject => "Project name",
        AddProjectStep::LocalBrowse => "Enter or browse folder path",
        AddProjectStep::CloneRepository { source } => match source.as_str() {
            "url" => "https://github.com/owner/repo.git",
            "github" => "owner/repo or GitHub URL",
            "gitlab" => "group/project or GitLab URL",
            _ => "owner/repo or repository URL",
        },
        AddProjectStep::CloneDestination { .. } => "Select where to clone",
    };

    let leading = if is_sources {
        row()
            .size(24.0, 24.0)
            .center()
            .child(icon(&ICON_FOLDER_GIT, 16.5).color(c.icon_muted))
    } else {
        header_icon_btn("add-project-back", "Back", &ICON_ARROW_LEFT, k).on_press(
            |s: &mut AppState, tx: &mut Tx| {
                s.add_project_go_back();
                s.apply_pending_layout_effects(tx);
            },
        )
    };

    let field = TextInput::new(&s.add_project.input)
        .plain()
        .width(None)
        .placeholder(placeholder)
        .on_edit(|s: &mut AppState| &mut s.add_project.input)
        .on_change(|s: &mut AppState, tx| {
            s.add_project_on_input_change();
            tx.scroll_to_y("add-project-scroll", 0.0);
        })
        .on_key_preview(AppState::add_project_modal_key)
        .on_submit(|s: &mut AppState, tx| {
            s.add_project_submit_primary();
            s.apply_pending_layout_effects(tx);
        })
        .build(k)
        .label(placeholder)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .key(ADD_PROJECT_INPUT_KEY);

    let trailing = if is_sources {
        if !s.add_project.input.text.is_empty() {
            header_icon_btn("add-project-clear", "Clear", &ICON_CLOSE, k).on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    s.add_project.input = rune::TextEdit::new("");
                    s.add_project.input.focused = true;
                    s.add_project_on_input_change();
                    tx.focus(ADD_PROJECT_INPUT_KEY, false);
                },
            )
        } else {
            header_icon_btn("add-project-close", "Close", &ICON_CLOSE, k)
                .on_press(AppState::close_picker)
        }
    } else {
        let row_shortcut = if s.add_project.selected_idx.is_some() {
            "⌘↩"
        } else {
            "↩"
        };
        let (label, shortcut, loading) = match &s.add_project.step {
            AddProjectStep::NewProject => (
                if s.add_project.submitting { "Creating…" } else { "Create" },
                row_shortcut,
                s.add_project.submitting,
            ),
            AddProjectStep::LocalBrowse => {
                let label = if s.add_project.submitting {
                    "Adding…"
                } else if s.add_project_will_create_path() {
                    "Create & Add"
                } else {
                    "Add"
                };
                (label, row_shortcut, s.add_project.submitting)
            }
            AddProjectStep::CloneRepository { source } => {
                let label = if s.add_project.clone_lookup_loading {
                    "Looking up…"
                } else if source == "url" {
                    "Continue"
                } else {
                    "Lookup"
                };
                (label, "↩", s.add_project.clone_lookup_loading)
            }
            AddProjectStep::CloneDestination { .. } => {
                let label = if s.add_project.submitting {
                    "Cloning…"
                } else if s.add_project_will_create_path() {
                    "Create & Clone"
                } else {
                    "Clone"
                };
                (label, row_shortcut, s.add_project.submitting)
            }
            AddProjectStep::Sources => unreachable!(),
        };
        let disabled = !can_operate || loading || trimmed.is_empty();
        submit_button(label, shortcut, loading, disabled, k)
    };

    row()
        .w_full()
        .h(52.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .child(leading)
        .child(field)
        .child(trailing)
}

fn build_sources_body(s: &AppState, k: &Kit, mut list: El) -> El {
    let c = &k.c;
    let checking = s
        .source_control_discovery_loading
        .then(|| spinner_label("Checking providers…", 11.5, c.text_faint, k));
    list = list.child(heading_bar("Sources", 2.0, checking, k));

    let rows = s.add_project_source_rows();
    if rows.is_empty() {
        return list.child(
            row()
                .w_full()
                .py(24.0)
                .center()
                .child(
                    text("No matching project sources")
                        .font(k.ty.ui)
                        .color(c.text_muted),
                ),
        );
    }

    for (idx, item) in rows.into_iter().enumerate() {
        let selected = s.add_project.selected_idx == Some(idx);
        let glyph = match &item.action {
            AddProjectSourceAction::NewProject => &ICON_PLUS,
            AddProjectSourceAction::LocalFolder => &ICON_FOLDER,
            AddProjectSourceAction::Clone(kind) if kind == "url" => &ICON_LINK,
            AddProjectSourceAction::Clone(_) => &ICON_BRANCH,
        };
        let icon_color = if !item.ready {
            c.text_faint
        } else {
            row_icon_color(selected, k)
        };
        let subtitle = if !item.ready
            && let Some(hint) = item.setup_hint.as_deref()
        {
            hint.to_owned()
        } else {
            item.description.clone()
        };
        let mut r = action_row(format!("add-proj-src/{idx}"), item.title.clone(), selected, k)
            .child(
                row()
                    .size(24.0, 24.0)
                    .radius(6.0)
                    .center()
                    .fill(if selected && item.ready {
                        c.bg_accent.alpha(0.14)
                    } else {
                        c.layer_02
                    })
                    .child(icon(glyph, 14.5).color(icon_color)),
            )
            .child(row_text(item.title, subtitle, false, selected, item.ready, k));

        if !item.ready {
            r = r.child(
                row()
                    .h(20.0)
                    .px(7.0)
                    .radius(5.0)
                    .center()
                    .fill(c.warning.bg.alpha(0.35))
                    .border(1.0, c.warning.fg.alpha(0.35))
                    .child(
                        text("Setup Required")
                            .font(k.ty.small_medium)
                            .color(c.warning.fg),
                    ),
            );
        } else {
            r = r.child(icon(&ICON_CHEVRON_RIGHT, 14.0).color(c.icon_muted));
        }

        let ready = item.ready;
        let action = item.action;
        let setup_hint = item.setup_hint;
        r = r.on_press(move |s: &mut AppState, tx: &mut Tx| {
            if ready {
                s.add_project_activate_source(action.clone());
                s.apply_pending_layout_effects(tx);
            } else {
                s.add_project.inline_error = Some(setup_hint.clone().unwrap_or_else(|| {
                    "Configure this source control provider on the connected server.".to_owned()
                }));
            }
        });
        list = list.child(r);
    }
    list
}

fn build_new_project_body(s: &AppState, k: &Kit, mut list: El) -> El {
    let c = &k.c;
    let trimmed = s.add_project.input.text.trim();
    let root = s.add_project_effective_new_root().unwrap_or("~/Projects");
    let (title, path_line) = if trimmed.is_empty() {
        (
            "New project".to_owned(),
            format!("Goes in {}", ensure_browse_directory_path(root)),
        )
    } else {
        (
            trimmed.to_owned(),
            format!("Creates {}", new_project_path_preview(root, trimmed)),
        )
    };

    // Electron-style NewProjectSummary card
    list = list
        .child(summary_card(
            "add-proj-new-summary",
            &ICON_FOLDER_GIT,
            title,
            path_line,
            trimmed.is_empty(),
            k,
        ))
        .child(section_heading("Options", false, k));

    let mut opt_idx = 0usize;
    if let Some(target) = s.selected_new_project_publish_target() {
        let checked = s.add_project.new_project_publishes;
        let selected = s.add_project.selected_idx == Some(opt_idx);
        let multi_hosts = s.new_project_publish_targets().len() > 1;
        let repo_preview = if trimmed.is_empty() {
            target
                .owner
                .as_deref()
                .map(|o| format!("{o}/…"))
                .unwrap_or_else(|| "Private remote repository".to_owned())
        } else {
            new_project_repository_name(target.owner.as_deref(), &new_project_folder_name(trimmed))
        };

        let checkbox = row()
            .size(16.0, 16.0)
            .radius(4.0)
            .center()
            .fill(if checked { c.bg_accent } else { Color::TRANSPARENT })
            .border(
                1.0,
                if checked { c.bg_accent } else { c.border_strong },
            )
            .child(if checked {
                icon(&ICON_CHECK, 11.0).color(Color::WHITE)
            } else {
                el().size(0.0, 0.0)
            });

        let publish_title = format!("Create private repository on {}", target.label);
        let mut publish_row = action_row(
            format!("add-proj-new-opt/{opt_idx}"),
            publish_title.clone(),
            selected,
            k,
        )
        .child(checkbox)
        .child(row_text(publish_title, repo_preview, true, selected, true, k))
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.add_project.new_project_publishes = !s.add_project.new_project_publishes;
            tx.focus(ADD_PROJECT_INPUT_KEY, false);
        });

        if multi_hosts {
            publish_row = publish_row.child(
                row()
                    .key("add-proj-switch-host")
                    .role("button")
                    .label("Switch repository host")
                    .h(22.0)
                    .px(7.0)
                    .radius(5.0)
                    .center()
                    .fill(c.layer_02)
                    .border(1.0, c.border_weak)
                    .hover_fill(c.layer_03)
                    .cursor(Cursor::Pointer)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.cycle_new_project_publish_target();
                        tx.focus(ADD_PROJECT_INPUT_KEY, false);
                    })
                    .child(
                        text("Switch host")
                            .font(k.ty.small_medium)
                            .color(c.text_muted),
                    ),
            );
        }
        list = list.child(publish_row);
        opt_idx += 1;
    }

    let existing_selected = s.add_project.selected_idx == Some(opt_idx);
    let existing_row = action_row(
        format!("add-proj-new-opt/{opt_idx}"),
        "Add existing project".to_owned(),
        existing_selected,
        k,
    )
    .child(
        row()
            .size(22.0, 22.0)
            .center()
            .child(icon(&ICON_FOLDER, 15.0).color(row_icon_color(existing_selected, k))),
    )
    .child(row_text(
        "Add existing project".to_owned(),
        "Open a local folder or clone a repository".to_owned(),
        false,
        existing_selected,
        true,
        k,
    ))
    .child(icon(&ICON_CHEVRON_RIGHT, 14.0).color(c.icon_muted))
    .on_press(|s: &mut AppState, tx: &mut Tx| {
        s.add_project_go_back();
        s.apply_pending_layout_effects(tx);
    });
    list.child(existing_row)
}

fn build_browse_body(s: &AppState, k: &Kit, mut list: El, is_clone_dest: bool) -> El {
    let c = &k.c;
    if let AddProjectStep::CloneDestination {
        repository_input,
        repository,
        remote_url,
        clone_leaf,
        ..
    } = &s.add_project.step
    {
        let repo_title = repository
            .as_ref()
            .map(|r| r.name_with_owner.as_str())
            .filter(|t| !t.is_empty())
            .or_else(|| (!clone_leaf.is_empty()).then_some(clone_leaf.as_str()))
            .unwrap_or(repository_input.as_str());
        list = list.child(summary_card(
            "add-proj-clone-summary",
            &ICON_BRANCH,
            repo_title.to_owned(),
            remote_url.clone(),
            false,
            k,
        ));
    }

    let heading_label = if is_clone_dest {
        "Select where to clone"
    } else {
        "Directories"
    };
    let heading_trailing = if s.add_project.browse_loading {
        Some(spinner_label("Browsing…", 11.5, c.text_faint, k))
    } else {
        s.add_project.browse_parent_path.as_deref().map(|parent| {
            text(parent.to_owned())
                .max_w(320.0)
                .font(k.ty.small.mono())
                .color(c.text_faint)
                .truncate()
        })
    };
    list = list.child(heading_bar(
        heading_label,
        if is_clone_dest { 8.0 } else { 2.0 },
        heading_trailing,
        k,
    ));

    if let Some(err) = s.add_project.browse_error.as_ref() {
        let (tone, message) = if err.path_missing {
            let verb = if is_clone_dest { "cloned" } else { "added" };
            (
                BannerTone::Info,
                format!("Folder doesn’t exist yet — will be created when {verb}."),
            )
        } else {
            (BannerTone::Warning, err.message.clone())
        };
        list = list.child(inline_banner(tone, message, k));
    }

    let dir_path = get_browse_directory_path(&s.add_project.input.text);
    let has_up = can_navigate_up(&dir_path);
    let mut row_idx = 0usize;
    if has_up {
        let selected = s.add_project.selected_idx == Some(0);
        list = list.child(
            browse_row(
                "add-proj-dir/0".to_owned(),
                "Parent directory".to_owned(),
                selected,
                &ICON_CHEVRON_UP,
                14.0,
                k,
            )
            .child(
                text("..")
                    .font(if selected {
                        k.ty.ui_medium.mono()
                    } else {
                        k.ty.ui.mono()
                    })
                    .color(row_title_color(selected, k)),
            )
            .child(
                text("Parent directory")
                    .font(k.ty.small)
                    .color(c.text_faint),
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.add_project_browse_up();
                s.apply_pending_layout_effects(tx);
            }),
        );
        row_idx = 1;
    }

    let entries = s.add_project_visible_browse_entries();
    if entries.is_empty() && !s.add_project.browse_loading && s.add_project.browse_error.is_none() {
        let verb = if is_clone_dest { "cloned" } else { "added" };
        let empty_msg = if s.add_project_will_create_path() {
            format!("Will create this folder when {verb}.")
        } else {
            "No subdirectories in this folder.".to_owned()
        };
        list = list.child(
            row()
                .w_full()
                .px(10.0)
                .py(12.0)
                .center_y()
                .gap(8.0)
                .child(text(empty_msg).font(k.ty.small).color(c.text_muted)),
        );
    } else {
        for entry in entries {
            let idx = row_idx;
            row_idx += 1;
            let selected = s.add_project.selected_idx == Some(idx);
            let name = entry.name.clone();
            let click_name = name.clone();
            list = list.child(
                browse_row(
                    format!("add-proj-dir/{idx}"),
                    name.clone(),
                    selected,
                    &ICON_FOLDER,
                    14.5,
                    k,
                )
                .child(
                    text(name)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                        .color(row_title_color(selected, k))
                        .truncate(),
                )
                .child(icon(&ICON_CHEVRON_RIGHT, 13.5).color(c.text_faint))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.add_project_browse_to(&click_name);
                    s.apply_pending_layout_effects(tx);
                }),
            );
        }
    }
    list
}

fn build_clone_repository_body(s: &AppState, source: &str, k: &Kit, mut list: El) -> El {
    let c = &k.c;
    let label = source_control_provider_label(source);
    let guide = match source {
        "url" => {
            "Paste an HTTPS or SSH Git URL, or owner/repo shorthand. Press Enter to choose where to clone."
        }
        "github" => {
            "Enter owner/repo (for example anomalyco/rune) or paste a GitHub repository URL."
        }
        "gitlab" => "Enter group/project or paste a GitLab repository URL.",
        _ => "Enter the repository path or URL, then press Enter to look it up.",
    };
    list = list.child(
        col()
            .w_full()
            .px(10.0)
            .py(10.0)
            .gap(6.0)
            .child(
                text(format!("Clone from {label}"))
                    .font(k.ty.ui_medium)
                    .color(c.text_base),
            )
            .child(
                text(guide)
                    .w_full()
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap(),
            ),
    );
    if s.add_project.clone_lookup_loading {
        list = list.child(
            spinner_label(
                format!("Looking up repository on {label}…"),
                13.0,
                c.text_muted,
                k,
            )
            .w_full()
            .px(10.0)
            .py(6.0),
        );
    }
    list
}

fn build_footer(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let hints: &[(&'static str, &'static str)] = match &s.add_project.step {
        AddProjectStep::Sources => &[("↑↓", "Navigate"), ("↩", "Select"), ("Esc", "Close")],
        AddProjectStep::NewProject => &[("↩", "Create"), ("Esc", "Back")],
        AddProjectStep::LocalBrowse => &[
            ("↑↓", "Navigate"),
            ("Tab", "Open"),
            ("⌘↩", "Add"),
            ("Esc", "Back"),
        ],
        AddProjectStep::CloneRepository { source } if source == "url" => {
            &[("↩", "Continue"), ("Esc", "Back")]
        }
        AddProjectStep::CloneRepository { .. } => &[("↩", "Lookup"), ("Esc", "Back")],
        AddProjectStep::CloneDestination { .. } => &[
            ("↑↓", "Navigate"),
            ("Tab", "Open"),
            ("⌘↩", "Clone"),
            ("Esc", "Back"),
        ],
    };

    row()
        .w_full()
        .h(42.0)
        .px(14.0)
        .gap(12.0)
        .center_y()
        .fill(c.bg_deep)
        .children(hints.iter().map(|&(cap, label)| {
            row()
                .gap(5.0)
                .center_y()
                .child(key_cap(cap, k))
                .child(text(label).font(k.ty.small).color(c.text_muted))
        }))
        .child(el().grow(1.0))
        .child(icon(&ICON_MONITOR, 13.0).color(c.icon_muted))
        .child(
            text(s.draft_hero_environment_label())
                .max_w(150.0)
                .truncate()
                .font(k.ty.small)
                .color(c.text_muted),
        )
}

pub(super) fn mount_add_project(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::AddProject {
        return;
    }
    let mut list = col().w_full().px(6.0).py(6.0).gap(2.0);
    if let Some(err) = s.add_project.inline_error.as_deref() {
        list = list.child(
            inline_banner(BannerTone::Danger, err.to_owned(), k)
                .key("add-proj-inline-error")
                .py(8.0)
                .mb(4.0),
        );
    }

    list = match &s.add_project.step {
        AddProjectStep::Sources => build_sources_body(s, k, list),
        AddProjectStep::NewProject => build_new_project_body(s, k, list),
        AddProjectStep::LocalBrowse => build_browse_body(s, k, list, false),
        AddProjectStep::CloneRepository { source } => {
            build_clone_repository_body(s, source, k, list)
        }
        AddProjectStep::CloneDestination { .. } => build_browse_body(s, k, list, true),
    };

    let body = rune_kit::scroll_bar(
        k,
        "add-project-area",
        "add-project-scroll",
        col()
            .w_full()
            .max_h(380.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(SCROLL_FADE)
            .child(list),
    )
    .w_full()
    .max_h(380.0);

    mount_palette_overlay(
        "add-project",
        build_header(s, k),
        body,
        build_footer(s, k),
        k,
        layer,
    );
}

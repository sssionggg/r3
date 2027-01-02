#![forbid(unsafe_code)]

use rune::{
    Color, Cursor, El, Icon, ScrollSpec, Span, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput, shell::INSPECTOR};

use crate::app::{
    ActiveModal, AppState, PaletteAction, PaletteBadge, PaletteItem, PaletteScope, WorkspaceTab,
    name_and_line,
};
use crate::ui::sidebar::{project_monogram_badge, project_monogram_inner};
use crate::ui::theme::*;

use super::mount_palette_overlay;

fn command_icon(action: &PaletteAction) -> &'static Icon {
    use PaletteAction::*;
    match action {
        OpenModal(ActiveModal::NewThread) => &ICON_COMPOSE,
        OpenModal(ActiveModal::AddProject) => &ICON_FOLDER,
        OpenModal(ActiveModal::Connect) | Disconnect | ListServer { .. } => &ICON_SERVER,
        OpenModal(ActiveModal::Settings) => &ICON_GEAR,
        OpenModal(ActiveModal::ApprovalsInbox) => &ICON_INBOX,
        OpenNewWork | NewThreadNoProject => &ICON_PLUS,
        ToggleModelPicker => &ICON_CPU,
        TogglePlanMode => &ICON_LIST_TODO,
        ToggleSettleThread => &ICON_CHECK_CIRCLE,
        ToggleUnreadThread => &ICON_MAIL,
        ToggleArchiveThread => &ICON_LAYERS,
        TogglePinThread => &ICON_PIN,
        ToggleTerminal | NewTerminal => &ICON_TERMINAL,
        RunScript(_) => &ICON_PLAY,
        OpenFile { .. } => &ICON_FILE,
        ToggleTheme => &ICON_THEME,
        ToggleSidebar | ToggleBoringSidebar => &ICON_LAYERS,
        SelectThread(_) | OpenThreadElsewhere { .. } | SelectThreadAtMessage { .. } => {
            &ICON_THREADS
        }
        SnoozeThreadPreset(_) | SnoozeThreadCustom => &ICON_ALARM_CLOCK,
        MoveThread { up: true } => &ICON_ARROW_UP,
        MoveThread { up: false } => &ICON_ARROW_DOWN,
        MoveThreadToProject { .. } => &ICON_FOLDER,
        HandoffThread => &ICON_SERVER,
        StopActiveThread => &ICON_STOP,
        RegenerateThreadTitle => &ICON_SPARK,
        ForkThread => &ICON_BRANCH,
        OpenThreadFind => &ICON_SEARCH,
        StashDraft => &ICON_STASH,
        ToggleVoiceDictation => &ICON_MIC,
        SwitchTab(WorkspaceTab::Master) => &ICON_SPARK,
        OpenRightPanelLinkedPrs | SwitchTab(WorkspaceTab::PullRequests) => &ICON_PR,
        SwitchTab(WorkspaceTab::Automations) => &ICON_ZAP,
        SwitchTab(WorkspaceTab::Usage) | ToggleUsageStatusBar => &ICON_CHART,
        SwitchTab(WorkspaceTab::Chat) => &ICON_THREADS,
        OpenRightPanelDiff => &ICON_DIFF,
        OpenRightPanelFiles => &ICON_FILE,
        ToggleBrowser => &ICON_GLOBE,
        OpenRightPanelDetails | ToggleThreadWorkspaceCard => &ICON_DOCK_CARD,
        ToggleRightPanel => &INSPECTOR,
        ToggleRightPanelMaximized => &ICON_MAXIMIZE,
        ReopenClosedPanelTab => &ICON_UNDO,
        CopyActiveReference | CopyPrNumber => &ICON_COPY,
        StartLocalServer => &ICON_MONITOR,
        RefreshShell => &ICON_REFRESH,
        ShareGuestLink => &ICON_GUEST,
        _ => &ICON_SPARK,
    }
}

fn result_icon(item: &PaletteItem, active: bool, k: &Kit) -> El {
    let c = &k.c;
    let pr = |state| {
        let look = pr_look(Some(state), false, k);
        (look.icon, look.color)
    };
    let (glyph, ink) = match item.badge {
        Some(PaletteBadge::PrOpen) => pr("open"),
        Some(PaletteBadge::PrAttention) => (&ICON_PR, c.warning.fg),
        Some(PaletteBadge::PrMerged) => pr("merged"),
        Some(PaletteBadge::PrClosed) => pr("closed"),
        Some(PaletteBadge::IssueOpen) => (&ICON_CIRCLE_DOT_DASHED, c.success.fg),
        Some(PaletteBadge::IssueClosed) => (&ICON_CHECK_CIRCLE, merged_color(k)),
        None => {
            if let Some(project) = &item.project_title {
                return project_monogram_inner(project, 21.0, item.settled, k);
            }
            (
                command_icon(&item.action),
                if active { c.icon_accent } else { c.icon_muted },
            )
        }
    };
    row()
        .size(21.0, 21.0)
        .center()
        .child(icon(glyph, 16.0).color(ink))
}

// ASCII case folding keeps the byte offsets valid for non-ASCII filenames and titles.
fn result_title(title: String, query: &str, settled: bool, active: bool, k: &Kit) -> El {
    let trimmed = query.trim_start().trim_start_matches('>').trim();
    let mut spans = Vec::new();
    if !trimmed.is_empty() {
        let lower_query = trimmed.to_ascii_lowercase();
        let mut matches: Vec<_> = lower_query
            .split_whitespace()
            .filter_map(|word| {
                crate::app::find_ignore_ascii_case(&title, word)
                    .map(|start| (start, start + word.len()))
            })
            .collect();
        matches.sort_unstable();
        let mut offset = 0;
        for (start, end) in matches {
            if end > offset {
                spans.push(
                    Span::new(start.max(offset), end)
                        .bold()
                        .color(k.c.text_accent),
                );
                offset = end;
            }
        }
    }
    let mut el = text(title)
        .w_full()
        .font(if active { k.ty.ui_medium } else { k.ty.ui })
        .color(if active {
            k.c.text_strong
        } else if settled {
            k.c.text_muted
        } else {
            k.c.text_base
        })
        .truncate();
    if !spans.is_empty() {
        el = el.spans(spans);
    }
    el
}

fn result_subtitle(
    sub: String,
    query: &str,
    is_message: bool,
    settled: bool,
    active: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut spans = Vec::new();
    let prefix_len = if is_message {
        if sub.starts_with("You: ") {
            let color = if settled && !active {
                c.info.fg.alpha(0.75)
            } else {
                c.info.fg
            };
            spans.push(Span::new(0, "You: ".len()).color(color));
            "You: ".len()
        } else if sub.starts_with("Agent: ") {
            let color = if settled && !active {
                c.success.fg.alpha(0.75)
            } else {
                c.success.fg
            };
            spans.push(Span::new(0, "Agent: ".len()).color(color));
            "Agent: ".len()
        } else {
            0
        }
    } else {
        0
    };
    let trimmed = query.trim_start().trim_start_matches('>').trim();
    if !trimmed.is_empty() && prefix_len < sub.len() {
        let lower_query = trimmed.to_ascii_lowercase();
        let tail = &sub[prefix_len..];
        let mut matches: Vec<_> = lower_query
            .split_whitespace()
            .filter_map(|word| {
                crate::app::find_ignore_ascii_case(tail, word)
                    .map(|start| (prefix_len + start, prefix_len + start + word.len()))
            })
            .collect();
        matches.sort_unstable();
        let hit_color = if settled && !active {
            c.text_base
        } else {
            c.text_strong
        };
        let mut offset = prefix_len;
        for (start, end) in matches {
            let clamped = start.max(offset);
            if end > clamped && sub.is_char_boundary(clamped) && sub.is_char_boundary(end) {
                spans.push(Span::new(clamped, end).bold().color(hit_color));
                offset = end;
            }
        }
    }
    let mut el = text(sub)
        .w_full()
        .font(meta_font(k))
        .color(if settled && !active {
            c.text_faint
        } else {
            c.text_muted
        })
        .truncate();
    if !spans.is_empty() {
        el = el.spans(spans);
    }
    el
}

fn result_content(
    title: String,
    query: &str,
    subtitle: Option<String>,
    is_message: bool,
    settled: bool,
    active: bool,
    k: &Kit,
) -> El {
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(result_title(title, query, settled, active, k))
        .children(subtitle.map(|sub| result_subtitle(sub, query, is_message, settled, active, k)))
}

fn picker_row(key: String, title: String, selected: bool, k: &Kit) -> El {
    pressable(
        row()
            .key(key)
            .role("button")
            .label(title)
            .a11y_selected(selected)
            .w_full()
            .min_h(35.0)
            .px(10.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md),
        selected,
        k,
    )
}

/// How far the results fade at the edges of the list. Shorter than elsewhere: the list is short,
/// and what is at its edge is often what is looked for.
const RESULTS_FADE: f32 = 12.0;

/// The keys that run a result, quieter on the picked one, whose tint they would box in.
fn result_keys(keys: impl Into<String>, active: bool, k: &Kit) -> El {
    let cap = key_cap(keys, k);
    if active {
        cap.fill(k.c.bg_accent.alpha(0.12)).border(1.0, Color::TRANSPARENT)
    } else {
        cap
    }
}

fn section_heading(label: &'static str, first: bool, k: &Kit) -> El {
    text(label)
        .key(format!("heading/{label}"))
        .px(10.0)
        .pt(if first { 2.0 } else { 10.0 })
        .pb(4.0)
        .font(meta_medium_font(k))
        .color(k.c.text_faint)
}

fn result_list(area: &'static str, scroll: &'static str, list: El, k: &Kit) -> El {
    rune_kit::scroll_bar(
        k,
        area,
        scroll,
        col()
            .w_full()
            .max_h(380.0)
            .scroll(ScrollSpec::default())
            .scroll_edge_fade(RESULTS_FADE)
            .child(list),
    )
    .w_full()
    .max_h(380.0)
}

fn picker_footer(k: &Kit) -> El {
    let hint = |key: &'static str, label: &'static str| {
        row()
            .gap(5.0)
            .center_y()
            .child(key_cap(key, k))
            .child(text(label).font(meta_font(k)).color(k.c.text_muted))
    };
    row()
        .w_full()
        .h(CONTROL_H_LG)
        .px(14.0)
        .gap(14.0)
        .center_y()
        .fill(k.c.bg_deep)
        .child(hint("↑↓", "Navigate"))
        .child(hint("↩", "Select"))
        .child(hint("Esc", "Close"))
        .child(el().grow(1.0))
}

fn picker_button(key: &'static str, label: &'static str, glyph: &'static Icon, k: &Kit) -> El {
    icon_tile(26.0, 6.0, label, glyph, 15.0, k.c.icon_muted, k).key(key)
}

fn picker_header(s: &AppState, k: &Kit) -> El {
    let commands = s.active_modal == ActiveModal::CommandPalette;
    let (query, key, hint) = if commands {
        let hint = match s.effective_palette_scope() {
            PaletteScope::All => "Search commands, threads, pull requests, and issues",
            PaletteScope::Commands => "Search commands or shortcuts",
            PaletteScope::Threads => "Search by thread, project, or branch",
            PaletteScope::Files => "Open a file by name, or a line of it with name:12",
            PaletteScope::PullRequests => "Search by title, #number, repository, or @author",
            PaletteScope::Issues => "Search by title, issue key, or label",
        };
        (&s.palette_query, "palette-search-input", hint)
    } else {
        (
            &s.new_thread_search,
            "new-thread-search-input",
            "Search projects by name or path",
        )
    };
    let field = TextInput::new(query)
        .plain()
        .text_style(TextStyle { size: k.text_size(15.0), line_height: k.text_size(20.0), ..k.ty.ui })
        .width(None)
        .placeholder(hint)
        .on_edit(move |s: &mut AppState| {
            if commands {
                &mut s.palette_query
            } else {
                &mut s.new_thread_search
            }
        })
        .on_change(move |s: &mut AppState, tx| {
            if commands {
                s.palette_selected_idx = 0;
                s.look_for_files();
                s.sync_palette_thread_search();
                tx.scroll_to_y("palette-scroll", 0.0);
            } else {
                s.new_thread_selected_idx = 0;
                tx.scroll_to_y("new-thread-scroll", 0.0);
            }
        })
        .on_key_preview(AppState::picker_key)
        .on_submit(move |s: &mut AppState, tx| {
            if commands {
                s.palette_accept_selected()
            } else {
                s.new_thread_accept_selected()
            }
            s.apply_pending_layout_effects(tx);
        })
        .build(k)
        .label(hint)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .key(key);

    let leading = if !commands && s.new_thread_from_palette {
        picker_button("new-thread-back", "Back to commands", &ICON_ARROW_LEFT, k)
            .on_press(AppState::back_from_new_thread)
    } else {
        icon(&ICON_SEARCH, 17.0).color(k.c.icon_muted)
    };
    let mut header = row()
        .w_full()
        .h(52.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .child(leading)
        .child(field);
    if !query.text.is_empty() {
        header = header.child(
            picker_button("picker-clear", "Clear search", &ICON_CLOSE, k).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    if commands {
                        s.palette_query = rune::TextEdit::new("");
                        s.set_palette_scope(s.palette_scope, tx);
                    } else {
                        s.new_thread_search = rune::TextEdit::new("");
                        s.new_thread_selected_idx = 0;
                        tx.focus(key, false);
                        tx.scroll_to_y("new-thread-scroll", 0.0);
                    }
                },
            ),
        );
    } else {
        header = header.child(
            picker_button("picker-close", "Close", &ICON_CLOSE, k).on_press(AppState::close_picker),
        );
    }
    header
}

fn scope_bar(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut bar = row()
        .key("palette-scopes")
        .w_full()
        .px(12.0)
        .pb(10.0)
        .gap(4.0)
        .center_y();
    for scope in PaletteScope::ALL {
        let selected = scope == s.effective_palette_scope();
        bar = bar.child(
            row()
                .key(format!("palette-scope/{scope:?}"))
                .role("button")
                .label(scope.label())
                .a11y_selected(selected)
                .h(CONTROL_H_TOOLBAR)
                .px(10.0)
                .radius(k.radius.md)
                .center()
                .fill(if selected {
                    neutral_selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.set_palette_scope(scope, tx))
                .child(text(scope.label()).font(k.ty.ui_medium).color(if selected {
                    c.text_strong
                } else {
                    c.text_muted
                })),
        );
    }
    bar.child(el().grow(1.0)).child(key_cap("Tab", k))
}

/// Why the picker has no files to list.
fn no_files<'a>(s: &'a AppState, name: &str) -> &'a str {
    if s.active_workspace_cwd().is_none() {
        "Open a thread to look through its files"
    } else if s.is_looking_for_files() {
        if name.is_empty() { "Loading files…" } else { "Looking for files…" }
    } else if let Some(error) = s.file_names_error().filter(|_| !name.is_empty()) {
        error
    } else if name.is_empty() && !s.has_file_index() {
        "Type a name to look for it"
    } else if name.is_empty() {
        "This folder has no files"
    } else {
        "No matches"
    }
}

pub(super) fn mount_command_palette(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::CommandPalette {
        return;
    }
    let c = &k.c;
    let items = s.palette_items();
    let count = items.len();
    let cursor = s.palette_selected_idx.min(count.saturating_sub(1));
    let scope = s.effective_palette_scope();
    let query = match scope {
        PaletteScope::Files => name_and_line(&s.palette_query.text).0,
        _ => &s.palette_query.text,
    };
    let searching_threads = matches!(scope, PaletteScope::All | PaletteScope::Threads)
        && s.is_palette_thread_search_pending();
    let thread_search_error = matches!(scope, PaletteScope::All | PaletteScope::Threads)
        .then(|| s.palette_thread_search_error.as_deref())
        .flatten();
    let mut list = col().w_full().px(9.0).py(8.0).gap(2.0);
    if let Some(err) = thread_search_error
        && !searching_threads
    {
        list = list.child(
            row()
                .key("palette-search-error")
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .radius(k.radius.md)
                .center_y()
                .fill(c.warning.bg.alpha(0.35))
                .child(icon(&ICON_ALERT_TRIANGLE, 13.0).color(c.warning.fg).shrink_by(0.0))
                .child(
                    text(err.to_owned())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_base)
                        .wrap(),
                )
                .child(
                    Button::new("Retry")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Neutral)
                        .on_press(|s: &mut AppState| {
                            s.retry_palette_thread_search();
                        })
                        .build(k)
                        .shrink_by(0.0)
                        .key("palette-search-retry"),
                ),
        );
    }
    if items.is_empty() && searching_threads {
        list = list.child(
            col()
                .key("palette-search-pending")
                .w_full()
                .py(26.0)
                .gap(8.0)
                .center()
                .child(loading_spinner(18.0, c.icon_muted))
                .child(
                    text("Searching threads and messages…")
                        .font(k.ty.body_medium)
                        .color(c.text_muted),
                ),
        );
    } else if items.is_empty() {
        let title = if scope == PaletteScope::Files {
            no_files(s, query)
        } else if query.trim().is_empty() {
            match scope {
                PaletteScope::Threads => "No recent threads",
                PaletteScope::PullRequests => "No open pull requests",
                PaletteScope::Issues => "No open issues",
                _ => "No results",
            }
        } else {
            "No matches"
        };
        let retry = if scope == PaletteScope::All {
            "Clear search"
        } else {
            "Search all"
        };
        list = list.child(
            col()
                .key("palette-empty")
                .w_full()
                .py(26.0)
                .gap(8.0)
                .center()
                .child(icon(&ICON_SEARCH, 20.0).color(c.icon_muted))
                .child(text(title).font(k.ty.body_medium).color(c.text_base))
                .child(
                    row()
                        .key("palette-reset")
                        .role("button")
                        .label(retry)
                        .px(10.0)
                        .h(28.0)
                        .center()
                        .radius(6.0)
                        .hover_fill(c.layer_02)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if scope == PaletteScope::All {
                                s.palette_query = rune::TextEdit::new("");
                            }
                            s.set_palette_scope(PaletteScope::All, tx);
                        })
                        .child(text(retry).font(k.ty.ui_medium).color(c.text_accent)),
                ),
        );
    }

    let mut last_group = None;
    for (idx, item) in items.into_iter().enumerate() {
        if last_group != Some(item.group) {
            last_group = Some(item.group);
            let heading = if item.group == "Threads" && query.trim().is_empty() {
                "Recent threads"
            } else {
                item.group
            };
            list = list.child(section_heading(heading, idx == 0, k));
        }
        let active = cursor == idx;
        let mark = result_icon(&item, active, k);
        let current = matches!(
            &item.action,
            PaletteAction::SelectThread(id)
                | PaletteAction::SelectThreadAtMessage {
                    server: None,
                    thread: id,
                    ..
                } if s.selected_thread.as_ref() == Some(id)
        );
        let has_detail =
            item.project_title.is_some()
                || matches!(item.action, PaletteAction::ToggleModelPicker)
                || matches!(item.action, PaletteAction::OpenFile { .. }) && !item.subtitle.is_empty();
        let is_message = item.group == "In messages";
        let settled = item.settled;
        let content = result_content(
            item.title.clone(),
            query,
            has_detail.then_some(item.subtitle),
            is_message,
            settled,
            active,
            k,
        );
        let mut entry = picker_row(item.id, item.title, active, k)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.run_palette_action(item.action.clone());
                s.apply_pending_layout_effects(tx);
            })
            .child(mark)
            .child(content);
        if let Some(sc) = item.shortcut {
            entry = entry.child(result_keys(sc, active, k));
        } else if current {
            entry = entry.child(meta_text("Current", k));
        } else if settled {
            entry = entry.child(
                row()
                    .gap(4.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(icon(&ICON_CHECK_CIRCLE, 12.0).color(c.text_faint))
                    .child(text("Settled").font(meta_font(k)).color(c.text_faint)),
            );
        }
        list = list.child(entry);
    }
    if count > 0 && searching_threads {
        list = list.child(
            row()
                .key("palette-search-pending")
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(7.0)
                .center_y()
                .child(loading_spinner(12.0, c.text_muted))
                .child(
                    text("Searching older threads and messages…")
                        .font(meta_font(k))
                        .color(c.text_muted),
                ),
        );
    }

    let header = col()
        .w_full()
        .child(picker_header(s, k))
        .child(scope_bar(s, k));
    let results = result_list("palette-area", "palette-scroll", list, k);
    let mut footer = picker_footer(k);
    if count > 0 {
        footer = footer.child(
            num(format!("{} / {count}", cursor + 1), meta_font(k), c.text_muted),
        );
    }
    mount_palette_overlay("command-palette", header, results, footer, k, layer);
}

pub(super) fn mount_new_thread(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::NewThread {
        return;
    }
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let entries = s.new_thread_picker_entries();
    let cursor = s
        .new_thread_selected_idx
        .min(entries.len().saturating_sub(1));
    let current = s.active_thread().map(|t| t.project_id.as_str());
    let mut list = col()
        .w_full()
        .px(9.0)
        .py(8.0)
        .gap(2.0)
        .child(section_heading("New thread in", true, k));

    if entries.is_empty() || !can_operate {
        let label = if !can_operate {
            "You need write access to start a thread."
        } else {
            "No matching projects"
        };
        list = list.child(
            row()
                .w_full()
                .py(24.0)
                .center()
                .child(text(label).font(k.ty.ui).color(c.text_muted)),
        );
    } else {
        let mut number = 0usize;
        for (idx, project) in entries.into_iter().enumerate() {
            let active = idx == cursor;
            let (key, title, mark, shortcut) = if let Some(p) = &project {
                number += 1;
                (
                    format!("new-thread-proj-{idx}"),
                    p.title.clone(),
                    project_monogram_badge(&p.title, 22.0, k),
                    (number <= 9).then(|| format!("⌘{number}")),
                )
            } else {
                (
                    "new-thread-no-project".to_owned(),
                    "No project".to_owned(),
                    row()
                        .size(22.0, 22.0)
                        .center()
                        .child(icon(&ICON_THREADS, 16.0).color(c.icon_muted)),
                    Some("⌥⌘N".to_owned()),
                )
            };
            let folder = project
                .as_ref()
                .map(|p| p.workspace_root.clone())
                .or_else(|| s.scratch_workspace_root.clone());
            let content = result_content(
                title.clone(),
                &s.new_thread_search.text,
                folder,
                false,
                false,
                active,
                k,
            );
            let mut entry = picker_row(key, format!("New thread in {title}"), active, k)
                .child(mark)
                .child(content);
            if let Some(p) = &project {
                if Some(p.id.as_str()) == current {
                    entry = entry.child(meta_text("Current", k));
                }
                if p.pinned_at.is_some() {
                    entry = entry.child(icon(&ICON_PIN, 13.0).color(c.icon_muted));
                }
            }
            if let Some(sc) = shortcut {
                entry = entry.child(result_keys(sc, active, k));
            }
            let pid = project.map(|p| p.id.clone());
            list = list.child(entry.on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.launch_new_thread_for_project(pid.clone());
                s.apply_pending_layout_effects(tx);
            }));
        }
    }

    let worktree = s.new_thread_worktree;
    let workspace = if worktree { "New worktree" } else { "Local" };
    let mut footer = picker_footer(k)
        .child(icon(&ICON_MONITOR, 13.0).color(c.icon_muted))
        .child(
            text(s.draft_hero_environment_label())
                .max_w(150.0)
                .truncate()
                .font(meta_font(k))
                .color(c.text_muted),
        );
    if can_operate {
        footer = footer.child(
            row()
                .key("new-thread-worktree")
                .role("button")
                .label("Use a new worktree for project threads")
                .a11y_selected(worktree)
                .h(CONTROL_H_SM)
                .px(8.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .center_y()
                .fill(if worktree {
                    selection_fill(k)
                } else {
                    c.layer_01
                })
                .border(
                    1.0,
                    if worktree {
                        c.bg_accent.alpha(0.55)
                    } else {
                        c.border_weak
                    },
                )
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.set_new_thread_worktree(!s.new_thread_worktree);
                    tx.focus("new-thread-search-input", false);
                })
                .child(
                    icon(if worktree { &ICON_BRANCH } else { &ICON_FOLDER }, 13.0)
                        .color(c.icon_muted),
                )
                .child(text(workspace).font(meta_medium_font(k)).color(c.text_base)),
        );
    }
    let results = result_list("new-thread-area", "new-thread-scroll", list, k);
    mount_palette_overlay("new-thread", picker_header(s, k), results, footer, k, layer);
}

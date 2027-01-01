#![forbid(unsafe_code)]

pub mod annotate;
pub mod automations_view;
pub mod browser;
pub mod composer;
pub mod custom;
pub mod dialogs;
pub mod diff_view;
pub mod environments_map;
pub mod files_view;
pub mod host_pressure;
pub mod inspector;
pub(crate) mod issue_view;
pub(crate) mod line_notes;
pub mod master_home;
pub mod master_new_work;
pub mod master_thread;
pub mod native_menus;
pub mod popout;
pub mod pr_detail_view;
pub mod pr_page;
pub mod pr_review;
pub mod prs_issues_view;
pub mod rail;
pub mod right_panel;
pub mod sidebar;
pub mod terminal;
pub mod theme;
pub mod timeline;
pub mod usage_bar;
pub mod usage_view;

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, Cx, El, IntoPressHandler, SurfaceFit, Tx, col, el, icon, row, text};
use rune_kit::shell::{INSPECTOR, SIDEBAR, SplitView, Toolbar};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, Tooltip,
};

use crate::app::{ActiveModal, AppState, WorkspaceTab};
use crate::ui::theme::{
    CONTROL_H_TOOLBAR, ICON_ARROW_LEFT, ICON_ARROW_RIGHT, ICON_CLOSE, ICON_COPY, ICON_DOCK_CARD,
    ICON_IMAGE, ICON_PANEL_BOTTOM, ICON_PLUS, ICON_SEARCH, TabStop as _, icon_tooltip, status_dot,
};

/// Below this the buttons for a thread lose their names.
const TOOLBAR_LABELS_W: f32 = 1560.0;
/// Below this so does the one of the project's script, which nothing else names.
const TOOLBAR_SCRIPT_W: f32 = 1300.0;
/// Below this the pages are icons on a thread's page, whose title and buttons need the room.
const NAV_LABELS_THREAD_W: f32 = 1240.0;
/// Below this they are icons on every page.
const NAV_LABELS_W: f32 = 860.0;

/// The width the breadcrumb gives a project's name, or `None` when the title needs the `room`
/// that the buttons on both sides leave.
fn breadcrumb_project_w(room: f32, has_parent: bool) -> Option<f32> {
    let needed = if has_parent { 330.0 } else { 220.0 };
    (room >= needed).then(|| (room * 0.35).clamp(80.0, 220.0))
}

#[allow(clippy::too_many_arguments)]
fn toolbar_icon_btn<M>(
    key: &'static str,
    glyph: &'static rune::Icon,
    label: &'static str,
    shortcut: &'static str,
    active: bool,
    disabled: bool,
    on_press: impl IntoPressHandler<M>,
    k: &Kit,
) -> El {
    let mut button = IconButton::new(glyph)
        .label(label)
        .control_size(ControlSize::Regular)
        .side(CONTROL_H_TOOLBAR)
        .variant(if active { IconButtonVariant::Ghost } else { IconButtonVariant::GhostMuted })
        .disabled(disabled)
        .on_press(on_press)
        .build(k)
        .radius(k.radius.sm);
    if active {
        button = button.fill(theme::neutral_selection_fill(k));
    }
    icon_tooltip(button, key, label, Some(shortcut), Placement::Bottom)
}

/// Runs one of the project's scripts, and offers the others.
fn script_button(s: &AppState, width: f32, k: &Kit) -> Option<El> {
    let c = &k.c;
    let script = s.main_script().filter(|_| s.can("terminal:operate"))?;
    let enabled = s.can_open_terminal();
    let ink = if enabled { c.icon_muted } else { c.text_faint.alpha(0.45) };
    let part = |label: String| {
        let part = row()
            .role("button")
            .label(label)
            .h(CONTROL_H_TOOLBAR)
            .radius(k.radius.sm)
            .center_y();
        if enabled {
            part.tab_stop(k).cursor(Cursor::Pointer).hover_fill(c.layer_02)
        } else {
            part.aria_disabled(true)
        }
    };
    let name = (width >= TOOLBAR_SCRIPT_W).then(|| {
        text(script.name.clone())
            .max_w(130.0)
            .font(k.ty.small_medium)
            .color(if enabled { c.text_muted } else { c.text_faint.alpha(0.6) })
            .truncate()
    });
    let mut run = part(format!("Run {}", script.name))
        .px(6.0)
        .gap(5.0)
        .child(icon(&theme::ICON_PLAY, 12.0).color(ink))
        .children(name);
    if enabled {
        let id = script.id.clone();
        run = run.on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.run_script(&id);
            s.apply_pending_layout_effects(tx);
        });
    }
    // What a click runs, since only its name is on the button. Flatten multi-line scripts and
    // strip control characters so hidden lines or escape sequences are visible in the tooltip.
    let flattened: String = script
        .command
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ; ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let mut shown: String = flattened.chars().take(160).collect();
    if shown.len() < flattened.len() {
        shown.push('…');
    }
    let run = icon_tooltip(
        run,
        "toolbar-run-script",
        format!("Run {}: {shown}", script.name),
        None,
        Placement::Bottom,
    );
    let more = (s.project_scripts().len() > 1).then(|| {
        let mut more = part("Project scripts".to_owned())
            .px(3.0)
            .child(icon(&theme::ICON_CHEVRON_DOWN, 11.0).color(ink));
        if enabled {
            more = more.on_press(|s: &mut AppState, tx: &mut Tx| {
                native_menus::open_scripts_menu(s, tx);
            });
        }
        icon_tooltip(more, "toolbar-scripts-menu", "Project scripts", None, Placement::Bottom)
    });
    Some(row().key("toolbar-scripts").center_y().shrink_by(0.0).child(run).children(more))
}

/// The bar along the top of the window: r3's pages, where the user is, and what there is to do
/// there. `inset` clears the window buttons.
fn build_toolbar(s: &AppState, width: f32, inset: f32, k: &Kit) -> El {
    let c = &k.c;
    let dark = theme::is_dark(k);
    let show_labels = width >= TOOLBAR_LABELS_W;
    let on_threads_page = s.on_threads_page();
    let nav_labels =
        width >= if on_threads_page { NAV_LABELS_THREAD_W } else { NAV_LABELS_W };
    let has_nav = !rail::is_shown(s);
    let is_list_open = s.is_thread_list_visible();
    let list_toggle = toolbar_icon_btn(
        "sidebar-toggle",
        &SIDEBAR,
        if is_list_open { "Hide thread list" } else { "Show thread list" },
        "⌘B",
        false,
        s.needs_connection(),
        |s: &mut AppState, tx: &mut Tx| {
            s.toggle_thread_list();
            s.apply_pending_layout_effects(tx);
        },
        k,
    )
    .expanded(is_list_open)
    .shrink_by(0.0);
    let can_back = s.can_navigate_back();
    let can_forward = s.can_navigate_forward();
    let history_nav =
        custom::memo("toolbar-history", (dark, has_nav, can_back, can_forward), || {
            row()
                .gap(2.0)
                .center_y()
                .shrink_by(0.0)
                .child(toolbar_icon_btn(
                    "nav-back",
                    &ICON_ARROW_LEFT,
                    "Navigate back",
                    "⌘[",
                    false,
                    !can_back,
                    |s: &mut AppState, tx: &mut Tx| {
                        s.navigate_back_in_window(tx);
                    },
                    k,
                ))
                .child(toolbar_icon_btn(
                    "nav-forward",
                    &ICON_ARROW_RIGHT,
                    "Navigate forward",
                    "⌘]",
                    false,
                    !can_forward,
                    |s: &mut AppState, tx: &mut Tx| {
                        s.navigate_forward_in_window(tx);
                    },
                    k,
                ))
                .children(has_nav.then(|| {
                    theme::v_hairline(k)
                        .key("toolbar-history-div")
                        .h(14.0)
                        .mx(4.0)
                        .shrink_by(0.0)
                }))
        });
    let nav = has_nav.then(|| rail::nav_bar(s, nav_labels, k));
    let server = rail::server_button(s, nav_labels, k);
    let lights = (inset > 0.0)
        .then(|| el().key("toolbar-lights").w(inset).h_full().shrink_by(0.0).a11y_hidden());
    let bar = Toolbar::new().label("Workspace toolbar");
    let bar = lights
        .into_iter()
        .chain([list_toggle, history_nav])
        .chain(nav)
        .fold(bar, Toolbar::leading);

    if s.needs_connection() && s.on_threads_page() {
        let trailing_ver = (dark, show_labels, true);
        let trailing_group = custom::memo("toolbar-trailing", trailing_ver, || {
            let palette_trigger = row()
                .role("button")
                .tab_stop(k)
                .label("Open command palette")
                .h(CONTROL_H_TOOLBAR)
                .mr(0.0)
                .px(8.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if dark { c.layer_01.alpha(0.75) } else { c.layer_01 })
                .border(1.0, c.border_weak)
                .hover_fill(c.layer_02)
                .on_press(|s: &mut AppState| s.open_modal(ActiveModal::CommandPalette))
                .child(icon(&ICON_SEARCH, 14.0).color(c.icon_muted))
                .children(
                    show_labels
                        .then(|| text("Commands").font(theme::meta_font(k)).color(c.text_muted)),
                )
                .child(text("⌘K").font(k.ty.small).color(c.text_faint));
            row().shrink_by(0.0).gap(2.0).center_y().child(icon_tooltip(
                palette_trigger,
                "palette-toggle",
                "Open command palette",
                Some("⌘K"),
                Placement::Bottom,
            ))
        });
        let bar = bar.trailing(trailing_group);
        let bar = match host_pressure::toolbar_warning_button(s, k) {
            Some(warning) => bar.trailing(warning),
            None => bar,
        };
        return bar.trailing(server).build(k);
    }

    let active = s.active_thread();
    let project_info = active
        .and_then(|t| s.project_for(&t.project_id))
        .map(|p| (p.id.as_str(), p.title.as_str()));
    let can_operate = s.can("orchestration:operate");
    let title = active
        .map(|t| crate::protocol::single_line_title(&t.title))
        .or_else(|| {
            s.selected_thread
                .as_deref()
                .and_then(|tid| s.subagent_record_for_child(tid))
                .and_then(|r| r.title.clone())
                .map(|t| {
                    crate::protocol::single_line_title(
                        &crate::protocol::format_subagent_display_title(&t),
                    )
                })
        })
        .unwrap_or_else(|| {
            if s.selected_thread.is_some() {
                "Loading thread…".to_owned()
            } else {
                "r3".to_owned()
            }
        });

    let parent_thread = active
        .and_then(|t| t.lineage.as_ref())
        .and_then(|l| l.parent_thread_id.as_deref())
        .and_then(|pid| {
            s.thread_by_id(pid)
                .map(|t| (t.id.as_str(), crate::protocol::single_line_title(&t.title)))
        });

    // The bar's own buttons already name these pages, unless they are on a rail.
    let hub_title = match s.active_tab {
        WorkspaceTab::Master
        | WorkspaceTab::PullRequests
        | WorkspaceTab::Automations
        | WorkspaceTab::Usage
            if has_nav =>
        {
            Some((String::new(), false))
        }
        WorkspaceTab::Master => Some(("Hub".to_owned(), false)),
        WorkspaceTab::PullRequests => Some(("Pull requests & issues".to_owned(), false)),
        WorkspaceTab::Automations => Some(("Automations".to_owned(), false)),
        WorkspaceTab::Usage => Some(("Usage".to_owned(), false)),
        WorkspaceTab::Panel => Some((s.panel_page_title(), true)),
        WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => None,
    };
    let main_script = s.main_script();
    let script_w = match main_script {
        None => 0.0,
        Some(_) if width >= TOOLBAR_SCRIPT_W => 180.0,
        Some(_) => 45.0,
    };
    // About what everything but the breadcrumb takes.
    let taken_w = inset
        + 80.0
        + match (has_nav, nav_labels) {
            (true, true) => 405.0,
            (true, false) => 142.0,
            (false, _) => 0.0,
        }
        + if show_labels { 350.0 } else { 220.0 }
        + script_w
        + if nav_labels { 140.0 } else { 44.0 };
    let proj_max_w = project_info
        .and_then(|_| breadcrumb_project_w(width - taken_w, parent_thread.is_some()));
    let parent_max_w = parent_thread.as_ref().map(|_| (width * 0.18).min(180.0));
    let active_status = active.map(|thr| {
        let child = s.child_ask_for(&thr.id);
        let attention = theme::thread_attention_with(thr, child, k);
        (attention, thr.is_busy())
    });
    let regenerating_title =
        active.is_some_and(crate::protocol::ThreadShell::is_regenerating_title);
    let has_title = hub_title.as_ref().is_none_or(|(title, _)| !title.is_empty());
    let show_leading_div = has_title;

    let leading_ver = {
        let mut lh = theme::FastHasher::new();
        dark.hash(&mut lh);
        show_leading_div.hash(&mut lh);
        if let Some((ref hub, trunc)) = hub_title {
            (1u8, hub.as_str(), trunc).hash(&mut lh);
        } else {
            0u8.hash(&mut lh);
            project_info.hash(&mut lh);
            can_operate.hash(&mut lh);
            proj_max_w.map(f32::to_bits).hash(&mut lh);
            if let Some((pid, ref ptitle)) = parent_thread {
                (1u8, pid, ptitle.as_str(), parent_max_w.map(f32::to_bits)).hash(&mut lh);
            } else {
                0u8.hash(&mut lh);
            }
            title.hash(&mut lh);
            regenerating_title.hash(&mut lh);
            match active_status {
                Some((Some((lbl, col)), busy)) => {
                    (
                        2u8,
                        lbl,
                        col.r.to_bits(),
                        col.g.to_bits(),
                        col.b.to_bits(),
                        col.a.to_bits(),
                        busy,
                    )
                        .hash(&mut lh);
                }
                Some((None, busy)) => (1u8, busy).hash(&mut lh),
                None => 0u8.hash(&mut lh),
            }
        }
        lh.finish()
    };

    let leading_group = custom::memo("toolbar-leading", leading_ver, || {
        // Page title or `ChatHeader` breadcrumb (`[JR] project / title`).
        let mut leading_group = row()
            .gap(6.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .children(show_leading_div.then(|| {
                theme::v_rule(k).key("toolbar-nav-div").h(14.0).shrink_by(0.0)
            }));

        if !has_title {
            return leading_group;
        }
        if let Some((hub_title, truncate)) = hub_title {
            let mut label = text(hub_title)
                .key("toolbar-hub-title")
                .font(k.ty.ui_medium)
                .color(c.text_base);
            if truncate {
                label = label.truncate();
            }
            leading_group = leading_group.child(label);
        } else {
            if let Some((proj_id, proj)) = project_info {
                let mut proj_el = row()
                    .gap(6.0)
                    .px(4.0)
                    .py(2.0)
                    .radius(4.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(
                        sidebar::project_monogram_badge(proj, 16.0, k).key("toolbar-proj-icon"),
                    );
                // The monogram already names the project, so in a tight toolbar its name makes way
                // for the title. Where there is room for it, the title is what shortens.
                if let Some(max_w) = proj_max_w {
                    // The badge, the gap and the padding come with it.
                    proj_el = proj_el.max_w(max_w + 30.0).child(
                        text(proj.to_owned())
                            .key("toolbar-proj-name")
                            .max_w(max_w)
                            .font(k.ty.ui)
                            .color(c.text_muted)
                            .truncate()
                            // After `truncate`, which lets the text shrink.
                            .shrink_by(0.0),
                    );
                }
                let proj_item = if can_operate {
                    let pid = proj_id.to_owned();
                    let label = format!("New thread in {proj}");
                    icon_tooltip(
                        proj_el
                            .role("button")
                            .label(label.clone())
                            .tab_stop(k)
                            .cursor(Cursor::Pointer)
                            .hover_fill(c.layer_02)
                            .press_fill(c.layer_03)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.start_new_draft_thread_for_project(Some(pid.clone()), false);
                                s.apply_pending_layout_effects(tx);
                            }),
                        "toolbar-proj-btn",
                        label,
                        None,
                        Placement::Bottom,
                    )
                } else {
                    proj_el.key("toolbar-proj-btn")
                };
                leading_group = leading_group.child(proj_item);
                if proj_max_w.is_some() {
                    leading_group = leading_group.child(
                        text("/")
                            .key("toolbar-proj-sep")
                            .shrink_by(0.0)
                            .font(k.ty.ui)
                            .color(c.text_faint),
                    );
                }
            }
            if let Some((parent_id, parent_title)) = parent_thread {
                let parent_id = parent_id.to_owned();
                leading_group = leading_group
                    .child(
                        row()
                            .key("toolbar-parent-thread")
                            .role("button")
                            .label(format!("Open parent thread: {parent_title}"))
                            .px(3.0)
                            .py(1.0)
                            .radius(4.0)
                            .tab_stop(k)
                            .cursor(Cursor::Pointer)
                            .hover_fill(c.layer_02)
                            .shrink()
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.select_thread(parent_id.clone());
                                s.apply_pending_layout_effects(tx);
                            })
                            .child(
                                text(parent_title)
                                    .max_w(parent_max_w.unwrap_or(180.0))
                                    .font(k.ty.ui)
                                    .color(c.text_muted)
                                    .truncate(),
                            ),
                    )
                    .child(
                        text("/")
                            .key("toolbar-parent-sep")
                            .font(k.ty.ui)
                            .color(c.text_faint),
                    );
            }
            let mut title_el = text(title)
                .key("toolbar-thread-title")
                .min_w(0.0)
                .shrink()
                .font(k.ty.ui_medium)
                .color(if regenerating_title {
                    c.text_muted
                } else {
                    c.text_base
                })
                .truncate();
            if regenerating_title {
                title_el = title_el.shader(timeline::thinking_shimmer_shader(c.text_strong));
            }
            leading_group = leading_group.child(title_el);
            if let Some((attention, busy)) = active_status {
                if let Some((label, color)) = attention {
                    leading_group = leading_group.child(
                        row()
                            .key("toolbar-thread-status")
                            .px(6.0)
                            .py(2.0)
                            .radius(5.0)
                            .shrink_by(0.0)
                            .fill(color.alpha(0.12))
                            .child(text(label).font(k.ty.small_medium).color(color)),
                    );
                } else if busy {
                    leading_group = leading_group.child(status_dot(c.text_accent));
                }
            }
        }
        leading_group
    });

    let right_panel_open = s.is_right_panel_open();
    let has_card = active.is_some()
        && !s.is_active_thread_draft_hero()
        && matches!(
            s.active_tab,
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files
        );
    let active_surface_id = right_panel_open
        .then(|| s.active_right_panel_surface().map(|surface| surface.id.as_str()))
        .flatten();
    let diff_selected = active_surface_id.is_some_and(|id| id.eq_ignore_ascii_case("Diff"));
    let files_selected = active_surface_id.is_some_and(|id| id.eq_ignore_ascii_case("Files"));
    let card_shown = has_card && s.thread_card_shown();
    let terminal_active = on_threads_page && s.terminal_host().is_some();
    let has_right_panel = on_threads_page && s.has_right_panel_page();

    let trailing_ver = {
        let mut th = theme::FastHasher::new();
        dark.hash(&mut th);
        on_threads_page.hash(&mut th);
        show_labels.hash(&mut th);
        (width >= TOOLBAR_SCRIPT_W).hash(&mut th);
        has_card.hash(&mut th);
        right_panel_open.hash(&mut th);
        diff_selected.hash(&mut th);
        files_selected.hash(&mut th);
        card_shown.hash(&mut th);
        terminal_active.hash(&mut th);
        has_right_panel.hash(&mut th);
        if has_card {
            let can_term = s.can("terminal:operate");
            can_term.hash(&mut th);
            if can_term {
                s.can_open_terminal().hash(&mut th);
                if let Some(sc) = main_script {
                    (1u8, sc.id.as_str(), sc.name.as_str(), sc.command.as_str()).hash(&mut th);
                    (s.project_scripts().len() > 1).hash(&mut th);
                } else {
                    0u8.hash(&mut th);
                }
            }
        }
        th.finish()
    };

    let trailing_group = custom::memo("toolbar-trailing", trailing_ver, || {
        // Right-side controls: workspace/panel actions and Command Palette (`⌘K`).
        let card_toggle = has_card.then(|| {
            toolbar_icon_btn(
                "thread-card-toggle",
                &ICON_DOCK_CARD,
                "Toggle thread details",
                "⇧⌘B",
                card_shown,
                false,
                |s: &mut AppState| s.toggle_thread_workspace_card(),
                k,
            )
        });
        let palette_trigger = row()
            .role("button")
            .tab_stop(k)
            .label("Open command palette")
            .h(CONTROL_H_TOOLBAR)
            .px(8.0)
            .gap(6.0)
            .radius(k.radius.sm)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(if dark { c.layer_01.alpha(0.75) } else { c.layer_01 })
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState| s.open_modal(ActiveModal::CommandPalette))
            .child(icon(&ICON_SEARCH, 14.0).color(c.icon_muted))
            .children(
                show_labels.then(|| text("Commands").font(theme::meta_font(k)).color(c.text_muted)),
            )
            .child(text("⌘K").font(k.ty.small).color(c.text_faint));
        let workspace_actions = has_card.then(|| {
            let action = |tab,
                          glyph: &'static rune::Icon,
                          label: &'static str,
                          key,
                          shortcut,
                          selected: bool| {
                let mut button = row()
                    .role("button")
                    .tab_stop(k)
                    .label(label)
                    .h(CONTROL_H_TOOLBAR)
                    .px(6.0)
                    .gap(4.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .fill(if selected {
                        theme::neutral_selection_fill(k)
                    } else {
                        Color::TRANSPARENT
                    })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.switch_tab(tab);
                        s.apply_pending_layout_effects(tx);
                    })
                    .child(
                        icon(glyph, 14.0).color(if selected { c.text_base } else { c.icon_muted }),
                    );
                if show_labels {
                    button = button.child(text(label).font(k.ty.small_medium).color(
                        if selected {
                            c.text_base
                        } else {
                            c.text_muted
                        },
                    ));
                }
                icon_tooltip(button, key, label, Some(shortcut), Placement::Bottom)
            };
            row()
                .gap(2.0)
                .center_y()
                .child(action(
                    WorkspaceTab::Diff,
                    &theme::ICON_DIFF,
                    "Diff",
                    "toolbar-diff",
                    "⌘D",
                    diff_selected,
                ))
                .child(action(
                    WorkspaceTab::Files,
                    &theme::ICON_FOLDER,
                    "Files",
                    "toolbar-files",
                    "⌘6",
                    files_selected,
                ))
                .children(script_button(s, width, k))
                .child(theme::v_hairline(k).key("toolbar-actions-div").h(16.0).mx(6.0))
        });
        let palette = icon_tooltip(
            palette_trigger,
            "palette-toggle",
            "Open command palette",
            Some("⌘K"),
            Placement::Bottom,
        );
        let trailing_group = row().shrink_by(0.0).gap(4.0).center_y();
        if on_threads_page {
            trailing_group
                .children(workspace_actions)
                .children(card_toggle)
                .child(toolbar_icon_btn(
                    "terminal-toggle",
                    &ICON_PANEL_BOTTOM,
                    "Toggle terminal drawer",
                    "⌘J",
                    terminal_active,
                    false,
                    |s: &mut AppState| s.toggle_terminal(),
                    k,
                ))
                .children(has_right_panel.then(|| {
                    toolbar_icon_btn(
                        "inspector-toggle",
                        &INSPECTOR,
                        "Toggle right panel",
                        "⌥⌘B",
                        right_panel_open,
                        false,
                        |s: &mut AppState, tx: &mut Tx| {
                            s.toggle_right_panel();
                            s.apply_pending_layout_effects(tx);
                        },
                        k,
                    )
                }))
                .child(palette)
        } else {
            trailing_group.child(palette)
        }
    });

    let bar = bar.leading(leading_group).trailing(trailing_group);
    let bar = match host_pressure::toolbar_warning_button(s, k) {
        Some(warning) => bar.trailing(warning),
        None => bar,
    };
    bar.trailing(server).build(k)
}

fn mount_icon_tooltip(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(tip) = s.active_tooltip.as_ref() else {
        return;
    };
    if let Some(tid) = tip
        .anchor_key
        .strip_prefix("side-chat-send/")
        .or_else(|| tip.anchor_key.strip_prefix("side-chat-model-trigger/"))
        .or_else(|| tip.anchor_key.strip_prefix("side-chat-add/"))
        .or_else(|| tip.anchor_key.strip_prefix("side-chat-delete/"))
        && s.active_right_panel_side_chat_id() != Some(tid)
        && !(tip.anchor_key.starts_with("side-chat-model-trigger/")
            && s.is_master_surface_visible()
            && s.is_master_thread(tid))
    {
        return;
    }
    if let Some(tid) = tip
        .anchor_key
        .strip_prefix("row-snooze/")
        .or_else(|| tip.anchor_key.strip_prefix("row-settle/"))
        .or_else(|| tip.anchor_key.strip_prefix("row-unsettle/"))
        .or_else(|| tip.anchor_key.strip_prefix("row-unsnooze/"))
    {
        if !s.is_thread_list_visible()
            || s.sidebar_hovered_thread.as_deref() != Some(tid)
            || !s.can("orchestration:operate")
        {
            return;
        }
        let Some(thr) = s.thread_by_id(tid) else {
            return;
        };
        let valid_state = if tip.anchor_key.starts_with("row-unsnooze/") {
            thr.is_snoozed()
        } else if tip.anchor_key.starts_with("row-unsettle/") {
            thr.is_settled()
        } else if tip.anchor_key.starts_with("row-snooze/") {
            !thr.is_snoozed() && s.can_snooze_thread(thr)
        } else {
            !thr.is_snoozed() && !thr.is_settled() && s.can_settle_thread(thr)
        };
        if !valid_state {
            return;
        }
    }
    if (tip.anchor_key.starts_with("master-chatbox-") || tip.anchor_key == "master-scroll-bottom")
        && !s.is_master_surface_visible()
    {
        return;
    }
    if tip.anchor_key.starts_with("master-sheet-")
        && (!s.is_master_page_active() || s.master_feed.sheet_stack.is_empty())
    {
        return;
    }
    if tip.anchor_key.starts_with("pr-page/") && s.active_tab != WorkspaceTab::PullRequests {
        return;
    }
    if let Some(id) = tip
        .anchor_key
        .strip_prefix("att-retry/")
        .or_else(|| tip.anchor_key.strip_prefix("att-failed/"))
        .or_else(|| tip.anchor_key.strip_prefix("att-thumb/"))
        && !s
            .draft_attachment(id)
            .is_some_and(|a| a.failed_error().is_some())
    {
        return;
    }
    let c = &k.c;
    let mut content = row().key("icon-tooltip-body").gap(6.0).center_y().child(
        text(tip.action.clone())
            .font(k.ty.small_medium)
            .color(c.text_base),
    );
    if let Some(sc) = tip.shortcut {
        content = content.child(theme::key_cap_mono(sc, k));
    }
    Tooltip::new("icon-tooltip")
        .anchor_key(tip.anchor_key.clone())
        .placement(tip.placement)
        .gutter(6.0)
        .open(true)
        .child(content)
        .build_overlay(k, layer);
}

const LIGHTBOX_BAR_H: f32 = 48.0;
const LIGHTBOX_PAD: [f32; 2] = [28.0, 24.0];

/// The size an image of `dims` pixels takes at `Fit` in a window: as large as fits under the bar,
/// never larger than itself. Before it has loaded, the whole room.
fn lightbox_fit(dims: Option<[u32; 2]>, window: (f32, f32)) -> (f32, f32) {
    let room_w = (window.0 - LIGHTBOX_PAD[0] * 2.0).max(1.0);
    let room_h = (window.1 - LIGHTBOX_BAR_H - LIGHTBOX_PAD[1] * 2.0).max(1.0);
    match dims {
        Some([w, h]) if w > 0 && h > 0 => {
            let (w, h) = (w as f32, h as f32);
            let scale = (room_w / w).min(room_h / h).min(1.0);
            ((w * scale).max(1.0), (h * scale).max(1.0))
        }
        _ => (room_w.min(920.0), room_h.min(620.0)),
    }
}

fn mount_image_lightbox(
    s: &AppState,
    window: (f32, f32),
    titlebar_inset: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let Some(lb) = s.image_lightbox.as_ref() else {
        return;
    };
    let c = &k.c;
    let dims = lb.image.size();
    let gallery = s.active_thread_lightbox_images();
    let gallery_pos = gallery.iter().position(|(key, _)| key == &lb.cache_key);
    let zoom_pct = (lb.zoom * 100.0).round() as u32;
    let zoomed = (lb.zoom - 1.0).abs() > 0.01;

    let mut top_bar = row()
        .key("image-lightbox-bar")
        .w_full()
        .h(LIGHTBOX_BAR_H)
        // Clear of the window's own buttons.
        .pl((titlebar_inset + 8.0).max(16.0))
        .pr(16.0)
        .gap(10.0)
        .center_y()
        .fill(Color::BLACK)
        .border(1.0, Color::WHITE.alpha(0.08))
        .on_press(|_: &mut AppState| {})
        .child(icon(&ICON_IMAGE, 15.0).color(Color::WHITE.alpha(0.85)))
        .child(
            text(lb.title.clone())
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.ui_medium)
                .color(Color::WHITE)
                .truncate(),
        );

    if let Some([w, h]) = dims
        && w > 0
        && h > 0
    {
        top_bar = top_bar.child(
            text(format!("{w} × {h}"))
                .font(k.ty.small.mono())
                .color(Color::WHITE.alpha(0.55)),
        );
    }

    let lightbox_btn = |key: &'static str, label: &'static str, square: bool, child: El| {
        let btn = row()
            .key(key)
            .role("button")
            .tab_stop(k)
            .label(label)
            .radius(6.0)
            .center()
            .cursor(Cursor::Pointer)
            .fill(Color::WHITE.alpha(0.08))
            .hover_fill(Color::WHITE.alpha(0.2))
            .child(child);
        if square {
            btn.size(28.0, 28.0)
        } else {
            btn.h(28.0).px(8.0)
        }
    };

    if let Some(pos) = gallery_pos
        && gallery.len() >= 2
    {
        top_bar = top_bar
            .child(
                lightbox_btn(
                    "image-lightbox-prev",
                    "Previous image (←)",
                    true,
                    icon(&ICON_ARROW_LEFT, 13.0).color(Color::WHITE),
                )
                .on_press(|s: &mut AppState| {
                    s.step_image_lightbox(-1);
                }),
            )
            .child(
                text(format!("{} / {}", pos + 1, gallery.len()))
                    .font(k.ty.small.mono())
                    .color(Color::WHITE.alpha(0.75)),
            )
            .child(
                lightbox_btn(
                    "image-lightbox-next",
                    "Next image (→)",
                    true,
                    icon(&ICON_ARROW_RIGHT, 13.0).color(Color::WHITE),
                )
                .on_press(|s: &mut AppState| {
                    s.step_image_lightbox(1);
                }),
            );
    }

    let copy_key = lb.cache_key.clone();
    top_bar = top_bar
        .child(
            lightbox_btn(
                "image-lightbox-zoom-out",
                "Zoom out (-)",
                true,
                text("−").font(k.ty.ui_medium).color(Color::WHITE),
            )
            .on_press(|s: &mut AppState| s.adjust_image_lightbox_zoom(-0.25)),
        )
        .child(
            lightbox_btn(
                "image-lightbox-zoom-reset",
                "Reset zoom (0)",
                false,
                text(if zoomed {
                    format!("{zoom_pct}%")
                } else {
                    "Fit".to_owned()
                })
                .font(k.ty.small.mono())
                .color(Color::WHITE.alpha(0.9)),
            )
            .on_press(|s: &mut AppState| s.reset_image_lightbox_zoom()),
        )
        .child(
            lightbox_btn(
                "image-lightbox-zoom-in",
                "Zoom in (+)",
                true,
                icon(&ICON_PLUS, 13.0).color(Color::WHITE),
            )
            .on_press(|s: &mut AppState| s.adjust_image_lightbox_zoom(0.25)),
        )
        .child(
            lightbox_btn(
                "image-lightbox-copy",
                "Copy image (⌘C)",
                true,
                icon(&ICON_COPY, 13.0).color(Color::WHITE),
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.copy_image_to_clipboard(&copy_key, tx);
            }),
        )
        .child(
            lightbox_btn(
                "image-lightbox-close",
                "Close image viewer (Esc)",
                true,
                icon(&ICON_CLOSE, 14.0).color(Color::WHITE),
            )
            .fill(Color::WHITE.alpha(0.12))
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_image_lightbox();
                s.apply_pending_layout_effects(tx);
            }),
        );

    let (base_w, base_h) = lightbox_fit(dims, window);
    let disp_w = base_w * lb.zoom;
    let disp_h = base_h * lb.zoom;

    // Offset from the centered position, bounded independently on each axis.
    let center = [(window.0 - disp_w) / 2.0, (window.1 - LIGHTBOX_BAR_H - disp_h) / 2.0];
    let bounds = center.map(f32::abs);
    let clamp = move |[x, y]: [f32; 2]| {
        [x.clamp(-bounds[0], bounds[0]), y.clamp(-bounds[1], bounds[1])]
    };
    let pan = clamp(lb.pan);
    let ctx_key = lb.cache_key.clone();
    let ctx_title = lb.title.clone();
    let frame = col()
        .key("image-lightbox-frame")
        .absolute(center[0] + pan[0], center[1] + pan[1])
        .size(disp_w, disp_h)
        .radius(10.0)
        .fill(c.bg_deep)
        .border(1.0, Color::WHITE.alpha(0.14))
        .clip_rounded(10.0)
        .on_press(|_: &mut AppState| {})
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            native_menus::open_image_context_menu(s, ctx_key.clone(), ctx_title.clone(), true, at, tx);
        })
        .child(
            el().key("image-lightbox-pixels")
                .size(disp_w, disp_h)
                .pixels_fit(lb.image.pixels(), SurfaceFit::Fit),
        );

    let mut img_frame = theme::elevate_overlay(frame, k);
    if lb.zoom > 1.0 {
        img_frame = img_frame
            .cursor(Cursor::Grab)
            .on_drag(move |s: &mut AppState, drag, _| {
                if let Some(lb) = &mut s.image_lightbox {
                    if drag.phase == rune::Phase::Down {
                        drag.data_xy = clamp(lb.pan);
                    }
                    lb.pan = clamp([drag.data_xy[0] + drag.dx, drag.data_xy[1] + drag.dy]);
                }
            })
            .on_wheel(move |s: &mut AppState, ev, _| {
                if let Some(lb) = &mut s.image_lightbox {
                    let [x, y] = clamp(lb.pan);
                    lb.pan = clamp([x + ev.dx, y + ev.dy]);
                }
                true
            });
    }
    let stage = col()
        .key("image-lightbox-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .child(img_frame);

    layer.push(
        col()
            .key("image-lightbox-scrim")
            .role("dialog")
            .label("Image viewer")
            .modal(false, AppState::close_image_lightbox)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            // Solid: at any opacity under that, the words behind it can be read.
            .fill(Color::srgb(0x0a0a0c))
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_image_lightbox();
                s.apply_pending_layout_effects(tx);
            })
            .child(top_bar)
            .child(stage),
    );
}

/// The ⌘Q hint shown while confirming quit.
pub(super) fn quit_hint(s: &AppState, k: &Kit) -> El {
    let double_click_only =
        s.quit_mode() == crate::storage::QuitConfirmationMode::DoubleClick;
    let label = if double_click_only {
        "Press ⌘Q again to quit"
    } else {
        "Hold ⌘Q or press again to quit"
    };
    let mut pill = col()
        .px(18.0)
        .py(12.0)
        .gap(6.0)
        .radius(12.0)
        .fill(Color::BLACK)
        .border(1.0, k.c.border_strong.alpha(0.6))
        .child(
            text(label)
                .font(k.ty.body_medium)
                .color(Color::WHITE),
        );
    let losses = s.unsaved_work_items(false);
    let lost = if losses.is_empty() {
        None
    } else if losses.len() == 1 && s.unsaved_file_count() > 0 {
        match s.unsaved_file_count() {
            1 => Some("Unsaved edits to a file will be lost".to_owned()),
            n => Some(format!("Unsaved edits to {n} files will be lost")),
        }
    } else {
        Some(AppState::format_unsaved_work_summary(&losses))
    };
    pill = pill.children(
        lost.map(|line| text(line).font(k.ty.ui).color(Color::WHITE.alpha(0.72))),
    );
    row()
        .key("quit-hold-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .inert()
        .child(theme::elevate_floating(pill, k))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastHost {
    Main,
    ThreadPopout,
}

pub(crate) fn mount_floating_toasts(
    s: &AppState,
    win_w: f32,
    host: ToastHost,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = &k.c;
    let max_toast_w = (win_w - 32.0).clamp(0.0, 420.0);
    let floating_toast = |key: &'static str, border: Color| {
        let toast = row()
            .key(key)
            .on_press(|_: &mut AppState| {})
            .px(12.0)
            .py(9.0)
            .gap(9.0)
            .radius(k.radius.md)
            .center_y()
            .fill(c.layer_01)
            .border(1.0, border);
        theme::elevate_floating(toast, k)
    };
    let message = |message: String| {
        text(message)
            .shrink()
            .min_w(0.0)
            .font(theme::meta_medium_font(k))
            .color(c.text_base)
    };
    let mut toasts: Vec<El> = Vec::new();

    if !s.shows_composer_offline_banner()
        && let Some(copy) = s.offline_banner_copy()
    {
        let retry_label = if copy.reconnecting {
            "Retry now"
        } else {
            "Reconnect"
        };
        let mut copy_col = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(1.0)
            .child(message(copy.title).truncate());
        if let Some(desc) = copy.description {
            copy_col = copy_col.child(
                text(desc)
                    .shrink()
                    .min_w(0.0)
                    .font(theme::meta_font(k))
                    .color(c.text_muted)
                    .truncate(),
            );
        }
        toasts.push(
            floating_toast("banner-offline", c.warning.border.alpha(0.75))
                .w_full()
                .gap(8.0)
                .child(icon(&theme::ICON_WIFI_OFF, 14.0).color(c.icon_muted).shrink_by(0.0))
                .child(copy_col)
                .child(
                    Button::new(retry_label)
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.reconnect_now())
                        .build(k)
                        .key("banner-offline-retry"),
                )
                .child(
                    Button::new("Switch")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState| s.open_modal(ActiveModal::Connect))
                        .build(k)
                        .key("banner-offline-connect"),
                ),
        );
    }

    if let Some(freeze) = s.host_freeze_toast.as_ref() {
        toasts.push(
            floating_toast("banner-host-freeze", c.warning.border.alpha(0.75))
                .w_full()
                .gap(8.0)
                .child(
                    icon(&theme::ICON_ALERT_TRIANGLE, 14.0)
                        .color(c.warning.fg)
                        .shrink_by(0.0),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(message(freeze.title.clone()).wrap())
                        .child(
                            text(freeze.description.clone())
                                .shrink()
                                .min_w(0.0)
                                .font(theme::meta_font(k))
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(
                    theme::close_icon_btn(22.0, "Dismiss host freeze notice", k)
                        .key("banner-host-freeze-dismiss")
                        .tab_stop(k)
                        .on_press(|s: &mut AppState| s.clear_host_freeze_toast()),
                ),
        );
    }

    if let Some(err) = s.error_banner.as_ref() {
        let stop_tid = s
            .error_banner_stop_thread
            .as_ref()
            .filter(|_| s.can("orchestration:operate"))
            .cloned();
        toasts.push(
            floating_toast("banner-error", c.danger.border.alpha(0.8))
                .w_full()
                .child(status_dot(c.danger.fg).shrink_by(0.0))
                .child(
                    col()
                        .key("banner-error-message")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .max_h(120.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(
                            text(err.clone())
                                .w_full()
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .wrap(),
                        ),
                )
                .children(stop_tid.map(|tid| {
                    theme::small_button("banner-error-stop", "Stop", ButtonVariant::Danger)
                        .on_press(move |s: &mut AppState| s.stop_thread_by_id(&tid))
                        .build(k)
                }))
                .child(
                    theme::small_button("banner-error-copy", "Copy", ButtonVariant::Outline)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(error) = &s.error_banner {
                                tx.copy(error.clone());
                            }
                        })
                        .build(k),
                )
                .child(
                    theme::close_icon_btn(22.0, "Dismiss error", k)
                        .key("banner-error-dismiss")
                        .tab_stop(k)
                        .on_press(|s: &mut AppState| s.clear_error_banner()),
                ),
        );
    }
    if let Some(notice) = s.notice_banner.as_ref() {
        let mut toast = floating_toast("banner-notice", c.border_weak)
            .max_w(max_toast_w.min(360.0))
            .child(status_dot(c.info.fg).shrink_by(0.0))
            .child(message(notice.clone()).wrap());
        if let Some(undo_id) = s.notice_banner_undo_id
            && s.notice_banner_undo_for.as_deref() == Some(notice.as_str())
            && s.can_undo_sidebar_entry(undo_id)
        {
            toast = toast.child(
                row()
                    .key("banner-notice-undo")
                    .role("button")
                    .tab_stop(k)
                    .label("Undo sidebar change (⌘Z)")
                    .h(22.0)
                    .px(8.0)
                    .radius(5.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(c.layer_02)
                    .hover_fill(c.layer_03)
                    .border(1.0, c.border_base)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        s.undo_sidebar_entry_by_id(undo_id);
                    })
                    .child(
                        text("Undo")
                            .font(k.ty.small_medium)
                            .color(c.text_strong),
                    ),
            );
        }
        if s.announces_page() {
            toast = toast.child(
                theme::small_button("banner-notice-show-page", "Show", ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| s.open_right_panel_browser())
                    .build(k),
            );
        }
        toast = toast.child(
            theme::close_icon_btn(22.0, "Dismiss notice", k)
                .key("banner-notice-dismiss")
                .tab_stop(k)
                .on_press(|s: &mut AppState| s.clear_notice_banner()),
        );
        toasts.push(toast);
    }

    if toasts.is_empty() {
        return;
    }

    // Keep toasts clear of modal close buttons, PR/panel top-right actions, Thread Find, and
    // bottom-right chat/side-chat composers.
    let toolbar = rune_kit::shell::toolbar_height(k)
        + if host == ToastHost::Main && s.shows_hub_status_ribbon() {
            master_home::MASTER_RIBBON_TOTAL_H
        } else {
            0.0
        };
    let mut stack = col()
        .key("floating-toast-stack")
        .motion(rune::Spring::NONE)
        .w(max_toast_w)
        .gap(8.0)
        .items_end();
    // How much of the right panel's top to leave free, where its bottom has a use of its own.
    let below_panel_top = s
        .is_right_panel_open()
        .then(|| s.active_right_panel_surface())
        .flatten()
        .and_then(|surf| match surf.kind {
            crate::app::RightPanelSurfaceKind::SideChat { .. } => Some(0.0),
            crate::app::RightPanelSurfaceKind::Browser => Some(browser::ABOVE_PAGE),
            _ => None,
        });
    let use_bottom_right = s.has_blocking_modal()
        || s.is_master_new_work_popup_visible()
        || s.active_tab != WorkspaceTab::Chat
        || (s.is_right_panel_open() && below_panel_top.is_none());
    let pr_bar = s.active_pr_view.is_some()
        && match host {
            ToastHost::ThreadPopout => false,
            ToastHost::Main => match s.active_tab {
                WorkspaceTab::PullRequests => {
                    s.pr_issues_subtab == 0
                        && pr_page::has_page_pr(s)
                        && !s.pr_page_shows_only_list()
                }
                WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                    s.is_right_panel_open()
                        && s.active_right_panel_surface().is_some_and(|surf| {
                            matches!(surf.kind, crate::app::RightPanelSurfaceKind::PullRequest(_))
                        })
                }
                WorkspaceTab::Master => s.master_top_sheet_pr().is_some(),
                _ => false,
            },
        };
    if pr_bar && !s.has_blocking_modal() {
        // Follow the editor as it grows, leaving Send and Open thread reachable.
        stack = stack
            .anchored("pr-thread-bar", rune::Side::Top, rune::Align::End, 8.0)
            .anchored_margin(16.0);
    } else if use_bottom_right {
        stack = stack.pin(None, None, Some(16.0), Some(16.0));
    } else {
        let find_offset = if s.on_threads_page() && s.thread_find_open {
            58.0
        } else {
            0.0
        };
        // Leave the sticky prompt and its fade clear when a sticky prompt is visible.
        let has_sticky = s.selected_thread.is_some()
            && s.visible_user_prompts.iter().any(|k| k.starts_with("passed/"));
        let prompt = if has_sticky {
            if s.sticky_prompt_expanded_turn.is_some() {
                160.0
            } else {
                82.0
            }
        } else {
            0.0
        };
        let top = below_panel_top.map_or(toolbar + prompt, |more| toolbar * 2.0 + more)
            + 10.0
            + find_offset;
        stack = stack.pin(None, Some(top), Some(16.0), None);
    }
    for toast in toasts {
        stack = stack.child(toast);
    }
    // A sibling painted on top of a Rune modal is still inert. Give the stack
    // to the innermost modal and paint it in a window-sized portal above it.
    fn top_modal(node: &mut El) -> Option<&mut El> {
        if node.handlers.modal.is_some() {
            return Some(node);
        }
        node.children.iter_mut().rev().find_map(top_modal)
    }
    if let Some(dialog) = layer.iter_mut().rev().find_map(top_modal) {
        const TARGET: &str = "floating-toast-overlay";
        *dialog = std::mem::replace(dialog, el()).portal(TARGET, stack);
        layer.push(el().key("banner-overlay").overlay_target(TARGET)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)));
    } else {
        layer.push(stack);
    }
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    s.observe_system_dark(cx.env().system_dark);
    let dark = s.is_dark_theme();
    let k = custom::begin(s, dark);
    let c = &k.c;
    cx.zoom(s.custom.look.spec.layout.zoom.unwrap_or(1.0));

    let mut main_body = col()
        .key("workspace-main")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(c.bg_deep);


    if s.recaps.notice.is_some()
        && s.connection.is_live()
        && s.active_tab != WorkspaceTab::Master
    {
        main_body = main_body.child(usage_view::recaps::wake_banner(s, &k));
    }

    // The right panel and terminal drawer are thread-scoped (matching Electron's `ChatView`) and
    // must never remain open beside full-page views like Usage, Pull Requests, or Automations.
    let on_threads = s.on_threads_page();
    let right_panel_visible = on_threads && s.is_right_panel_open();
    let maximized_right = on_threads && s.is_right_panel_maximized();
    let (win_w, win_h) = cx.window_size();
    // Match Electron's right-panel sheet overlay (`<= 980px`) AND prevent docking from ever
    // squeezing the main chat thread column below 460px.
    const MIN_STAGE_W: f32 = 460.0;
    let [rail_left, rail_right] = rail::sides(s);
    let show_sidebar = s.shows_sidebar();
    let show_ribbon = s.shows_hub_status_ribbon();
    let ribbon_h = if show_ribbon {
        master_home::MASTER_RIBBON_TOTAL_H
    } else {
        0.0
    };
    let show_rail_div = rail_left > 0.0 && show_sidebar && s.is_thread_list_visible();
    let rail_div_w = if show_rail_div { 1.0 } else { 0.0 };
    // Fit a copy so the saved width returns when the window grows. Above 1000pt,
    // give the list the extra room while keeping 700pt for the rail and workspace.
    let mut sidebar = s.sidebar;
    let limit = (win_w * 0.30).max(220.0).max(win_w - 700.0);
    sidebar.set_width(sidebar.width().min(limit));
    let list_w = if show_sidebar && s.is_thread_list_visible() {
        sidebar.width()
    } else {
        0.0
    };
    // What the user's own layout puts around the page, which has a margin of its own.
    let left_frame = if list_w > 0.0 { 0.0 } else { 8.0 };
    let margin = left_frame + 8.0;
    let taken = custom::place::taken(
        s,
        win_w - rail_left - rail_div_w - rail_right - list_w - margin - MIN_STAGE_W,
    );
    let shell_left = rail_left + rail_div_w + taken.left;
    let right_w = rail_right + taken.right;
    let page_h = (win_h - taken.bottom - ribbon_h).max(0.0);
    let left_w = shell_left + list_w;
    // Where the chosen width leaves too little page, the docked panel narrows (down to its
    // minimum) before it gives up and floats over the page. Record the room available on screen
    // (not the current inspector width) so dragging wider never snaps back to last frame's width.
    let max_inspector_w = (win_w - left_w - right_w - MIN_STAGE_W).round();
    let inspector_w = s.inspector.width().min(max_inspector_w).round();
    s.inspector_fit_w.set(max_inspector_w.max(s.inspector.min_width()));
    let right_panel_overlay = !maximized_right
        && right_panel_visible
        && (win_w - right_w - taken.left <= 980.0 || inspector_w < s.inspector.min_width());

    s.right_panel_floats.set(right_panel_overlay);

    let docked_right = !maximized_right && right_panel_visible && !right_panel_overlay;
    let stage_w = win_w - left_w - right_w - margin - if docked_right { inspector_w } else { 0.0 };
    // A strip of page too narrow to read is worse than none: a floating panel covers it instead.
    let sheet_w = s.inspector.width().clamp(420.0, 720.0);
    let covers_stage = stage_w - sheet_w < MIN_STAGE_W;
    s.right_panel_w.set(if maximized_right || (right_panel_overlay && covers_stage) {
        stage_w
    } else if right_panel_overlay {
        sheet_w
    } else {
        (inspector_w - 16.0).max(0.0)
    });
    s.thread_card_fits.set(if s.is_master_focused_thread_chat_sheet_open() {
        let sheet_w = master_home::master_sheet_width(s, stage_w, list_w > 0.0);
        timeline::sheet_thread_card_lane(sheet_w).is_some()
    } else {
        !right_panel_visible && timeline::thread_card_lane(stage_w).is_some()
    });

    let selection_anchor = if s.selected_assistant_quote.is_some()
        && s.citation_editor.is_none()
        && s.on_threads_page()
    {
        let rects = cx.selection_rects();
        if rects.is_empty() {
            None
        } else {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for [x, y, w, h] in rects {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x + w);
                max_y = max_y.max(y + h);
            }
            Some([
                min_x,
                min_y,
                (max_x - min_x).max(0.0),
                (max_y - min_y).max(0.0),
            ])
        }
    } else {
        None
    };

    if maximized_right {
        main_body =
            main_body.child(right_panel::right_panel_pane(s, selection_anchor.is_some(), &k));
    } else {
        let tab_view = match s.active_tab {
            WorkspaceTab::Master => master_home::master_home_workspace(s, stage_w, &k),
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                timeline::chat_workspace(s, stage_w, selection_anchor.is_some(), &k)
            }
            WorkspaceTab::PullRequests => {
                prs_issues_view::prs_issues_workspace(s, stage_w, page_h, &k)
            }
            WorkspaceTab::Automations => automations_view::automations_workspace(s, &k),
            WorkspaceTab::Usage => usage_view::usage_workspace(s, stage_w, &k),
            WorkspaceTab::Panel => custom::place::page(s, &k),
        };
        main_body = main_body.child(tab_view);
    }

    if on_threads && s.terminal_host() == Some(crate::app::TerminalHost::Drawer) {
        main_body = main_body.child(terminal::terminal_drawer(s, &k));
    }

    let mut split = SplitView::new(main_body)
        .background(Some(c.bg_base))
        // The bar goes over all of it, so that its buttons stay where they are when the list
        // opens and closes.
        .titlebar(false)
        .hide_sidebar_toggle();
    if show_sidebar {
        split = split
            .sidebar(
                &sidebar,
                move |s: &mut AppState| {
                    // Start the resize gesture at the visible edge.
                    if s.sidebar.width() > limit {
                        s.sidebar.set_width(limit);
                    }
                    &mut s.sidebar
                },
                sidebar::sidebar(s, sidebar.width(), page_h, &k),
            );
    } else {
        s.rename_field_shown.set(false);
    }

    if !maximized_right && right_panel_visible && !right_panel_overlay {
        let mut shown = s.inspector;
        shown.set_width(inspector_w);
        split = split.inspector(
            &shown,
            |s: &mut AppState| {
                // Dragging starts from the width on screen, not a wider one that didn't fit.
                let fit = s.inspector_fit_w.get();
                if s.inspector.width() > fit {
                    s.inspector.set_width(fit);
                }
                &mut s.inspector
            },
            el().key("right-panel-frame")
                .w_full()
                .h_full()
                .pl(8.0)
                .pr(8.0)
                .pb(8.0)
                .child(
                    col()
                        .key("right-panel-card")
                        .w_full()
                        .h_full()
                        .min_h(0.0)
                        .radius(k.radius.lg)
                        .border(1.0, c.border_muted)
                        .clip_rounded(k.radius.lg)
                        .child(right_panel::right_panel_pane(s, selection_anchor.is_some(), &k)),
                ),
        );
    }

    let shell = split.build(&k);
    let toolbar_h = rune_kit::shell::toolbar_height(&k);
    let top_chrome_h = toolbar_h + ribbon_h;
    let app_rail = || rail::rail(s, toolbar_h, &k);
    // Subtle 1px hairline between the left icon rail and the thread list, below the top bar.
    let rail_div = || {
        el().key("rail-div")
            .w(1.0)
            .shrink_by(0.0)
            .fill(c.border_muted)
            .a11y_hidden()
    };
    let inset = (cx.titlebar_inset() - rail_left).max(0.0);
    let page_row = row()
        .key("page-row")
        .motion(rune::Spring::NONE)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children(show_rail_div.then(rail_div))
        .children(custom::place::dock(s, custom::place::DOCK_LEFT, &taken, 0.0, &k))
        .child(
            el().key("rail-content")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(shell),
        )
        .children(custom::place::dock(s, custom::place::DOCK_RIGHT, &taken, 0.0, &k));
    let bar_w = win_w - rail_left - rail_right;
    let shell_row = row()
        .key("rail-row")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .children((rail_left > 0.0).then(app_rail))
        .child(
            col()
                .key("rail-page")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(build_toolbar(s, bar_w, inset, &k))
                .children(show_ribbon.then(|| master_home::workspace_status_ribbon(s, bar_w, &k)))
                .child(page_row),
        )
        .children((rail_right > 0.0).then(app_rail));
    let shell_view = col()
        .key("rail-shell")
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(shell_row)
        .children(custom::place::status_bar(s, &k));

    let mut layer = Vec::new();
    let kit_dark = theme::is_dark(&k);
    if right_panel_overlay {
        layer.push(
            row()
                .key("right-panel-overlay-scrim")
                .pin(Some(left_w + left_frame), Some(top_chrome_h), Some(8.0 + right_w), Some(8.0 + taken.bottom))
                .radius(k.radius.lg)
                .clip_rounded(k.radius.lg)
                .children((!covers_stage).then(|| {
                    el()
                        .key("right-panel-overlay-backdrop")
                        .role("button")
                        .label("Close right panel")
                        .grow(1.0)
                        .h_full()
                        .fill(rune::Color::BLACK.alpha(if kit_dark { 0.34 } else { 0.16 }))
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.close_right_panel();
                            s.apply_pending_layout_effects(tx);
                        })
                }))
                .child(theme::elevate_overlay(
                    col()
                        .key("right-panel-overlay-sheet")
                        .w(if covers_stage { stage_w } else { sheet_w })
                        .h_full()
                        .shrink_by(0.0)
                        .radius(k.radius.lg)
                        .clip_rounded(k.radius.lg)
                        .fill(c.bg_deep)
                        .border(1.0, c.border_muted)
                        .child(right_panel::right_panel_pane(s, selection_anchor.is_some(), &k)),
                    &k,
                )),
        );
    }
    if let Some(ed) = s.citation_editor.as_ref()
        && !ed.marks.is_empty()
    {
        cx.mark_texts(ed.marks.iter().cloned());
    }

    custom::place::floating(s, &taken, &k, &mut layer);
    let master_bottom = if !s.is_master_chatbox_visible()
        && on_threads
        && s.terminal_host() == Some(crate::app::TerminalHost::Drawer)
    {
        taken.bottom + AppState::terminal_drawer_fit(s.terminal_drawer_h, win_h)
    } else {
        taken.bottom
    };
    master_thread::mount_master_chatbox(
        s,
        (win_w, win_h),
        rail_left,
        rail_right,
        top_chrome_h,
        master_bottom,
        list_w > 0.0,
        &k,
        &mut layer,
    );
    sidebar::mount_pr_hover_card(s, &k, &mut layer);
    timeline::mount_pr_link_hover_card(s, &k, &mut layer);
    timeline::mount_selection_quote_toolbar(s, selection_anchor, win_w, win_h, &k, &mut layer);
    timeline::mount_citation_comment_popover(s, win_w, win_h, &k, &mut layer);
    timeline::mount_minimap_hover_card(s, &k, &mut layer);
    timeline::mount_draft_hero_base_popover(s, &k, &mut layer);
    timeline::mount_draft_hero_env_popover(s, &k, &mut layer);
    master_home::mount_master_pr_picker_popover(s, &k, &mut layer);
    rail::mount_server_menu(s, &k, &mut layer);
    let solid = custom::kit::solid(&k);
    let now_secs = crate::protocol::epoch_secs_now().div_euclid(60) * 60;
    let nav_labels = bar_w >= if on_threads { NAV_LABELS_THREAD_W } else { NAV_LABELS_W };
    let show_usage_pill = !rail::is_shown(s)
        && nav_labels
        && usage_bar::usage_pill_data(s, now_secs).is_some();
    host_pressure::mount_host_pressure_popover(s, &solid, &mut layer);
    usage_bar::mount_usage_bar_popover(s, show_usage_pill, &solid, &mut layer);
    master_home::mount_working_popover(s, &solid, &mut layer);
    master_new_work::mount_master_new_work_popup(s, (win_w, win_h), top_chrome_h, &solid, &mut layer);
    master_new_work::mount_master_new_work_command_popover(s, (win_w, win_h), &solid, &mut layer);
    master_new_work::mount_master_new_work_model_popover(s, (win_w, win_h), &solid, &mut layer);
    master_new_work::mount_master_new_work_base_popover(s, &solid, &mut layer);
    master_new_work::mount_master_new_work_env_popover(s, &solid, &mut layer);
    mount_icon_tooltip(s, &k, &mut layer);
    if let Some(req) = &s.fallback_popup_menu {
        let _ = rune_kit::Menu::from_popup_menu(
            "native-popup-fallback",
            req,
            |s: &mut AppState, picked, tx: &mut Tx| {
                s.fallback_popup_menu = None;
                tx.resolve_popup_menu(picked);
            },
        )
        .build(&k, &mut layer);
    }
    pr_detail_view::mount_merge_menu(s, &solid, &mut layer);
    dialogs::mount_dialogs(s, &solid, (win_w, win_h), &mut layer);
    usage_view::recaps::mount(s, &k, &mut layer);
    annotate::mount_annotate_modal(s, (win_w, win_h), &k, &mut layer);
    mount_image_lightbox(s, (win_w, win_h), cx.titlebar_inset(), &k, &mut layer);
    dialogs::mount_confirm_commit(s, &solid, &mut layer);
    pr_review::mount_pr_review(s, &solid, &mut layer);
    pr_review::mount_confirm_close_pr(s, &solid, &mut layer);
    dialogs::mount_confirm_delete(s, &solid, &mut layer);
    dialogs::mount_confirm_rollback(s, None, &solid, &mut layer);
    custom::access::mount(s, &solid, &mut layer);
    mount_floating_toasts(s, win_w, ToastHost::Main, &solid, &mut layer);
    if s.quit_hold.hint_visible() {
        layer.push(quit_hint(s, &solid));
    }
    let shell_view = custom::finish(s, shell_view, &mut layer, &k);
    // Keep one lifecycle listener across picker → dialog transitions. Rune
    // restores the original focus before delivering the final unmount.
    if s.active_modal != ActiveModal::None || s.image_lightbox.is_some() || s.annotating_image.is_some() {
        layer.push(el().key("modal-focus-return").absolute(0.0, 0.0)
            .on_unmount(AppState::after_modal_closed));
    }
    // Over everything, and not itself part of what can be changed.
    custom::pick::mount(s, &k, &mut layer);

    rune_kit::root(shell_view, layer).on_paste_content(|s: &mut AppState, content, tx| {
        if s.has_blocking_modal() {
            return;
        }
        // In Rune, clipboard paste dispatches to the root handler when focus is not in an
        // editable TextInput/TextArea. Route it to the focused Ghostty terminal first (works in
        // both the bottom drawer and a normal/maximized right panel).
        if s.is_terminal_focused() {
            if !content.text().is_empty() {
                s.terminal_handle_paste(content.text());
            } else if !content.files().is_empty() {
                let paths = content
                    .files()
                    .iter()
                    .map(|p| shell_escape_path(p))
                    .collect::<Vec<_>>()
                    .join(" ");
                s.terminal_handle_paste(&paths);
            }
            return;
        }
        if s.is_page_focused() {
            s.paste_into_page(content.text());
            return;
        }
        if s.is_master_new_work_popup_visible() {
            let env = s.master_new_work_env_id();
            if !s.can_operate_in_env(&env) {
                return;
            }
            if let Some(img) = content.image() {
                s.attach_pasted_png_to_master_new_work(img.png());
                s.master_feed.new_work.input.focused = true;
                s.master_feed.bump();
                tx.focus(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
            } else if !content.files().is_empty() {
                let paths: Vec<std::path::PathBuf> = content.files().to_vec();
                s.attach_files_to_master_new_work(&paths);
                s.master_feed.new_work.input.focused = true;
                s.master_feed.bump();
                tx.focus(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
            } else if !s.is_any_text_input_focused()
                && (!content.text().is_empty()
                    || content.html().is_some_and(|h| !h.is_empty()))
            {
                if !crate::composer_md::try_paste_html_fallback(
                    &mut s.master_feed.new_work.input,
                    content.text(),
                    content.html(),
                ) {
                    s.master_feed.new_work.input.paste(content.text());
                }
                s.master_feed.new_work.input.focused = true;
                tx.focus(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
            }
            return;
        }
        // Pasting lands in the main chat only while its composer is there to show it.
        if !s.is_chat_composer_on_screen() {
            return;
        }
        if let Some(img) = content.image() {
            s.attach_pasted_png(img.png());
            s.composer.focused = true;
            tx.focus("composer-input", false);
        } else if !content.files().is_empty() {
            let paths: Vec<std::path::PathBuf> = content.files().to_vec();
            s.attach_files_from_paths(&paths);
            s.composer.focused = true;
            tx.focus("composer-input", false);
        } else if !s.is_any_text_input_focused()
            && (!content.text().is_empty()
                || content.html().is_some_and(|h| !h.is_empty()))
        {
            if !content.text().is_empty() && s.fill_pending_secret_paste(content.text(), tx) {
                return;
            }
            if !crate::composer_md::try_paste_html_fallback(
                &mut s.composer,
                content.text(),
                content.html(),
            ) {
                s.composer.paste(content.text());
            }
            s.after_composer_text_edit(tx);
            s.composer.focused = true;
            tx.focus("composer-input", false);
        }
    })
}

fn shell_escape_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if raw.is_empty() {
        return "''".to_owned();
    }
    let safe = raw.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@' | b'+')
    });
    if safe {
        raw.into_owned()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn scene_at_minimum_size(name: &str) -> Runtime<AppState> {
        let mut state = AppState::new(false);
        let (_, setup) = crate::SCENES.iter().find(|(scene, _)| *scene == name).unwrap();
        setup(&mut state);
        let mut rt = Runtime::new(state, view, (940.0, 620.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn rect(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} is visible"))
            .rect
    }

    #[test]
    fn sidebar_fits_the_window_without_changing_the_saved_width() {
        let mut rt = scene_at_minimum_size("draft-narrow");
        assert_eq!(rect(&rt, "sidebar-pane")[2], 282.0);
        assert_eq!(rt.state.sidebar.width(), 420.0);
        rt.set_viewport((1360.0, 860.0), 1.0);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert_eq!(rect(&rt, "sidebar-pane")[2], 420.0);
    }

    #[test]
    fn a_narrow_sidebar_keeps_its_width_until_dragged_from_the_visible_edge() {
        let mut rt = scene_at_minimum_size("draft-narrow");
        for open in [false, true] {
            let [x, y, w, h] = rect(&rt, "sidebar-toggle");
            rt.pointer_down(x + w * 0.5, y + h * 0.5);
            rt.pointer_up(x + w * 0.5, y + h * 0.5);
            rt.frame(1.0 / 60.0);
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.sidebar.is_open(), open);
            assert_eq!(rt.state.sidebar.width(), 420.0);
        }
        let [x, y, w, h] = rect(&rt, "sidebar-grip");
        let (x, y) = (x + w * 0.5, y + h * 0.5);
        rt.pointer_down(x, y);
        for dx in [10.0, 20.0, 40.0] {
            rt.pointer_move(x - dx, y);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(x - 40.0, y);
        assert_eq!(rt.state.sidebar.width(), 242.0);
    }

    #[test]
    fn a_short_notice_fits_its_message_below_the_sticky_prompt() {
        let mut rt = scene_at_minimum_size("composer-dense");
        // Advance frames so intersection observers report the offscreen prompt.
        for i in 1..=4 {
            rt.frame(i as f64 / 60.0);
        }
        rt.settle_all();
        rt.frame(5.0 / 60.0);
        let [_, prompt_y, _, prompt_h] = rect(&rt, "timeline-sticky-prompt");
        let [x, y, w, _] = rect(&rt, "banner-notice");
        assert!(y >= prompt_y + prompt_h);
        assert!(w < 220.0 && (x + w - 924.0).abs() <= 1.0);
    }

    #[test]
    fn an_opened_image_fits_the_window_whole() {
        for window in [(940.0, 620.0), (1360.0, 860.0), (2560.0, 1440.0)] {
            for dims in [[4000, 3000], [3000, 4000], [6000, 400], [120, 80]] {
                let (w, h) = lightbox_fit(Some(dims), window);
                assert!(w <= window.0 - 2.0 * LIGHTBOX_PAD[0] + 0.01);
                assert!(h <= window.1 - LIGHTBOX_BAR_H - 2.0 * LIGHTBOX_PAD[1] + 0.01);
                let aspect = dims[0] as f32 / dims[1] as f32;
                assert!((w / h - aspect).abs() < 0.01 * aspect, "{dims:?} keeps its shape");
            }
        }
        assert_eq!(lightbox_fit(Some([120, 80]), (940.0, 620.0)), (120.0, 80.0), "never enlarged");
        let (w, _) = lightbox_fit(Some([4000, 2000]), (2560.0, 1440.0));
        assert!(w > 1180.0, "a large window shows a large image");
    }

    #[test]
    fn the_breadcrumb_shows_a_whole_short_name_or_none() {
        let mut shown = false;
        for room in (0..1500).step_by(10) {
            for has_parent in [false, true] {
                if let Some(w) = breadcrumb_project_w(room as f32, has_parent) {
                    assert!(w >= 77.0, "room for a name like \"t3code\" at {room}");
                    shown = true;
                }
            }
        }
        assert!(shown);
        assert_eq!(breadcrumb_project_w(100.0, false), None, "the title needs a narrow toolbar");
    }

    #[test]
    fn back_and_forward_stay_visible_left_of_hub_without_shifting_actions() {
        let has_key = |rt: &Runtime<AppState>, key: &str| {
            rt.elements()
                .into_iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key))
        };

        // 1. Hub page: [sidebar] [← → |] [Hub PRs Automations Usage] ... [Commands ⌘K] [server ▾].
        let mut state = AppState::new_with_fixtures();
        state.nav_history.clear();
        state.nav_index = 0;
        state.active_tab = WorkspaceTab::Master;
        let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
        rt.frame(0.0);
        // Sidebar toggle and history arrows stay always visible to the left of Hub.
        assert!(has_key(&rt, "sidebar-toggle"));
        assert!(has_key(&rt, "nav-back"));
        assert!(has_key(&rt, "nav-forward"));
        assert!(!rt.state.can_navigate_back());
        assert!(!rt.state.can_navigate_forward());
        let sb_hub = rect(&rt, "sidebar-toggle");
        let back_empty = rect(&rt, "nav-back");
        let fwd_empty = rect(&rt, "nav-forward");
        let div_empty = rect(&rt, "toolbar-history-div");
        let hub_empty = rect(&rt, "nav-hub");
        let hub_palette_x = rect(&rt, "palette-toggle")[0];
        let hub_server_x = rect(&rt, "nav-server")[0];
        assert!(
            sb_hub[0] + sb_hub[2] <= back_empty[0] + 0.5,
            "sidebar toggle sits left of back arrow: sb={sb_hub:?} back={back_empty:?}"
        );
        assert!(back_empty[0] + back_empty[2] <= fwd_empty[0] + 0.5);
        assert!(fwd_empty[0] + fwd_empty[2] <= div_empty[0] + 0.5);
        assert!(div_empty[0] + div_empty[2] <= hub_empty[0] + 0.5);

        // Switching to Pull requests keeps sidebar-toggle and arrows anchored so nav buttons never shift.
        rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
        rt.frame(0.5 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "sidebar-toggle"));
        let sb_prs = rect(&rt, "sidebar-toggle");
        let hub_prs = rect(&rt, "nav-hub");
        assert!(
            (sb_prs[0] - sb_hub[0]).abs() <= 0.5,
            "sidebar toggle stays anchored on Pull requests: was={sb_hub:?} now={sb_prs:?}"
        );
        assert!(
            (hub_prs[0] - hub_empty[0]).abs() <= 0.5,
            "Hub button does not shift on Pull requests: was={hub_empty:?} now={hub_prs:?}"
        );

        rt.update(|s, _| s.switch_tab(WorkspaceTab::Master));
        rt.frame(1.5 / 60.0);
        rt.settle_all();
        rt.frame(2.0 / 60.0);
        assert!(rt.state.can_navigate_back());
        let sb = rect(&rt, "sidebar-toggle");
        let back = rect(&rt, "nav-back");
        let fwd = rect(&rt, "nav-forward");
        let div = rect(&rt, "toolbar-history-div");
        let hub = rect(&rt, "nav-hub");
        let pal = rect(&rt, "palette-toggle");
        let srv = rect(&rt, "nav-server");
        assert!(sb[0] + sb[2] <= back[0] + 0.5, "sb={sb:?} back={back:?}");
        assert!(back[0] + back[2] <= fwd[0] + 0.5, "back={back:?} fwd={fwd:?}");
        assert!(fwd[0] + fwd[2] <= div[0] + 0.5, "fwd={fwd:?} div={div:?}");
        assert!(div[0] + div[2] <= hub[0] + 0.5, "div={div:?} hub={hub:?}");
        assert!(
            (hub[0] - hub_empty[0]).abs() <= 0.5,
            "Hub button does not shift when history changes: was={} now={hub:?}",
            hub_empty[0]
        );
        assert!(
            (pal[0] - hub_palette_x).abs() <= 0.5,
            "Commands button does not shift: was={hub_palette_x} now={pal:?}"
        );
        assert!(
            (srv[0] - hub_server_x).abs() <= 0.5,
            "server button does not shift: was={hub_server_x} now={srv:?}"
        );

        // 2. Threads page: [sidebar] [← → |] [nav-bar] [| title] ... [Diff] [Files] ... [Commands ⌘K] [server ▾].
        rt.update(|s, _| {
            s.nav_history.clear();
            s.nav_index = 0;
            s.active_tab = WorkspaceTab::Chat;
            s.selected_thread = Some("thr-relay-reconnect".to_owned());
        });
        rt.frame(3.0 / 60.0);
        rt.settle_all();
        rt.frame(4.0 / 60.0);
        assert!(has_key(&rt, "sidebar-toggle"));
        assert!(has_key(&rt, "nav-back"));
        assert!(has_key(&rt, "nav-forward"));
        let hub_x = rect(&rt, "nav-hub")[0];
        let diff_x = rect(&rt, "toolbar-diff")[0];
        let thread_pal_x = rect(&rt, "palette-toggle")[0];
        let thread_srv_x = rect(&rt, "nav-server")[0];

        rt.update(|s, _| {
            s.select_thread("thr-rune-port".to_owned());
            s.select_thread("thr-relay-reconnect".to_owned());
        });
        rt.frame(5.0 / 60.0);
        rt.settle_all();
        rt.frame(6.0 / 60.0);
        let sb = rect(&rt, "sidebar-toggle");
        let back = rect(&rt, "nav-back");
        let fwd = rect(&rt, "nav-forward");
        let div = rect(&rt, "toolbar-history-div");
        let hub = rect(&rt, "nav-hub");
        let diff = rect(&rt, "toolbar-diff");
        let pal = rect(&rt, "palette-toggle");
        let srv = rect(&rt, "nav-server");
        assert!(sb[0] + sb[2] <= back[0] + 0.5, "sb={sb:?} back={back:?}");
        assert!(back[0] + back[2] <= fwd[0] + 0.5, "back={back:?} fwd={fwd:?}");
        assert!(fwd[0] + fwd[2] <= div[0] + 0.5, "fwd={fwd:?} div={div:?}");
        assert!(div[0] + div[2] <= hub[0] + 0.5, "div={div:?} hub={hub:?}");
        assert!(
            (hub[0] - hub_x).abs() <= 0.5,
            "Hub button does not shift: was={hub_x} now={hub:?}"
        );
        assert!(
            (diff[0] - diff_x).abs() <= 0.5,
            "Diff button does not shift: was={diff_x} now={diff:?}"
        );
        assert!(
            (pal[0] - thread_pal_x).abs() <= 0.5,
            "Commands button does not shift: was={thread_pal_x} now={pal:?}"
        );
        assert!(
            (srv[0] - thread_srv_x).abs() <= 0.5,
            "server button does not shift: was={thread_srv_x} now={srv:?}"
        );

        // 3. Side rail on Hub and Pull requests: sidebar-toggle and arrows precede the single
        //    leading divider and page title, and clicking sidebar-toggle from Pull requests opens
        //    the thread list.
        rt.update(|s, _| {
            let mut spec = s.custom.doc.spec.clone();
            spec.layout.rail = Some(crate::custom::spec::RailSide::Left);
            s.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
            s.switch_tab(WorkspaceTab::Master);
        });
        rt.frame(7.0 / 60.0);
        rt.settle_all();
        rt.frame(8.0 / 60.0);
        assert!(has_key(&rt, "sidebar-toggle"));
        assert!(has_key(&rt, "nav-back"));
        assert!(!has_key(&rt, "toolbar-history-div"));
        assert!(has_key(&rt, "toolbar-nav-div"));
        assert!(has_key(&rt, "toolbar-hub-title"));
        let title_rail = rect(&rt, "toolbar-hub-title");

        rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
        rt.frame(9.0 / 60.0);
        rt.settle_all();
        rt.frame(10.0 / 60.0);
        assert!(has_key(&rt, "sidebar-toggle"));
        assert!(has_key(&rt, "nav-back"));
        assert!(!has_key(&rt, "toolbar-history-div"));
        assert!(has_key(&rt, "toolbar-nav-div"));
        assert!(has_key(&rt, "toolbar-hub-title"));
        let sb = rect(&rt, "sidebar-toggle");
        let back = rect(&rt, "nav-back");
        let title = rect(&rt, "toolbar-hub-title");
        assert!(sb[0] + sb[2] <= back[0] + 0.5, "sb={sb:?} back={back:?}");
        assert!(back[0] + back[2] <= title[0] + 0.5, "back={back:?} title={title:?}");
        assert!(
            (title[0] - title_rail[0]).abs() <= 0.5,
            "side-rail title does not shift across tabs: was={title_rail:?} now={title:?}"
        );

        rt.update(|s, _| s.sidebar.set_open(false));
        rt.frame(10.5 / 60.0);
        rt.pointer_down(sb[0] + sb[2] * 0.5, sb[1] + sb[3] * 0.5);
        rt.pointer_up(sb[0] + sb[2] * 0.5, sb[1] + sb[3] * 0.5);
        rt.frame(11.0 / 60.0);
        rt.settle_all();
        rt.frame(12.0 / 60.0);
        assert!(rt.state.is_thread_list_visible());
    }
}

#![forbid(unsafe_code)]

//! Threads of the other servers, in the lists of the open one's.

use std::hash::{Hash, Hasher};

use rune::{Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::shell::{RowStatus, SidebarRow, SidebarSection};
use rune_kit::{Kit, Placement};

use crate::app::{AppState, OtherServer, Reach, SidebarThreadDrag, ThreadElsewhere};
use crate::protocol::{
    ThreadShell, format_relative_time_at, format_snooze_wake_label_at, single_line_title,
};
use crate::ui::custom::memo;
use crate::ui::theme::{
    ICON_ALARM_CLOCK, ICON_ALARM_OFF, ICON_CHECK, ICON_MONITOR, ICON_UNDO, TabStop as _,
    icon_tile, icon_tooltip, is_dark, pr_look, provider_badge_mark, sidebar_row_fill,
};

use super::*;

/// One row of a shelf.
pub(super) enum ShelfRow<'a> {
    Here(&'a ThreadShell),
    Elsewhere(&'a ThreadElsewhere<'a>),
}

impl ShelfRow<'_> {
    fn thread(&self) -> &ThreadShell {
        match self {
            Self::Here(thread) => thread,
            Self::Elsewhere(it) => it.thread,
        }
    }
}

/// A shelf with the threads of all servers.
pub(super) fn shelf_rows_of<'a>(
    here: &[&'a ThreadShell],
    elsewhere: &'a [ThreadElsewhere<'a>],
    order: fn(&ThreadShell, &ThreadShell) -> std::cmp::Ordering,
) -> Vec<ShelfRow<'a>> {
    let mut rows: Vec<ShelfRow<'a>> = here.iter().map(|t| ShelfRow::Here(t)).collect();
    if !elsewhere.is_empty() {
        rows.extend(elsewhere.iter().map(ShelfRow::Elsewhere));
        rows.sort_by(|a, b| order(a.thread(), b.thread()));
    }
    rows
}

pub(super) fn elsewhere_key(server_id: &str, thread_id: &str) -> String {
    format!("elsewhere/{server_id}/{thread_id}")
}

/// The server's name, with what is wrong when it isn't there.
fn place_name(server: &OtherServer) -> String {
    let label = single_line_title(&server.label);
    match server.reach.trouble() {
        Some(trouble) => format!("{label} · {trouble}"),
        None => label,
    }
}

/// What all of a row's looks come from.
fn version(s: &AppState, it: &ThreadElsewhere<'_>, now_secs: i64, k: &Kit) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    is_dark(k).hash(&mut h);
    is_hovered(s, it.thread).hash(&mut h);
    s.is_opening_thread(&it.server.id, &it.thread.id).hash(&mut h);
    (s.sidebar_thread_menu.as_deref() == Some(it.thread.id.as_str())).hash(&mut h);
    it.server.label.hash(&mut h);
    it.server.reach.hash(&mut h);
    it.server.can_organize().hash(&mut h);
    it.server.project_title(&it.thread.project_id).hash(&mut h);
    it.unseen.hash(&mut h);
    s.unseen_snooze_wake_ms_in_env(&it.server.id, it.thread).is_some().hash(&mut h);
    s.snooze_wake_rev.hash(&mut h);
    let seconds = it.thread.is_working_or_waiting();
    if seconds { now_secs } else { now_secs / 60 }.hash(&mut h);
    hash_thread_shell_meta(it.thread, &mut h);
    s.resolved_thread_pr_badge(Some(&it.server.id), it.thread)
        .as_ref()
        .map(|b| (b.state.as_str(), b.text.as_str(), b.primary.number))
        .hash(&mut h);
    hash_child_ask(it.ask, &mut h);
    if let Some((ref agent, ranking)) =
        s.thread_host_pressure_culprit(Some(&it.server.id), &it.thread.id)
    {
        (1u8, ranking, agent.memory_bytes, agent.cpu_cores.map(f64::to_bits)).hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    h.finish()
}

fn is_hovered(s: &AppState, thread: &ThreadShell) -> bool {
    s.sidebar_hovered_thread.as_deref() == Some(thread.id.as_str())
}

/// What a press, a right click and the pointer over a row do, however it looks.
fn wired(el: El, it: &ThreadElsewhere<'_>, k: &Kit) -> El {
    let (server, thread) = (it.server.id.clone(), it.thread.id.clone());
    let (menu_server, menu_thread) = (server.clone(), thread.clone());
    let (hover_server, hover_thread) = (server.clone(), thread.clone());
    let (press_server, press_thread) = (server.clone(), thread.clone());
    el.role("button")
        .label(format!("{}, on {}", it.thread.title, it.server.label))
        .tab_stop(k)
        .w_full()
        .cursor(Cursor::Pointer)
        .on_hover_change(move |s: &mut AppState, over, _| {
            s.on_row_elsewhere_hover(&hover_server, &hover_thread, over);
        })
        .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
            if pressing {
                s.prefetch_thread_intent_in_env(&press_server, &press_thread);
            }
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.open_thread_elsewhere(&server, &thread);
            s.apply_pending_layout_effects(tx);
        })
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            crate::ui::native_menus::open_elsewhere_menu(s, &menu_server, &menu_thread, at, tx);
        })
}

/// What needs the user, what runs, or when it was last active.
fn status(s: &AppState, it: &ThreadElsewhere<'_>, style: StatusStyle, now_secs: i64, k: &Kit) -> El {
    let quiet = |said: String| num(said, k.ty.small, k.c.text_faint);
    if s.is_opening_thread(&it.server.id, &it.thread.id) {
        return quiet("Opening…".to_owned());
    }
    if it.thread.is_snoozed()
        && let Some(until) = it.thread.snoozed_until.as_deref()
    {
        return row()
            .gap(3.0)
            .center_y()
            .child(icon(&ICON_ALARM_CLOCK, 10.5).color(k.c.info.fg))
            .child(
                text(format_snooze_wake_label_at(until, now_secs))
                    .font(k.ty.small)
                    .color(k.c.info.fg),
            );
    }
    status_badge_core(it.thread, it.ask, it.unseen, style, now_secs, k).unwrap_or_else(|| {
        if s.unseen_snooze_wake_ms_in_env(&it.server.id, it.thread).is_some() {
            return row()
                .gap(3.0)
                .center_y()
                .child(icon(&ICON_ALARM_CLOCK, 10.5).color(k.c.info.fg))
                .child(text("Woke").font(k.ty.small_medium).color(k.c.info.fg));
        }
        let at = if it.thread.is_settled() {
            it.thread.settled_sort_timestamp()
        } else {
            it.thread.display_activity_timestamp()
        };
        quiet(format_relative_time_at(at, now_secs))
    })
}

/// Wakes a snoozed remote thread while the pointer is over its row.
fn wake_button(it: &ThreadElsewhere<'_>, k: &Kit) -> El {
    let (server, thread) = (it.server.id.clone(), it.thread.id.clone());
    icon_tooltip(
        icon_tile(20.0, 5.0, "Wake thread", &ICON_ALARM_OFF, 12.0, k.c.text_base, k)
            .size(22.0, 20.0)
            .fill(k.c.layer_02)
            .hover_fill(k.c.layer_03)
            .on_press(move |s: &mut AppState| {
                s.unsnooze_thread_elsewhere(&server, &thread);
            }),
        format!("elsewhere-unsnooze/{}/{}", it.server.id, it.thread.id),
        "Wake thread",
        None,
        Placement::Top,
    )
}

/// Settles the thread, or takes it back to the inbox, while the pointer is over its row.
fn settle_button(it: &ThreadElsewhere<'_>, k: &Kit) -> El {
    let (server, thread) = (it.server.id.clone(), it.thread.id.clone());
    let settled = it.thread.is_settled();
    let (label, glyph) =
        if settled { ("Reopen thread", &ICON_UNDO) } else { ("Settle thread", &ICON_CHECK) };
    icon_tooltip(
        icon_tile(20.0, 5.0, label, glyph, 12.0, k.c.text_muted, k)
            .size(22.0, 20.0)
            .fill(k.c.layer_02)
            .hover_fill(k.c.layer_03)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.settle_thread_elsewhere(&server, &thread, !settled);
                if !settled {
                    s.blur_for_sidebar_action(tx);
                }
            }),
        format!("elsewhere-settle/{}/{}", it.server.id, it.thread.id),
        label,
        None,
        Placement::Top,
    )
}

/// A remote card leads with the server name. Its monogram still identifies the
/// project when there isn't enough room to spell out both names.
pub(super) fn elsewhere_card(
    s: &AppState,
    it: &ThreadElsewhere<'_>,
    layout: CardLayout,
    k: &Kit,
) -> El {
    let CardLayout { width, now_secs } = layout;
    let key = elsewhere_key(&it.server.id, &it.thread.id);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    version(s, it, now_secs, k).hash(&mut h);
    width.to_bits().hash(&mut h);
    memo(key, h.finish(), || {
        let c = &k.c;
        let thread = it.thread;
        let project = it.server.project_title(&thread.project_id);
        let live = it.server.reach == Reach::Live;
        let hovered = is_hovered(s, thread);
        let opening = s.is_opening_thread(&it.server.id, &thread.id);
        let lit = hovered || opening || s.sidebar_thread_menu.as_deref() == Some(thread.id.as_str());
        let active = has_status_label(thread, it.ask);
        let stands_out = opening || it.unseen || active;
        let top = row()
            .key("card-top")
            .w_full()
            .h(20.0)
            .gap(7.0)
            .center_y()
            .child(project_monogram_badge(project, 16.0, k).key("card-project-icon"))
            .child(
                text(single_line_title(&thread.title))
                    .key("card-title")
                    .grow(1.0)
                    .shrink()
                    .font(if stands_out { k.ty.ui_medium } else { k.ty.ui })
                    .color(if live { c.text_base.alpha(0.92) } else { c.text_muted })
                    .truncate(),
            )
            .children(crate::ui::host_pressure::thread_culprit_icon(
                s,
                Some(&it.server.id),
                &thread.id,
                k,
            ));
        let badge = s
            .resolved_thread_pr_badge(Some(&it.server.id), thread)
            .map(|badge| {
            let look = pr_look(Some(&badge.state), false, k);
            row()
                .gap(3.0)
                .center_y()
                .child(icon(look.icon, 11.5).color(look.color))
                .child(num(badge.text, k.ty.small, c.text_muted))
        });
        let provider = thread.model_selection.provider_label();
        let can_settle = it.server.can_organize();
        let end = if hovered && can_settle {
            Some(settle_button(it, k))
        } else if !provider.is_empty() && provider != "default" {
            Some(provider_badge_mark(provider, 12.0, is_dark(k), k).key("card-provider-badge"))
        } else {
            None
        };
        let style = if width < 300.0 || badge.is_some() {
            StatusStyle::Timer
        } else {
            StatusStyle::Full
        };
        // With just a timestamp there's room for both names even at the default width.
        let show_project = live && badge.is_none() && width >= if stands_out { 380.0 } else { 264.0 };
        let place = place_name(it.server);
        let mut server = text(place.clone())
            .key("card-env-label")
            .font(meta_font(k))
            .color(if live { c.text_muted } else { c.text_faint })
            .truncate()
            .help_when_truncated(place);
        if show_project {
            server = server.max_w((width - 188.0).min(128.0)).shrink_by(0.0);
        }
        let bottom = row()
            .key("card-bottom")
            .w_full()
            .h(20.0)
            .pl(if width < 250.0 { 0.0 } else { 23.0 })
            .gap(4.0)
            .center_y()
            .child(icon(&ICON_MONITOR, 11.0).color(c.text_faint).key("card-env-icon"))
            .child(server)
            .children(show_project.then(|| text("·").font(meta_font(k)).color(c.text_faint)))
            .children(show_project.then(|| {
                text(project.to_owned())
                    .key("card-project")
                    .font(meta_font(k))
                    .color(c.text_faint)
                    .truncate()
            }))
            .child(el().key("card-bottom-spacer").grow(1.0))
            .child(status(s, it, style, now_secs, k).shrink_by(0.0))
            .children(badge)
            .children((can_settle || end.is_some()).then(|| {
                row().w(22.0).center().shrink_by(0.0).children(end)
            }));
        wired(col(), it, k)
            .px(9.0)
            .py(5.0)
            .gap(2.0)
            .radius(k.radius.md)
            .fill(sidebar_row_fill(k, false, lit))
            .child(top)
            .child(bottom)
    })
}

/// A card in the main list, where the open server's threads can be dragged about. They have no
/// place next to one of these to be put in.
pub(super) fn elsewhere_entry(
    s: &AppState,
    server_id: &str,
    thread_id: &str,
    layout: CardLayout,
    k: &Kit,
) -> El {
    let Some(it) = s.thread_elsewhere(server_id, thread_id) else {
        return el();
    };
    col()
        .w_full()
        .py(1.0)
        .child(elsewhere_card(s, &it, layout, k))
        .accepts_payload(|s: &AppState, p| {
            s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
        })
        .on_payload_hover(|s: &mut AppState, hover, _| {
            if hover.over() {
                s.set_sidebar_drag_target(None);
            }
        })
        .on_payload_drop_as(|s: &mut AppState, _: &SidebarThreadDrag, _, _| s.clear_sidebar_drag())
}

/// A one-line row for the shelves.
pub(super) fn elsewhere_slim_row(
    s: &AppState,
    it: &ThreadElsewhere<'_>,
    now_secs: i64,
    k: &Kit,
) -> El {
    let key = elsewhere_key(&it.server.id, &it.thread.id);
    memo(key, version(s, it, now_secs, k), || {
        let c = &k.c;
        let hovered = is_hovered(s, it.thread);
        let end = if hovered && it.server.can_organize() {
            if it.thread.is_snoozed() {
                wake_button(it, k)
            } else {
                settle_button(it, k)
            }
        } else {
            status(s, it, StatusStyle::Timer, now_secs, k)
        };
        wired(row(), it, k)
            .h(30.0)
            .shrink_by(0.0)
            .px(8.0)
            .gap(7.0)
            .radius(8.0)
            .center_y()
            .fill(sidebar_row_fill(k, false, hovered))
            .child(project_monogram_badge(it.server.project_title(&it.thread.project_id), 16.0, k))
            .child(
                text(single_line_title(&it.thread.title))
                    .key("card-title")
                    .grow(1.0)
                    .shrink()
                    .font(if it.unseen || has_status_label(it.thread, it.ask) {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(c.text_muted)
                    .truncate(),
            )
            .children(crate::ui::host_pressure::thread_culprit_icon(
                s,
                Some(&it.server.id),
                &it.thread.id,
                k,
            ))
            .child(icon(&ICON_MONITOR, 11.0).color(c.text_faint).key("card-env-icon"))
            .child(
                text(place_name(it.server))
                    .key("card-env-label")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .max_w(90.0)
                    .truncate(),
            )
            .child(row().min_w(22.0).justify_end().shrink_by(0.0).child(end))
    })
}

/// A thread that a search found by its name.
pub(super) fn elsewhere_search_row(
    s: &AppState,
    it: &ThreadElsewhere<'_>,
    highlighted: bool,
    now_secs: i64,
    k: &Kit,
) -> El {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    version(s, it, now_secs, k).hash(&mut h);
    highlighted.hash(&mut h);
    memo(format!("search-result/{}", it.thread.id), h.finish(), || {
        let c = &k.c;
        let thread = it.thread;
        let project = it.server.project_title(&thread.project_id);
        let settled = thread.is_settled();
        let age = format_relative_time_at(thread.display_activity_timestamp(), now_secs);
        let strong = highlighted || (!settled && it.server.reach == Reach::Live);
        let emphasized = highlighted || it.unseen || has_status_label(thread, it.ask);
        let mut top = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                text(single_line_title(&thread.title))
                    .grow(1.0)
                    .shrink()
                    .font(if emphasized { k.ty.ui_medium } else { k.ty.ui })
                    .color(if strong { c.text_strong } else { c.text_muted })
                    .truncate(),
            );
        if settled {
            top = top.child(
                row()
                    .gap(3.0)
                    .center_y()
                    .shrink_by(0.0)
                    .child(icon(&crate::ui::theme::ICON_CHECK_CIRCLE, 11.0).color(c.text_faint))
                    .child(num(age, k.ty.small, c.text_faint)),
            );
        } else {
            if thread.needs_attention() {
                top = top.child(status_dot(c.warning.fg));
            } else if thread.is_working_or_waiting() {
                top = top.child(status_dot(c.text_accent));
            }
            top = top.child(num(age, k.ty.small, c.text_faint));
        }
        let mut where_it_is = format!("{project} · {}", place_name(it.server));
        if settled {
            where_it_is.push_str(" · Settled");
        }
        let words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(top).child(
            text(where_it_is)
                .w_full()
                .font(k.ty.small)
                .color(if settled && !highlighted {
                    c.text_faint
                } else {
                    c.text_muted
                })
                .truncate(),
        );
        wired(row(), it, k)
            .a11y_selected(highlighted)
            .px(8.0)
            .py(7.0)
            .gap(9.0)
            .radius(8.0)
            .center_y()
            .fill(sidebar_row_fill(k, highlighted, is_hovered(s, thread)))
            .child(project_monogram_inner(project, 18.0, settled, k))
            .child(words)
    })
}

/// The classic list's folders of the other servers, and how many threads each has.
pub(super) fn elsewhere_sections(
    s: &AppState,
    selected: Option<&str>,
    k: &Kit,
) -> Vec<(usize, SidebarSection)> {
    let filtering = !s.search.text.trim().is_empty();
    s.folders_elsewhere()
        .into_iter()
        .map(|(server, project, threads)| {
            let folder = format!("{}/{project}", server.id);
            let collapsed = !filtering && s.collapsed_projects.contains(&folder);
            let count = threads.len();
            let rows: Vec<El> = if collapsed {
                Vec::new()
            } else {
                threads
                    .iter()
                    .map(|it| elsewhere_classic_row(it, selected == Some(it.thread.id.as_str()), k))
                    .collect()
            };
            let section = SidebarSection::new(format!("{project} · {}", place_name(server)))
                .count(count)
                .collapsed(collapsed)
                .on_toggle(move |s: &mut AppState, _| s.toggle_project_collapsed(&folder));
            (count, section.rows(rows))
        })
        .collect()
}

fn elsewhere_classic_row(it: &ThreadElsewhere<'_>, selected: bool, k: &Kit) -> El {
    let thread = it.thread;
    let subtitle = match thread.branch.as_deref() {
        Some(branch) if !branch.is_empty() => branch.to_owned(),
        _ => thread.model_selection.display_label(),
    };
    let (server, id) = (it.server.id.clone(), thread.id.clone());
    let (menu_server, menu_thread) = (server.clone(), id.clone());
    let (hover_server, hover_thread) = (server.clone(), id.clone());
    let (press_server, press_thread) = (server.clone(), id.clone());
    let mut r = SidebarRow::new(single_line_title(&thread.title))
        .height(40.0)
        .subtitle(subtitle)
        .title_style(if selected || it.unseen || has_status_label(thread, it.ask) {
            k.ty.ui_medium.lh(16.0)
        } else {
            k.ty.ui_compact
        })
        .selected(selected)
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            s.open_thread_elsewhere(&server, &id);
            s.apply_pending_layout_effects(tx);
        });
    if thread.needs_attention() || it.ask.is_some() {
        r = r.status(RowStatus::Attention);
    } else if thread.is_busy() {
        r = r.status(RowStatus::Busy);
    }
    r.build(k)
        .key(format!("thread/{}", thread.id))
        .on_hover_change(move |s: &mut AppState, over, _| {
            s.on_row_elsewhere_hover(&hover_server, &hover_thread, over);
        })
        .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
            if pressing {
                s.prefetch_thread_intent_in_env(&press_server, &press_thread);
            }
        })
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            crate::ui::native_menus::open_elsewhere_menu(s, &menu_server, &menu_thread, at, tx);
        })
}

#![forbid(unsafe_code)]

//! Threads of the other servers, in the lists of the open one's.

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::shell::{RowStatus, SidebarRow, SidebarSection};
use rune_kit::{Kit, Placement};

use crate::app::{AppState, OtherServer, Reach, SidebarThreadDrag, ThreadElsewhere};
use crate::protocol::{ThreadShell, format_relative_time_at, single_line_title};
use crate::ui::custom::memo;
use crate::ui::theme::{
    ICON_CHECK, ICON_MONITOR, ICON_PIN_FILLED, ICON_UNDO, TabStop as _, icon_tile, icon_tooltip,
    is_dark, pin_accent_color, pr_look, provider_badge_mark, sidebar_row_fill,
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

    pub(super) fn is_here(&self, thread_id: &str) -> bool {
        matches!(self, Self::Here(thread) if thread.id == thread_id)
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
    let seconds = it.thread.is_working_or_waiting();
    if seconds { now_secs } else { now_secs / 60 }.hash(&mut h);
    hash_thread_shell_meta(it.thread, &mut h);
    hash_child_ask(it.ask, &mut h);
    h.finish()
}

fn is_hovered(s: &AppState, thread: &ThreadShell) -> bool {
    s.sidebar_hovered_thread.as_deref() == Some(thread.id.as_str())
}

/// What a press, a right click and the pointer over a row do, however it looks.
fn wired(el: El, it: &ThreadElsewhere<'_>, k: &Kit) -> El {
    let (server, thread) = (it.server.id.clone(), it.thread.id.clone());
    let (menu_server, menu_thread) = (server.clone(), thread.clone());
    let hovered = thread.clone();
    el.role("button")
        .label(format!("{}, on {}", it.thread.title, it.server.label))
        .tab_stop(k)
        .w_full()
        .cursor(Cursor::Pointer)
        .on_hover_change(move |s: &mut AppState, over, _| {
            s.on_row_elsewhere_hover(&hovered, over);
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.open_thread_elsewhere(&server, &thread);
            s.apply_pending_layout_effects(tx);
        })
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            crate::ui::native_menus::open_elsewhere_menu(s, &menu_server, &menu_thread, at, tx);
        })
}

fn dim(row: El, server: &OtherServer) -> El {
    // What is listed is from before the connection dropped.
    if server.reach == Reach::Live { row } else { row.opacity(0.6) }
}

/// What needs the user, what runs, or when it was last active.
fn status(s: &AppState, it: &ThreadElsewhere<'_>, now_secs: i64, k: &Kit) -> El {
    let quiet = |said: String| text(said).font(k.ty.small).color(k.c.text_faint);
    if s.is_opening_thread(&it.server.id, &it.thread.id) {
        return quiet("Opening…".to_owned());
    }
    status_badge_core(it.thread, it.ask, it.unseen, false, now_secs, k).unwrap_or_else(|| {
        let at = if it.thread.is_settled() {
            it.thread.settled_sort_timestamp()
        } else {
            it.thread.display_activity_timestamp()
        };
        quiet(format_relative_time_at(at, now_secs))
    })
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
            .on_press(move |s: &mut AppState| {
                s.settle_thread_elsewhere(&server, &thread, !settled);
            }),
        format!("elsewhere-settle/{}/{}", it.server.id, it.thread.id),
        label,
        None,
        Placement::Top,
    )
}

/// A row for lists of cards: the title over the project and the server.
pub(super) fn elsewhere_card(
    s: &AppState,
    it: &ThreadElsewhere<'_>,
    now_secs: i64,
    k: &Kit,
) -> El {
    let key = elsewhere_key(&it.server.id, &it.thread.id);
    memo(key, version(s, it, now_secs, k), || {
        let c = &k.c;
        let thread = it.thread;
        let project = it.server.project_title(&thread.project_id);
        let hovered = is_hovered(s, thread);
        let lit = hovered
            || s.is_opening_thread(&it.server.id, &thread.id)
            || s.sidebar_thread_menu.as_deref() == Some(thread.id.as_str());
        let pin = thread.is_pinned().then(|| {
            let color = pin_accent_color(k);
            row()
                .size(16.0, 16.0)
                .radius(4.0)
                .center()
                .fill(color.alpha(0.14))
                .child(icon(&ICON_PIN_FILLED, 10.5).color(color))
        });
        let stands_out = it.ask.is_some() || thread.is_busy() || thread.needs_attention();
        let top = row()
            .key("card-top")
            .w_full()
            .h(20.0)
            .gap(7.0)
            .center_y()
            .child(project_monogram_badge(project, 16.0, k).key("card-project-icon"))
            .children(pin)
            .child(
                text(single_line_title(&thread.title))
                    .key("card-title")
                    .grow(1.0)
                    .shrink()
                    .font(if stands_out { k.ty.ui_medium } else { k.ty.ui })
                    .color(c.text_base.alpha(0.92))
                    .truncate(),
            );
        let faint = |said: String| {
            text(said).font(k.ty.small).color(c.text_faint).truncate().shrink()
        };
        let badge = thread.pr_badge().map(|badge| {
            let look = pr_look(Some(&badge.state), false, k);
            row()
                .gap(3.0)
                .center_y()
                .child(icon(look.icon, 11.5).color(look.color))
                .child(text(badge.text).font(k.ty.small).color(c.text_muted))
        });
        let provider = thread.model_selection.provider_label();
        let mark = (!provider.is_empty() && provider != "default")
            .then(|| provider_badge_mark(provider, 12.0, is_dark(k), k).key("card-provider-badge"));
        let end = if hovered && it.server.can_organize() { Some(settle_button(it, k)) } else { mark };
        // What is wrong with the server matters more than the project, and there isn't room for both.
        let named = (it.server.reach == Reach::Live)
            .then(|| faint(project.to_owned()).key("card-project"));
        let bottom = row()
            .key("card-bottom")
            .w_full()
            .h(20.0)
            .pl(23.0)
            .gap(6.0)
            .center_y()
            .children(named)
            .child(icon(&ICON_MONITOR, 11.0).color(c.text_faint).key("card-env-icon"))
            .child(faint(place_name(it.server)).key("card-env-label"))
            .child(el().key("card-bottom-spacer").grow(1.0))
            .child(status(s, it, now_secs, k).shrink_by(0.0))
            .children(badge)
            .children(end);
        let mut card = wired(col(), it, k)
            .px(9.0)
            .py(5.0)
            .gap(1.5)
            .radius(9.0)
            .fill(if lit {
                sidebar_row_fill(k, false, true)
            } else if it.unseen {
                c.success.fg.alpha(0.07)
            } else {
                Color::TRANSPARENT
            })
            .child(top)
            .child(bottom);
        if it.unseen {
            card = card.border(1.0, c.success.fg.alpha(0.24));
        }
        dim(card, it.server)
    })
}

/// A card in the main list, where the open server's threads can be dragged about. They have no
/// place next to one of these to be put in.
pub(super) fn elsewhere_entry(
    s: &AppState,
    server_id: &str,
    thread_id: &str,
    now_secs: i64,
    k: &Kit,
) -> El {
    let Some(it) = s.thread_elsewhere(server_id, thread_id) else {
        return el();
    };
    col()
        .w_full()
        .py(1.0)
        .child(elsewhere_card(s, &it, now_secs, k))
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
        let end = if hovered && it.server.can_organize() && !it.thread.is_snoozed() {
            settle_button(it, k)
        } else {
            status(s, it, now_secs, k)
        };
        let slim = wired(row(), it, k)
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
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
            )
            .child(icon(&ICON_MONITOR, 11.0).color(c.text_faint).key("card-env-icon"))
            .child(
                text(place_name(it.server))
                    .key("card-env-label")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .max_w(90.0)
                    .truncate(),
            )
            .child(end.shrink_by(0.0));
        dim(slim, it.server)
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
        let strong = highlighted || !settled;
        let top = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(
                text(single_line_title(&thread.title))
                    .grow(1.0)
                    .shrink()
                    .font(if settled { k.ty.ui } else { k.ty.ui_medium })
                    .color(if strong { c.text_strong } else { c.text_muted })
                    .truncate(),
            )
            .child(text(age).font(k.ty.small).color(c.text_faint));
        let mut where_it_is = format!("{project} · {}", place_name(it.server));
        if settled {
            where_it_is.push_str(" · Settled");
        }
        let words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(top).child(
            text(where_it_is).w_full().font(k.ty.small).color(c.text_muted).truncate(),
        );
        let found = wired(row(), it, k)
            .a11y_selected(highlighted)
            .px(8.0)
            .py(7.0)
            .gap(9.0)
            .radius(8.0)
            .center_y()
            .fill(sidebar_row_fill(k, highlighted, is_hovered(s, thread)))
            .child(project_monogram_inner(project, 18.0, settled, k))
            .child(words);
        dim(found, it.server)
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
            let rows: Vec<El> = threads
                .iter()
                .map(|it| elsewhere_classic_row(it, selected == Some(it.thread.id.as_str()), k))
                .collect();
            let section = SidebarSection::new(format!("{project} · {}", place_name(server)))
                .count(rows.len())
                .collapsed(collapsed)
                .on_toggle(move |s: &mut AppState, _| s.toggle_project_collapsed(&folder));
            (rows.len(), section.rows(rows))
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
    let mut r = SidebarRow::new(single_line_title(&thread.title))
        .height(40.0)
        .subtitle(subtitle)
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
    let built = r
        .build(k)
        .key(format!("thread/{}", thread.id))
        .on_secondary_press(move |s: &mut AppState, at, tx| {
            crate::ui::native_menus::open_elsewhere_menu(s, &menu_server, &menu_thread, at, tx);
        });
    dim(built, it.server)
}

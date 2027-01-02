#![forbid(unsafe_code)]

mod elsewhere;
mod menus;
mod rows;
mod search;

pub use menus::mount_pr_hover_card;
pub(crate) use rows::format_elapsed_since;

use elsewhere::*;
use rows::*;
use search::*;


use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Color, Cursor, El, GrowthSpec, ScrollSpec, Spring, Tx, col, el, icon, oklch, row, text};
use rune_kit::shell::{Sidebar, SidebarRow, SidebarSection};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, TextInput,
};

use crate::app::{
    ActiveModal, AppState, SearchCursor, SearchStatusFilter, SidebarDropTarget, SidebarFolders,
    SidebarIndex, SidebarListSection, SidebarThreadDrag, ThreadElsewhere, ThreadFilter,
    latest_settled_first, latest_working_first, next_to_wake_first, step_selection,
};
use crate::protocol::{ThreadPrBadge, ThreadShell};
use crate::ui::custom::{list_row, memo};
use crate::ui::theme::{
    Button, CONTROL_H_MD, FastHasher, ICON_CHECK_CIRCLE, ICON_CHEVRON_DOWN, ICON_CLOCK_HISTORY,
    ICON_CLOSE, ICON_COMPOSE, ICON_LIST_FILTER, ICON_PLUS, ICON_SEARCH, ICON_SPARK, SCROLL_FADE,
    TabStop as _, close_icon_btn, h_hairline, hash_unordered, icon_tile, icon_tooltip, is_dark,
    loading_spinner, meta_font, meta_medium_font, neutral_selection_fill, num, pr_look,
    project_hue, status_dot,
};


/// Two-letter project initials matching Electron (`acme/orders-core-rs` -> `OR`, `billing-api` -> `BA`).
pub(super) fn project_initials(title: &str) -> String {
    let repo = title.rsplit('/').next().unwrap_or(title).trim();
    let parts: Vec<&str> = repo
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() >= 2 {
        let a = parts
            .first()
            .and_then(|p| p.chars().next())
            .unwrap_or('T')
            .to_ascii_uppercase();
        let b = parts
            .last()
            .and_then(|p| p.chars().next())
            .unwrap_or('3')
            .to_ascii_uppercase();
        format!("{a}{b}")
    } else if let Some(word) = parts.first() {
        let mut chars = word.chars();
        let a = chars.next().unwrap_or('T').to_ascii_uppercase();
        let b = chars
            .find(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .or_else(|| word.chars().nth(1))
            .map(|c| c.to_ascii_uppercase());
        match b {
            Some(ch) => format!("{a}{ch}"),
            None => a.to_string(),
        }
    } else {
        "T3".to_owned()
    }
}

pub fn project_monogram_badge(title: &str, size: f32, k: &Kit) -> El {
    project_monogram_inner(title, size, false, k)
}

pub(crate) fn project_monogram_inner(title: &str, size: f32, dimmed: bool, k: &Kit) -> El {
    let initials = project_initials(title);
    let hue = project_hue(title);
    let (bg, fg) = if dimmed {
        (k.c.layer_02, k.c.text_faint)
    } else {
        let light = !is_dark(k);
        let ink = oklch(if light { 0.43 } else { 0.78 }, 0.12, hue);
        (ink.alpha(if light { 0.11 } else { 0.16 }), ink)
    };
    let mut font = k.ty.small_medium;
    font.size = (size * 0.50).clamp(8.5, 10.5);
    row()
        .size(size, size)
        .radius(4.0)
        .center()
        .fill(bg)
        .child(text(initials).font(font).color(fg))
}

pub(super) fn pr_badge_el(thread_id: &str, badge: &ThreadPrBadge, k: &Kit) -> El {
    let c = &k.c;
    let look = pr_look(Some(&badge.state), false, k);
    let tid = thread_id.to_owned();
    let tid_hover = thread_id.to_owned();
    let pr = badge.primary.clone();
    let a11y_label = if badge.total_count > 1 {
        format!("View {} linked pull requests", badge.total_count)
    } else {
        format!("View pull request #{}", badge.primary.number)
    };
    row()
        .key(format!("pr-badge/{thread_id}"))
        .role("button")
        .label(a11y_label)
        .px(4.0)
        .py(1.0)
        .gap(3.0)
        .radius(4.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .on_hover_change(move |s: &mut AppState, over, _| {
            s.on_pr_badge_hover(&tid_hover, over);
        })
        .on_press(move |s: &mut AppState| {
            s.open_thread_pr(Some(tid.clone()), pr.clone());
        })
        .child(icon(look.icon, 11.5).color(look.color))
        .child(num(badge.text.clone(), k.ty.small, c.text_muted))
}

fn empty_thread_hint(s: &AppState) -> &'static str {
    if !s.connection.is_live() {
        "Connect to a server to see your threads."
    } else if !s.can("orchestration:operate") {
        "New threads will appear here."
    } else if !s.has_active_project() {
        "Add a project to start a thread."
    } else {
        "Press ⌘N to start one."
    }
}

/// Where a scoped project's threads are when none is in the inbox.
fn scoped_empty_hint(elsewhere: &[(usize, &str)]) -> String {
    let parts: Vec<String> = elsewhere
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, place)| format!("{n} {place}"))
        .collect();
    if parts.is_empty() {
        "Show all projects to see other threads.".to_owned()
    } else {
        format!("{} below.", parts.join(", "))
    }
}

/// What the thread list keeps for itself above the open shelves: about three rows.
const MIN_THREAD_LIST_H: f32 = 160.0;
/// The toolbar, the pinned Hub Feed item, the search row, the bottom Master dock and the window's bottom edge.
const SIDEBAR_CHROME_H: f32 = 192.0;
/// The tallest one open shelf gets, and all of them together, however tall the window is.
const MAX_SHELF_H: f32 = 260.0;
const MAX_SHELVES_H: f32 = 420.0;
/// A `Working` card and a one-line row, each with the gap under it.
const WORKING_ROW_H: f32 = 58.0;
const SLIM_ROW_H: f32 = 32.0;
/// The least an open shelf is worth: enough to peek partway into the next row when clipped.
const MIN_SHELF_H: f32 = 48.0;

/// Snaps a clipped shelf height so it ends partway through a row (never flush at a row boundary),
/// making the bottom scroll fade visibly reveal that more rows continue below.
fn shelf_cut_height(natural_h: f32, max_h: f32, row_h: f32) -> f32 {
    if natural_h <= max_h || row_h <= 0.0 {
        return natural_h.min(max_h);
    }
    let peek = (row_h * 0.45).round();
    if max_h < row_h + peek {
        return max_h;
    }
    let full_rows = ((max_h - peek) / row_h).floor().max(1.0);
    (full_rows * row_h + peek).min(max_h)
}

/// Splits the room for open shelves between them. A shelf that needs less than an even share gives
/// the rest to the others, and with room for everything each gets its full height.
fn shelf_heights(room: f32, wanted: &[f32], mins: &[f32]) -> Vec<f32> {
    let mut order: Vec<usize> = (0..wanted.len()).collect();
    order.sort_by(|a, b| wanted[*a].total_cmp(&wanted[*b]));
    let mut heights = vec![0.0; wanted.len()];
    let mut left = room.max(0.0);
    for (i, shelf) in order.iter().enumerate() {
        let min_h = mins.get(*shelf).copied().unwrap_or(MIN_SHELF_H);
        let share = (left / (wanted.len() - i) as f32).max(min_h).floor();
        heights[*shelf] = wanted[*shelf].min(share).min(MAX_SHELF_H);
        left = (left - heights[*shelf]).max(0.0);
    }
    heights
}

#[derive(Clone)]
enum CachedShelfRow {
    Here(String),
    Archived(String),
    Elsewhere { server_id: String, thread_id: String },
}

impl CachedShelfRow {
    fn from_shelf(row: &ShelfRow<'_>) -> Self {
        match row {
            ShelfRow::Here(t) => Self::Here(t.id.clone()),
            ShelfRow::Elsewhere(it) => Self::Elsewhere {
                server_id: it.server.id.clone(),
                thread_id: it.thread.id.clone(),
            },
        }
    }

    fn is_here(&self, thread_id: &str) -> bool {
        matches!(self, Self::Here(id) if id == thread_id)
    }
}

struct CachedLabSidebar {
    data_hash: u64,
    collapsed_groups_hash: u64,
    has_groups: bool,
    selected_thread: Option<String>,
    index: Rc<SidebarIndex>,
    flat_entries: Rc<Vec<LabVirtualEntry>>,
    key_ver: u64,
    base_est_ver: u64,
    working: Vec<CachedShelfRow>,
    snoozed: Vec<CachedShelfRow>,
    settled: Vec<CachedShelfRow>,
    archived: Vec<CachedShelfRow>,
}

fn cached_lab_sidebar(
    s: &AppState,
    data_hash: u64,
    show_project_name: bool,
) -> Rc<CachedLabSidebar> {
    thread_local! {
        static CACHE: RefCell<Option<Rc<CachedLabSidebar>>> = const { RefCell::new(None) };
    }
    let mut cgh = FastHasher::new();
    hash_unordered(s.collapsed_groups.len(), &s.collapsed_groups, &mut cgh, |g, gh| g.hash(gh));
    let collapsed_groups_hash = cgh.finish();

    let hit = CACHE.with(|cell| {
        let borrow = cell.borrow();
        let entry = borrow.as_ref()?;
        if entry.data_hash == data_hash
            && entry.collapsed_groups_hash == collapsed_groups_hash
            && (!entry.has_groups || entry.selected_thread == s.selected_thread)
        {
            Some(Rc::clone(entry))
        } else {
            None
        }
    });
    if let Some(entry) = hit {
        return entry;
    }

    let index = Rc::new(s.sidebar_index());
    let parts = s.partition_lab_threads();
    let others = s.threads_elsewhere();
    let pinned = parts.pinned;
    let active = parts.active;
    let working = shelf_rows_of(&parts.working, &others.working, latest_working_first);
    let snoozed = shelf_rows_of(&parts.snoozed, &others.snoozed, next_to_wake_first);
    let settled = shelf_rows_of(&parts.settled, &others.settled, latest_settled_first);
    let elsewhere_entry = |it: &ThreadElsewhere<'_>| LabVirtualEntry::Elsewhere {
        server_id: it.server.id.clone(),
        thread_id: it.thread.id.clone(),
    };

    let has_groups = pinned
        .iter()
        .chain(&active)
        .any(|t| t.group.as_ref().is_some_and(|g| !g.id.is_empty()));

    let mut flat_entries = Vec::with_capacity(pinned.len() + active.len() + 10);
    if !pinned.is_empty() || !others.pinned.is_empty() {
        flat_entries.push(LabVirtualEntry::PinnedHeader {
            count: pinned.len() + others.pinned.len(),
        });
        collect_lab_section_entries(
            s,
            SidebarListSection::Pinned,
            &pinned,
            show_project_name,
            &mut flat_entries,
        );
        flat_entries.extend(others.pinned.iter().map(elsewhere_entry));
        if !active.is_empty() || !others.active.is_empty() {
            flat_entries.push(LabVirtualEntry::Divider);
        }
    }
    let mut done = 0;
    for it in &others.active {
        let until = parts.active_places.partition_point(|place| *place <= it.place);
        collect_lab_section_entries(
            s,
            SidebarListSection::Active,
            &active[done..until],
            show_project_name,
            &mut flat_entries,
        );
        flat_entries.push(elsewhere_entry(it));
        done = until;
    }
    collect_lab_section_entries(
        s,
        SidebarListSection::Active,
        &active[done..],
        show_project_name,
        &mut flat_entries,
    );

    let mut key_ver_h = FastHasher::new();
    let mut base_est_ver_h = FastHasher::new();
    for entry in &flat_entries {
        match entry {
            LabVirtualEntry::PinnedHeader { count } => {
                4u8.hash(&mut key_ver_h);
                count.hash(&mut key_ver_h);
                22.0f32.to_bits().hash(&mut base_est_ver_h);
            }
            LabVirtualEntry::Card {
                thread_id, section, ..
            } => {
                0u8.hash(&mut key_ver_h);
                section.hash(&mut key_ver_h);
                thread_id.hash(&mut key_ver_h);
                54.0f32.to_bits().hash(&mut base_est_ver_h);
            }
            LabVirtualEntry::Divider => {
                1u8.hash(&mut key_ver_h);
                9.0f32.to_bits().hash(&mut base_est_ver_h);
            }
            LabVirtualEntry::Elsewhere { server_id, thread_id } => {
                5u8.hash(&mut key_ver_h);
                server_id.hash(&mut key_ver_h);
                thread_id.hash(&mut key_ver_h);
                54.0f32.to_bits().hash(&mut base_est_ver_h);
            }
            LabVirtualEntry::GroupHeader {
                collapse_id,
                section,
                ..
            } => {
                2u8.hash(&mut key_ver_h);
                section.hash(&mut key_ver_h);
                collapse_id.hash(&mut key_ver_h);
                35.0f32.to_bits().hash(&mut base_est_ver_h);
            }
            LabVirtualEntry::GroupMember {
                thread_id,
                section,
                is_first,
                is_last,
                ..
            } => {
                3u8.hash(&mut key_ver_h);
                section.hash(&mut key_ver_h);
                is_first.hash(&mut key_ver_h);
                is_last.hash(&mut key_ver_h);
                thread_id.hash(&mut key_ver_h);
                54.0f32.to_bits().hash(&mut base_est_ver_h);
            }
        }
    }

    let built = Rc::new(CachedLabSidebar {
        data_hash,
        collapsed_groups_hash,
        has_groups,
        selected_thread: if has_groups { s.selected_thread.clone() } else { None },
        index,
        flat_entries: Rc::new(flat_entries),
        key_ver: key_ver_h.finish(),
        base_est_ver: base_est_ver_h.finish(),
        working: working.iter().map(CachedShelfRow::from_shelf).collect(),
        snoozed: snoozed.iter().map(CachedShelfRow::from_shelf).collect(),
        settled: settled.iter().map(CachedShelfRow::from_shelf).collect(),
        archived: parts.archived.iter().map(|t| CachedShelfRow::Archived(t.id.clone())).collect(),
    });
    CACHE.with(|cell| *cell.borrow_mut() = Some(Rc::clone(&built)));
    built
}

pub(super) fn build_lab_sidebar(
    s: &AppState,
    width: f32,
    data_hash: u64,
    win_h: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let is_searching = !s.search.text.trim().is_empty();
    let show_recent_searches = s.search_history_open
        || (!is_searching && s.search.focused && !s.persisted.recent_searches.is_empty());

    let scoped_project = s
        .scoped_project_id
        .as_deref()
        .and_then(|id| s.project_for(id));

    let scope_trigger = if let Some(proj) = scoped_project {
        row()
            .key("project-scope-trigger")
            .role("button")
            .label(format!("Scoped to project {}", proj.title))
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .size(CONTROL_H_MD, CONTROL_H_MD)
            .radius(k.radius.sm)
            .center()
            .fill(if s.project_scope_menu_open {
                c.layer_02
            } else {
                c.layer_01
            })
            .border(1.0, c.border_weak)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                crate::ui::native_menus::open_project_scope_menu(s, tx);
            })
            .child(project_monogram_badge(&proj.title, 17.0, k))
    } else {
        icon_tooltip(
            IconButton::new(&ICON_LIST_FILTER)
                .variant(if s.project_scope_menu_open {
                    IconButtonVariant::Neutral
                } else {
                    IconButtonVariant::GhostMuted
                })
                .control_size(ControlSize::Regular)
                .side(CONTROL_H_MD)
                .label("Filter by project")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_project_scope_menu(s, tx);
                })
                .build(k)
                .radius(k.radius.sm),
            "project-scope-trigger",
            "Filter by project",
            None,
            Placement::Bottom,
        )
    };

    // Electron Nightly search box: magnifying glass + plain borderless input + INSIDE clock history
    // button (highlighted when active) + explicit working `×` clear button inside the same pill.
    let search_input = TextInput::new(&s.search)
        .plain()
        .placeholder(if width < 245.0 {
            "Search"
        } else {
            "Search threads"
        })
        .width(None)
        .on_edit(|s: &mut AppState| &mut s.search)
        .on_change(|s: &mut AppState, tx| {
            s.search_cursor = None;
            s.sync_sidebar_search();
            tx.scroll_to_y("lab-sidebar-body", 0.0);
        })
        .on_key_preview(|s: &mut AppState, ev, tx| s.sidebar_search_key(&ev.key, tx))
        .build(k)
        .label("Search threads and messages")
        .w(0.0)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .key("thread-search");

    let clock_btn = icon_tooltip(
        icon_tile(
            22.0,
            5.0,
            "Toggle search history",
            &ICON_CLOCK_HISTORY,
            12.5,
            if show_recent_searches {
                c.info.fg
            } else {
                c.text_faint
            },
            k,
        )
        .fill(if show_recent_searches {
            c.bg_accent.alpha(0.22)
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.project_scope_menu_open = false;
            s.search_cursor = None;
            tx.scroll_to_y("lab-sidebar-body", 0.0);
            if show_recent_searches {
                s.search_history_open = false;
                s.search.focused = false;
                tx.blur();
            } else {
                if !s.search.text.trim().is_empty() {
                    s.clear_sidebar_search();
                }
                s.search_history_open = true;
                tx.focus("thread-search", false);
            }
        }),
        "header-search-history-toggle",
        "Toggle search history",
        None,
        Placement::Bottom,
    );

    let mut search_box = row()
        .key("sidebar-search-box")
        .w(0.0)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(CONTROL_H_MD)
        .pl(8.0)
        .pr(4.0)
        .gap(4.0)
        .radius(k.radius.md)
        .center_y()
        .fill(c.layer_01)
        .border(
            1.0,
            if s.search.focused || show_recent_searches {
                c.border_focus
            } else {
                c.border_weak
            },
        )
        .child(icon(&ICON_SEARCH, 14.0).color(c.icon_muted))
        .child(search_input)
        .child(clock_btn);

    if !s.search.text.is_empty() {
        search_box = search_box.child(icon_tooltip(
            close_icon_btn(22.0, "Clear search", k)
                .radius(4.0)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.clear_sidebar_search();
                    tx.scroll_to_y("lab-sidebar-body", 0.0);
                }),
            "search-clear-btn",
            "Clear search",
            Some("Esc"),
            Placement::Bottom,
        ));
    }

    // Match Electron Nightly `SidebarThreadHeader`: unified Search box + Project Scope + New Thread.
    let mut header_row = row()
        .w_full()
        .gap(4.0)
        .center_y()
        .child(search_box)
        .child(scope_trigger);

    if can_operate {
        header_row = header_row.child(icon_tooltip(
            IconButton::new(&ICON_COMPOSE)
                .variant(IconButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .side(CONTROL_H_MD)
                .label("Create new thread")
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.start_new_draft_thread();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .radius(k.radius.sm),
            "new-thread-btn",
            "Create new thread",
            None,
            Placement::Bottom,
        ));
    }

    let mut sb = Sidebar::new()
        .label("Threads")
        .inset(6.0)
        .header_gap(6.0)
        .header_padding(2.0, 6.0)
        .row_gap(2.0)
        .header(header_row);

    if let Some(proj) = scoped_project {
        sb = sb.header(
            row()
                .key("active-project-scope-chip")
                .w_full()
                .px(8.0)
                .py(4.0)
                .gap(6.0)
                .radius(k.radius.sm)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .center_y()
                .child(project_monogram_badge(&proj.title, 14.0, k))
                .child(
                    text(proj.title.clone())
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    IconButton::new(&ICON_CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .label("Show all projects")
                        .on_press(|s: &mut AppState| s.set_scoped_project(None))
                        .build(k)
                        .key("clear-project-scope"),
                ),
        );
    }

    // Scrollable main list for Pinned + Active threads (or search history / search results).
    // Bottom shelves (Working / Snoozed / Settled / Archived) stay docked sticky below the
    // scrollable list so they remain visible above the footer without scrolling to the bottom.
    let mut list_body = col()
        .key("sidebar-unified-list")
        .w_full()
        .px(6.0)
        .pb(6.0)
        .gap(2.0);

    let mut sticky_shelves: Option<El> = None;

    let now_secs = s.clock_now_secs();

    if show_recent_searches {
        list_body = list_body.child(render_search_history_view(s, k));
    } else if is_searching {
        #[derive(Clone, Copy)]
        enum SearchRowLoc {
            Thread(usize),
            Extra(usize),
            Elsewhere,
        }
        #[derive(Clone, Copy)]
        enum SearchVRow {
            SectionHeader {
                key: &'static str,
                label: &'static str,
                count: usize,
                settled: bool,
                divider: bool,
            },
            Result {
                id_idx: usize,
                loc: SearchRowLoc,
            },
        }
        struct CachedSearchList {
            query: String,
            scoped_project: Option<String>,
            filter: SearchStatusFilter,
            revs: (u64, u64, u64, u64),
            active_count: usize,
            settled_count: usize,
            ids: Rc<Vec<String>>,
            vrows: Rc<Vec<SearchVRow>>,
            project_titles: Rc<HashMap<String, String>>,
            key_ver: u64,
        }
        thread_local! {
            static SEARCH_LIST_CACHE: std::cell::RefCell<Option<CachedSearchList>> =
                const { std::cell::RefCell::new(None) };
        }
        let search_extras_hash = {
            let mut eh = FastHasher::new();
            s.thread_search_extra_threads.len().hash(&mut eh);
            for t in &s.thread_search_extra_threads {
                t.id.hash(&mut eh);
                t.updated_at.hash(&mut eh);
                t.is_settled().hash(&mut eh);
            }
            hash_unordered(
                s.thread_search_matches.len(),
                &s.thread_search_matches,
                &mut eh,
                |(id, m), mh| {
                    id.hash(mh);
                    m.quality.map(f64::to_bits).hash(mh);
                },
            );
            s.master_thread_id().hash(&mut eh);
            for o in s.other_servers.list() {
                s.persisted.master_threads.get(&o.id).hash(&mut eh);
            }
            s.selected_draft_was_listed.hash(&mut eh);
            s.draft_threads.len().hash(&mut eh);
            let mut draft_xor = 0u64;
            for id in &s.draft_threads {
                let mut dh = FastHasher::new();
                id.hash(&mut dh);
                s.thread_visible_in_sidebar(id).hash(&mut dh);
                draft_xor ^= dh.finish();
            }
            draft_xor.hash(&mut eh);
            eh.finish()
        };
        let query_trimmed = s.search.text.trim();
        let filter = s.search_status_filter;
        let revs = (
            s.threads.rev(),
            s.projects.rev(),
            s.other_servers.rev(),
            search_extras_hash,
        );
        let (active_count, settled_count, ids_rc, vrows_rc, project_titles, key_ver) =
            SEARCH_LIST_CACHE.with_borrow_mut(|slot| {
                if let Some(hit) = slot.as_ref()
                    && hit.revs == revs
                    && hit.query == query_trimmed
                    && hit.scoped_project == s.scoped_project_id
                    && hit.filter == filter
                {
                    return (
                        hit.active_count,
                        hit.settled_count,
                        Rc::clone(&hit.ids),
                        Rc::clone(&hit.vrows),
                        Rc::clone(&hit.project_titles),
                        hit.key_ver,
                    );
                }
                let (mut active_ids, settled_ids) = s.sidebar_search_partitioned_ids();
                let active_count = active_ids.len();
                let settled_count = settled_ids.len();
                let match_ids = match filter {
                    SearchStatusFilter::All => {
                        active_ids.extend(settled_ids);
                        active_ids
                    }
                    SearchStatusFilter::Active => active_ids,
                    SearchStatusFilter::Settled => settled_ids,
                };
                let mut key_ver_h = FastHasher::new();
                filter.hash(&mut key_ver_h);
                active_count.hash(&mut key_ver_h);
                settled_count.hash(&mut key_ver_h);
                let mut result_slot: HashMap<&str, usize> = HashMap::with_capacity(match_ids.len());
                for (idx, id) in match_ids.iter().enumerate() {
                    id.hash(&mut key_ver_h);
                    result_slot.insert(id.as_str(), idx);
                }
                let key_ver = key_ver_h.finish();
                let count = match_ids.len();
                let mut locs = vec![SearchRowLoc::Elsewhere; count];
                for (i, t) in s.threads.iter().enumerate() {
                    if let Some(&slot_idx) = result_slot.get(t.id.as_str()) {
                        locs[slot_idx] = SearchRowLoc::Thread(i);
                    }
                }
                for (i, t) in s.thread_search_extra_threads.iter().enumerate() {
                    if let Some(&slot_idx) = result_slot.get(t.id.as_str())
                        && matches!(locs[slot_idx], SearchRowLoc::Elsewhere)
                    {
                        locs[slot_idx] = SearchRowLoc::Extra(i);
                    }
                }
                let mut vrows = Vec::with_capacity(count + 2);
                match filter {
                    SearchStatusFilter::All => {
                        if active_count > 0 {
                            vrows.push(SearchVRow::SectionHeader {
                                key: "search-section-active",
                                label: "Active",
                                count: active_count,
                                settled: false,
                                divider: false,
                            });
                            for (id_idx, &loc) in locs[..active_count].iter().enumerate() {
                                vrows.push(SearchVRow::Result { id_idx, loc });
                            }
                        }
                        if settled_count > 0 {
                            vrows.push(SearchVRow::SectionHeader {
                                key: "search-section-settled",
                                label: "Settled",
                                count: settled_count,
                                settled: true,
                                divider: active_count > 0,
                            });
                            for (offset, &loc) in locs[active_count..].iter().enumerate() {
                                vrows.push(SearchVRow::Result {
                                    id_idx: active_count + offset,
                                    loc,
                                });
                            }
                        }
                    }
                    SearchStatusFilter::Active | SearchStatusFilter::Settled => {
                        for (id_idx, &loc) in locs.iter().enumerate() {
                            vrows.push(SearchVRow::Result { id_idx, loc });
                        }
                    }
                }
                let project_titles: Rc<HashMap<String, String>> = Rc::new(
                    s.projects
                        .iter()
                        .map(|p| (p.id.clone(), p.title.clone()))
                        .collect(),
                );
                let ids_rc = Rc::new(match_ids);
                let vrows_rc = Rc::new(vrows);
                *slot = Some(CachedSearchList {
                    query: query_trimmed.to_owned(),
                    scoped_project: s.scoped_project_id.clone(),
                    filter,
                    revs,
                    active_count,
                    settled_count,
                    ids: Rc::clone(&ids_rc),
                    vrows: Rc::clone(&vrows_rc),
                    project_titles: Rc::clone(&project_titles),
                    key_ver,
                });
                (active_count, settled_count, ids_rc, vrows_rc, project_titles, key_ver)
            });
        let total_matches = active_count + settled_count;
        let results = ids_rc.as_slice();
        let search_pending = s.is_sidebar_thread_search_pending();
        if search_pending || total_matches > 0 {
            if search_pending {
                let status = row()
                    .key("sidebar-search-pending")
                    .w_full()
                    .px(8.0)
                    .py(2.0)
                    .gap(6.0)
                    .center_y()
                    .child(loading_spinner(11.5, c.text_muted))
                    .child(
                        text("Searching messages…")
                            .grow(1.0)
                            .shrink()
                            .truncate()
                            .font(k.ty.small_medium)
                            .color(c.text_muted),
                    );
                sb = sb.header(status);
            } else {
                let filter_pill = |key: &'static str,
                                   label: &'static str,
                                   count: usize,
                                   target: SearchStatusFilter| {
                    let active = filter == target;
                    row()
                        .key(key)
                        .role("button")
                        .label(format!("Show {label} search results ({count})"))
                        .a11y_selected(active)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .h(22.0)
                        .px(6.0)
                        .gap(4.0)
                        .radius(6.0)
                        .center()
                        .cursor(Cursor::Pointer)
                        .fill(if active { c.layer_02 } else { Color::TRANSPARENT })
                        .hover_fill(if active { c.layer_02 } else { c.layer_02.alpha(0.5) })
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.set_search_status_filter(target);
                            tx.scroll_to_y("lab-sidebar-body", 0.0);
                        })
                        .child(
                            text(label)
                                .font(if active { k.ty.small_medium } else { k.ty.small })
                                .color(if active { c.text_strong } else { c.text_muted })
                                .truncate(),
                        )
                        .child(
                            num(
                                count.to_string(),
                                k.ty.small,
                                if active { c.text_muted } else { c.text_faint },
                            )
                            .shrink_by(0.0),
                        )
                };
                let bar = row()
                    .key("search-summary")
                    .w_full()
                    .px(2.0)
                    .py(2.0)
                    .gap(2.0)
                    .radius(8.0)
                    .fill(c.layer_01)
                    .border(1.0, c.border_weak)
                    .center_y()
                    .child(filter_pill(
                        "search-filter-all",
                        "All",
                        total_matches,
                        SearchStatusFilter::All,
                    ))
                    .child(filter_pill(
                        "search-filter-active",
                        "Active",
                        active_count,
                        SearchStatusFilter::Active,
                    ))
                    .child(filter_pill(
                        "search-filter-settled",
                        "Settled",
                        settled_count,
                        SearchStatusFilter::Settled,
                    ));
                sb = sb.header(bar);
            }
        }
        if let Some(error) = s.thread_search_error.as_deref() {
            list_body = list_body.child(render_search_error(error, k));
        }
        if results.is_empty() && !search_pending {
            if total_matches > 0 {
                let empty_label = match filter {
                    SearchStatusFilter::Active => "No active matches",
                    SearchStatusFilter::Settled => "No settled matches",
                    SearchStatusFilter::All => "No matching threads",
                };
                list_body = list_body.child(
                    col()
                        .w_full()
                        .px(10.0)
                        .py(16.0)
                        .gap(8.0)
                        .child(
                            text(empty_label)
                                .font(k.ty.small_medium)
                                .color(c.text_muted),
                        )
                        .child(
                            Button::new(format!("Show all ({total_matches})"))
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Neutral)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    s.set_search_status_filter(SearchStatusFilter::All);
                                    tx.scroll_to_y("lab-sidebar-body", 0.0);
                                })
                                .build(k)
                                .key("search-filter-reset"),
                        ),
                );
            } else {
                // Without the messages searched, all that is known is that no title matches.
                let (title, hint) = if s.thread_search_error.is_some() {
                    ("No matching titles", "Threads that only mention it in a message aren’t listed.")
                } else {
                    (
                        "No matching threads",
                        "Try a different search or press Esc to return to your threads.",
                    )
                };
                list_body = list_body.child(
                    col()
                        .w_full()
                        .px(10.0)
                        .py(16.0)
                        .gap(6.0)
                        .child(
                            text(title)
                                .font(k.ty.small_medium)
                                .color(c.text_muted),
                        )
                        .child(
                            text(hint)
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .wrap(),
                        ),
                );
            }
        } else {
            let cursor = s.search.focused.then(|| s.search_result_index(results));
            let row_count = vrows_rc.len();
            let ids_key = Rc::clone(&ids_rc);
            let ids_build = Rc::clone(&ids_rc);
            let vrows_key = Rc::clone(&vrows_rc);
            let vrows_build = Rc::clone(&vrows_rc);
            let k_cloned = crate::ui::custom::base_kit_rc(k);
            let search_vlist = col()
                .key("sidebar-search-vlist")
                .w_full()
                .gap(2.0)
                .growth(GrowthSpec {
                    spring: Spring::NONE,
                    edge: rune::edge::NO_MASK,
                })
                .virtual_overscan(0.75, 0.35)
                .virtual_fill(rune::VirtualFill::Lazy)
                .virtual_rows_version(key_ver)
                .virtual_rows(
                    row_count,
                    48.0,
                    move |_st: &AppState, i| match vrows_key[i] {
                        SearchVRow::SectionHeader { key, .. } => Cow::Borrowed(key),
                        SearchVRow::Result { id_idx, .. } => {
                            Cow::Owned(format!("search-result/{}", ids_key[id_idx]))
                        }
                    },
                    move |st: &AppState, i| match vrows_build[i] {
                        SearchVRow::SectionHeader {
                            key,
                            label,
                            count,
                            settled,
                            divider,
                        } => {
                            let c = &k_cloned.c;
                            let mut hdr_row = row()
                                .w_full()
                                .px(8.0)
                                .pt(if divider { 6.0 } else { 4.0 })
                                .pb(2.0)
                                .gap(5.0)
                                .center_y();
                            if settled {
                                hdr_row = hdr_row
                                    .child(icon(&ICON_CHECK_CIRCLE, 11.0).color(c.text_faint));
                            } else {
                                hdr_row = hdr_row.child(status_dot(c.success.fg));
                            }
                            hdr_row = hdr_row
                                .child(
                                    text(label)
                                        .font(meta_medium_font(&k_cloned))
                                        .color(if settled { c.text_faint } else { c.text_muted }),
                                )
                                .child(num(count.to_string(), meta_font(&k_cloned), c.text_faint));
                            let header_el = if divider {
                                col()
                                    .key(key)
                                    .w_full()
                                    .pt(4.0)
                                    .child(h_hairline(&k_cloned).key("search-section-div"))
                                    .child(hdr_row)
                            } else {
                                hdr_row.key(key)
                            };
                            list_row("sidebar-search-vlist", key, header_el)
                        }
                        SearchVRow::Result { id_idx, loc } => {
                            let tid = &ids_build[id_idx];
                            let thr = match loc {
                                SearchRowLoc::Thread(idx) => st
                                    .threads
                                    .get(idx)
                                    .filter(|t| &t.id == tid)
                                    .or_else(|| st.threads.iter().find(|t| &t.id == tid)),
                                SearchRowLoc::Extra(idx) => st
                                    .thread_search_extra_threads
                                    .get(idx)
                                    .filter(|t| &t.id == tid)
                                    .or_else(|| {
                                        st.thread_search_extra_threads
                                            .iter()
                                            .find(|t| &t.id == tid)
                                    }),
                                SearchRowLoc::Elsewhere => None,
                            };
                            let Some(thr) = thr else {
                                let found = st.other_servers.find_thread(tid);
                                let found =
                                    found.and_then(|(o, _)| st.thread_elsewhere(&o.id, tid));
                                let Some(found) = found else { return el() };
                                let lit = cursor == Some(id_idx);
                                let row = elsewhere_search_row(st, &found, lit, now_secs, &k_cloned);
                                return list_row(
                                    "sidebar-search-vlist",
                                    &format!("search-result/{tid}"),
                                    row,
                                );
                            };
                            let m = st.thread_search_matches.get(tid);
                            let proj_hint = project_titles.get(&thr.project_id).map(String::as_str);
                            let row = render_search_result_row(
                                st,
                                thr,
                                m,
                                proj_hint,
                                cursor == Some(id_idx),
                                now_secs,
                                &k_cloned,
                            );
                            list_row("sidebar-search-vlist", &format!("search-result/{tid}"), row)
                        }
                    },
                );
            list_body = list_body.child(search_vlist);
        }
    } else {
        let cards = CardLayout { width, now_secs };
        let show_project_name = scoped_project.is_none();
        let cached = cached_lab_sidebar(s, data_hash, show_project_name);
        let index = Rc::clone(&cached.index);
        let working = &cached.working;
        let snoozed = &cached.snoozed;
        let settled = &cached.settled;
        let archived = &cached.archived;

        if !cached.flat_entries.is_empty() {
            let key_ver = cached.key_ver;
            let est_ver = if !index.has_any_side_chats() && s.sidebar_snooze_menu_thread.is_none() {
                cached.base_est_ver
            } else {
                let mut est_ver_h = FastHasher::new();
                for entry in cached.flat_entries.iter() {
                    estimate_lab_virtual_entry_height(s, entry, &index)
                        .to_bits()
                        .hash(&mut est_ver_h);
                }
                est_ver_h.finish()
            };
            let count = cached.flat_entries.len();
            let entries_key = Rc::clone(&cached.flat_entries);
            let entries_est = Rc::clone(&cached.flat_entries);
            let entries_build = Rc::clone(&cached.flat_entries);
            let index_est = Rc::clone(&index);
            let index_rows = Rc::clone(&index);
            let k_cloned = crate::ui::custom::base_kit_rc(k);
            // Always virtualize with uniform flat rows, tight per-row estimates, and
            // `Spring::NONE` + `NO_MASK` growth so settling/clicking a row never swaps subtrees,
            // ghosts rows over one another, or jumps `lab-sidebar-body` scroll position.
            let active_vlist = col()
                .key("sidebar-active-vlist")
                .w_full()
                .gap(0.0)
                .growth(GrowthSpec {
                    spring: Spring::NONE,
                    edge: rune::edge::NO_MASK,
                })
                .scroll_anchor_off_top()
                .virtual_overscan(0.75, 0.35)
                .virtual_fill(rune::VirtualFill::Lazy)
                .virtual_rows_version(key_ver)
                .virtual_row_estimates_version(est_ver)
                .virtual_row_estimates(move |st: &AppState, i| {
                    estimate_lab_virtual_entry_height(st, &entries_est[i], &index_est)
                })
                .virtual_rows(
                    count,
                    54.0,
                    move |_st: &AppState, i| entries_key[i].key(),
                    move |st: &AppState, i| {
                        let entry = &entries_build[i];
                        let row = lab_entry_row(st, entry, &index_rows, cards, &k_cloned);
                        list_row("sidebar-active-vlist", &entry.key(), row)
                    },
                );
            list_body = list_body.child(active_vlist);

        } else if working.is_empty() {
            let elsewhere = [
                (snoozed.len(), "snoozed"),
                (settled.len(), "settled"),
                (archived.len(), "archived"),
            ];
            let empty_title = match (scoped_project.is_some(), elsewhere.iter().any(|(n, _)| *n > 0)) {
                (true, true) => "No active threads in project",
                (true, false) => "No threads in this project yet",
                (false, _) => "No active threads",
            };
            let mut empty_box = col()
                .w_full()
                .px(10.0)
                .py(16.0)
                .gap(6.0)
                .child(text(empty_title).font(k.ty.small_medium).color(c.text_muted))
                .child(
                    text(match scoped_project {
                        Some(_) => scoped_empty_hint(&elsewhere),
                        None => empty_thread_hint(s).to_owned(),
                    })
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap(),
                );
            if scoped_project.is_some() {
                empty_box = empty_box.child(
                    row().child(
                        Button::new("Show all projects")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut AppState| s.set_scoped_project(None))
                            .build(k)
                            .key("empty-show-all-projects"),
                    ),
                );
            }
            list_body = list_body.child(empty_box);
        }

        // Sticky bottom shelves docked above the sidebar footer: every shelf header (`Working`,
        // `Snoozed`, `Settled`, `Archived`) stays permanently pinned and never scrolls out of view,
        // while only each expanded shelf's item list scrolls inside its own bounded viewport.
        let total_working_count = working.len();
        let unloaded_settled = s.unloaded_older_settled_count();
        let total_settled = settled.len() + unloaded_settled;
        let has_any_shelf = total_working_count > 0
            || !snoozed.is_empty()
            || total_settled > 0
            || !archived.is_empty();

        if has_any_shelf {
            let settled_visible = settled.len().min(s.settled_visible_limit);
            let settled_more = settled.len() > settled_visible
                || unloaded_settled > 0
                || s.older_settled_loading
                || s.older_settled_error.is_some();
            let open_h = |open: bool, n: usize, row_h: f32| {
                if open { n as f32 * row_h } else { 0.0 }
            };
            let wanted = [
                open_h(s.working_shelf_open, working.len(), WORKING_ROW_H),
                open_h(s.snoozed_shelf_open, snoozed.len(), SLIM_ROW_H),
                open_h(s.settled_shelf_open, settled_visible, SLIM_ROW_H)
                    + open_h(s.settled_shelf_open && settled_more, 1, SLIM_ROW_H),
                open_h(s.archived_shelf_open, archived.len(), SLIM_ROW_H),
            ];
            let headers = [
                !working.is_empty(),
                !snoozed.is_empty(),
                total_settled > 0,
                !archived.is_empty(),
            ]
            .into_iter()
            .filter(|&shown| shown)
            .count() as f32;
            let kept_working_row = !s.working_shelf_open
                && s.selected_thread
                    .as_deref()
                    .is_some_and(|id| working.iter().any(|row| row.is_here(id)));
            let room = win_h
                - SIDEBAR_CHROME_H
                - MIN_THREAD_LIST_H
                - headers * (SHELF_HEADER_H + 1.0)
                - if kept_working_row { WORKING_ROW_H } else { 0.0 };
            let shelf_mins = [
                WORKING_ROW_H + (WORKING_ROW_H * 0.35).round(),
                MIN_SHELF_H,
                MIN_SHELF_H,
                MIN_SHELF_H,
            ];
            let [working_h, snoozed_h, settled_h, archived_h] =
                shelf_heights(room.min(MAX_SHELVES_H), &wanted, &shelf_mins)
                    .try_into()
                    .unwrap_or(wanted);

            let bounded_shelf_list = |area_key: &'static str,
                                      scroll_key: &'static str,
                                      natural_h: f32,
                                      max_h: f32,
                                      row_h: f32,
                                      list: El|
             -> El {
                if natural_h > max_h {
                    let cut_h = shelf_cut_height(natural_h, max_h, row_h);
                    let viewport = list
                        .key(scroll_key)
                        .w_full()
                        .h(cut_h)
                        .min_h(0.0)
                        .scroll(ScrollSpec {
                            stick_bottom: false,
                        })
                        .scroll_edge_fade(SCROLL_FADE);
                    rune_kit::scroll_bar(k, area_key, scroll_key, viewport)
                        .w_full()
                        .h(cut_h)
                        .shrink_by(0.0)
                } else {
                    list.key(scroll_key).w_full().shrink_by(0.0)
                }
            };

            let mut shelf_rows = col()
                .key("sidebar-sticky-shelves")
                .w_full()
                .px(6.0)
                .pt(2.0)
                .pb(4.0);

            if total_working_count > 0 {
                let mut working_hdr = lab_shelf_header(
                    "shelf-working",
                    "Working",
                    Some(total_working_count),
                    s.working_shelf_open,
                    AppState::toggle_working_shelf,
                    k,
                );
                working_hdr = working_hdr
                    .child(el().grow(1.0))
                    .child(status_dot(c.text_accent));
                shelf_rows =
                    shelf_rows.child(h_hairline(k).key("shelf-working-div")).child(working_hdr);

                if s.working_shelf_open {
                    let mut working_list = col().gap(2.0);
                    for row in working {
                        let item = match row {
                            CachedShelfRow::Here(id) => index.thread(s, id).map(|thr| {
                                lab_thread_card(
                                    s,
                                    thr,
                                    show_project_name,
                                    false,
                                    &index,
                                    cards,
                                    k,
                                )
                            }),
                            CachedShelfRow::Archived(id) => index.archived_thread(s, id).map(|thr| {
                                lab_thread_card(
                                    s,
                                    thr,
                                    show_project_name,
                                    false,
                                    &index,
                                    cards,
                                    k,
                                )
                            }),
                            CachedShelfRow::Elsewhere { server_id, thread_id } => s
                                .thread_elsewhere(server_id, thread_id)
                                .map(|it| elsewhere_card(s, &it, cards, k)),
                        };
                        if let Some(el) = item {
                            working_list = working_list.child(el);
                        }
                    }
                    shelf_rows = shelf_rows.child(bounded_shelf_list(
                        "shelf-working-area",
                        "shelf-working-list",
                        wanted[0],
                        working_h,
                        WORKING_ROW_H,
                        working_list,
                    ));
                } else if kept_working_row
                    && let Some(sel_id) = s.selected_thread.as_deref()
                    && let Some(sel_thr) = index.thread(s, sel_id)
                {
                    shelf_rows = shelf_rows.child(lab_thread_card(
                        s,
                        sel_thr,
                        show_project_name,
                        false,
                        &index,
                        cards,
                        k,
                    ));
                }
            }

            let slim_shelf = |mut target: El,
                              keys: (&'static str, &'static str, &'static str),
                              label: &'static str,
                              total: usize,
                              visible: &[CachedShelfRow],
                              open: bool,
                              on_toggle: fn(&mut AppState),
                              heights: (f32, f32),
                              extra: Option<El>| {
                if total == 0 {
                    return target;
                }
                target = target
                    .child(h_hairline(k).key(format!("{}-div", keys.0)))
                    .child(lab_shelf_header(
                    keys.0,
                    label,
                    Some(total),
                    open,
                    on_toggle,
                    k,
                ));
                if open {
                    let mut list = col().gap(2.0);
                    for row in visible {
                        let item = match row {
                            CachedShelfRow::Here(id) => index
                                .thread(s, id)
                                .map(|thr| lab_slim_row(s, thr, false, true, &index, now_secs, k)),
                            CachedShelfRow::Archived(id) => index
                                .archived_thread(s, id)
                                .map(|thr| lab_slim_row(s, thr, false, true, &index, now_secs, k)),
                            CachedShelfRow::Elsewhere { server_id, thread_id } => s
                                .thread_elsewhere(server_id, thread_id)
                                .map(|it| elsewhere_slim_row(s, &it, now_secs, k)),
                        };
                        if let Some(el) = item {
                            list = list.child(el);
                        }
                    }
                    list = list.children(extra);
                    target = target.child(bounded_shelf_list(
                        keys.1, keys.2, heights.0, heights.1, SLIM_ROW_H, list,
                    ));
                }
                target
            };

            shelf_rows = slim_shelf(
                shelf_rows,
                ("shelf-snoozed", "shelf-snoozed-area", "shelf-snoozed-list"),
                "Snoozed",
                snoozed.len(),
                snoozed,
                s.snoozed_shelf_open,
                AppState::toggle_snoozed_shelf,
                (wanted[1], snoozed_h),
                None,
            );

            let settled_more_btn = settled_more.then(|| {
                let remaining = total_settled.saturating_sub(settled_visible).min(25);
                let label = if s.older_settled_loading {
                    "Loading older settled…".to_owned()
                } else if s.older_settled_error.is_some() {
                    "Retry loading older settled".to_owned()
                } else if remaining > 0 {
                    format!("Show {remaining} more")
                } else {
                    "Show more".to_owned()
                };
                row()
                    .key("settled-show-more")
                    .role("button")
                    .label("Show more settled threads")
                    .tab_stop(k)
                    .cursor(if s.older_settled_loading {
                        Cursor::Default
                    } else {
                        Cursor::Pointer
                    })
                    .hover_fill(c.layer_02)
                    .w_full()
                    .h(28.0)
                    .shrink_by(0.0)
                    .px(10.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .on_press(|s: &mut AppState| s.show_more_settled())
                    .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.text_faint))
                    .child(text(label).font(k.ty.small).color(c.text_muted))
            });
            shelf_rows = slim_shelf(
                shelf_rows,
                ("shelf-settled", "shelf-settled-area", "shelf-settled-list"),
                "Settled",
                total_settled,
                &settled[..settled_visible],
                s.settled_shelf_open,
                AppState::toggle_settled_shelf,
                (wanted[2], settled_h),
                settled_more_btn,
            );

            shelf_rows = slim_shelf(
                shelf_rows,
                ("shelf-archived", "shelf-archived-area", "shelf-archived-list"),
                "Archived",
                archived.len(),
                archived,
                s.archived_shelf_open,
                AppState::toggle_archived_shelf,
                (wanted[3], archived_h),
                None,
            );

            sticky_shelves = Some(
                col()
                    .key("sidebar-sticky-shelves-wrap")
                    .w_full()
                    .shrink_by(0.0)
                    .child(shelf_rows),
            );
        }
    }

    let dragging_grouped = s
        .sidebar_dragging_thread
        .as_ref()
        .is_some_and(SidebarThreadDrag::is_grouped_thread);
    let ungroup_hovered = s.sidebar_drag_target == Some(SidebarDropTarget::Ungroup);

    let scroll_viewport = col()
        .key("lab-sidebar-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .accepts_payload(|s: &AppState, p| {
            s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
        })
        .on_payload_hover(|s: &mut AppState, hover, _| {
            let Some(drag) = hover.downcast_ref::<SidebarThreadDrag>() else {
                return;
            };
            let fallback = if drag.is_grouped_thread() {
                SidebarDropTarget::Ungroup
            } else {
                SidebarDropTarget::SectionBoundary {
                    section: drag.source_section(),
                    at_start: false,
                }
            };
            if hover.over() {
                s.set_sidebar_drag_target(Some(fallback));
            } else if s.sidebar_drag_target.as_ref() == Some(&fallback) {
                s.set_sidebar_drag_target(None);
            }
        })
        .on_payload_drop_as(|s: &mut AppState, drag: &SidebarThreadDrag, _, tx| {
            let target = if drag.is_grouped_thread() {
                SidebarDropTarget::Ungroup
            } else {
                SidebarDropTarget::SectionBoundary {
                    section: drag.source_section(),
                    at_start: false,
                }
            };
            s.drop_sidebar_drag(drag, target);
            s.blur_for_sidebar_action(tx);
        })
        .child(list_body);

    let scroll_area =
        rune_kit::scroll_bar(k, "lab-sidebar-scroll-area", "lab-sidebar-body", scroll_viewport)
            .key("lab-sidebar-scroll-wrap")
            .w_full()
            .grow(1.0)
            .min_h(0.0);

    let mut scroll_stage = col()
        .key("lab-sidebar-scroll-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_area);
    if dragging_grouped {
        let ungroup_bar = col()
            .key("sidebar-ungroup-drop-zone")
            .pin(Some(8.0), None, Some(8.0), Some(6.0))
            .accepts_payload(|s: &AppState, p| {
                s.can("orchestration:operate")
                    && p.downcast_ref::<SidebarThreadDrag>()
                        .is_some_and(SidebarThreadDrag::is_grouped_thread)
            })
            .on_payload_hover(|s: &mut AppState, hover, _| {
                if hover.over() {
                    s.set_sidebar_drag_target(Some(SidebarDropTarget::Ungroup));
                } else if s.sidebar_drag_target == Some(SidebarDropTarget::Ungroup) {
                    s.set_sidebar_drag_target(None);
                }
            })
            .on_payload_drop_as(|s: &mut AppState, drag: &SidebarThreadDrag, _, tx| {
                s.drop_sidebar_drag(drag, SidebarDropTarget::Ungroup);
                s.blur_for_sidebar_action(tx);
            })
            .child(crate::ui::theme::elevate_floating(
                row()
                    .w_full()
                    .h(30.0)
                    .px(10.0)
                    .gap(6.0)
                    .radius(8.0)
                    .center()
                    .fill(if ungroup_hovered {
                        c.bg_accent.alpha(0.22)
                    } else {
                        c.surface_float.alpha(0.96)
                    })
                    .border(
                        if ungroup_hovered { 1.5 } else { 1.0 },
                        if ungroup_hovered {
                            c.bg_accent.alpha(0.95)
                        } else {
                            c.border_strong.alpha(0.85)
                        },
                    )
                    .child(icon(&ICON_CLOSE, 11.5).color(if ungroup_hovered {
                        c.text_accent
                    } else {
                        c.text_muted
                    }))
                    .child(
                        text("Drop here to remove from group")
                            .font(k.ty.small_medium)
                            .color(if ungroup_hovered {
                                c.text_accent
                            } else {
                                c.text_base
                            })
                            .truncate(),
                    ),
                k,
            ));
        scroll_stage = scroll_stage.child(ungroup_bar);
    }
    let mut body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_stage);
    if let Some(shelves) = sticky_shelves {
        body = body.child(shelves);
    }

    sb = sb.body(body);

    sb.build(k)
}

pub(super) fn build_boring_sidebar(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");

    let index = s.sidebar_index();
    let SidebarFolders { folders: project_entries, other: orphan_threads } = s.sidebar_folders();
    let filtering = !s.search.text.trim().is_empty();
    // Follow the actual section and filter order, including archived and orphan threads.
    let mut results = Vec::new();
    if filtering {
        results.extend(
            project_entries
                .iter()
                .flat_map(|(_, rows)| rows)
                .chain(&orphan_threads)
                .map(|thread| thread.id.clone()),
        );
        let others = s.folders_elsewhere();
        results.extend(others.iter().flat_map(|(_, _, rows)| rows).map(|it| it.thread.id.clone()));
    }
    let cursor = match &s.search_cursor {
        Some(SearchCursor::Thread(id)) => results.iter().position(|tid| tid == id).unwrap_or(0),
        _ => 0,
    };
    let selected = if filtering && s.search.focused {
        results.get(cursor).cloned()
    } else if s.on_threads_page() {
        s.selected_thread.clone()
    } else {
        None
    };

    let mut search_bar = row()
        .w_full()
        .h(CONTROL_H_MD)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.md)
        .center_y()
        .fill(c.layer_01)
        .border(
            1.0,
            if s.search.focused {
                c.border_focus
            } else {
                c.border_weak
            },
        )
        .child(icon(&ICON_SEARCH, 13.0).color(c.text_faint))
        .child(
            TextInput::new(&s.search)
                .plain()
                .placeholder("Filter threads…")
                .width(None)
                .on_edit(|s: &mut AppState| &mut s.search)
                .on_change(|s: &mut AppState, _| s.search_cursor = None)
                .on_key_preview(move |s: &mut AppState, ev, tx| {
                    let delta = match ev.key {
                        rune::Key::Escape => return s.sidebar_search_key(&ev.key, tx),
                        rune::Key::Up => -1,
                        rune::Key::Down => 1,
                        rune::Key::Enter => 0,
                        _ => return false,
                    };
                    let next = step_selection(cursor, results.len(), delta);
                    let Some(id) = results.get(next) else {
                        return false;
                    };
                    if delta == 0 {
                        s.open_search_result(id.clone(), tx);
                    } else {
                        s.search_cursor = Some(SearchCursor::Thread(id.clone()));
                        tx.scroll_into_view(format!("thread/{id}"));
                    }
                    true
                })
                .build(k)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .key("thread-search"),
        );
    if !s.search.text.is_empty() {
        search_bar = search_bar.child(
            close_icon_btn(20.0, "Clear search", k)
                .key("search-clear-btn")
                .on_press(|s: &mut AppState| s.clear_sidebar_search()),
        );
    }

    let mut quick_actions = col().w_full().gap(1.0);
    if can_operate {
        quick_actions = quick_actions.child(
            SidebarRow::new("New thread")
                .icon(&ICON_PLUS)
                .height(30.0)
                .on_select(|s: &mut AppState, tx: &mut Tx| {
                    s.start_new_draft_thread();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .key("new-thread-btn"),
        );
    }
    quick_actions = quick_actions.child(
        SidebarRow::new("Commands")
            .icon(&ICON_SEARCH)
            .detail("⌘K")
            .height(30.0)
            .on_select(|s: &mut AppState, _| s.open_modal(ActiveModal::CommandPalette))
            .build(k)
            .key("palette-btn"),
    );

    let mut sb = Sidebar::new()
        .label("Threads")
        .inset(0.0)
        .header_gap(6.0)
        .header_padding(0.0, 8.0)
        .row_gap(2.0)
        .header(quick_actions)
        .header(search_bar)
        .header(boring_filter_pills(s, k));

    let mut total_shown = 0usize;
    for (project, threads) in project_entries {
        let count = threads.len();
        if count == 0 && !s.search.text.trim().is_empty() {
            continue;
        }
        total_shown += count;
        let pid = project.id.clone();
        let collapsed = !filtering && s.collapsed_projects.contains(&project.id);
        let rows: Vec<El> = if collapsed {
            Vec::new()
        } else {
            threads
                .into_iter()
                .map(|thr| boring_thread_row(s, thr, selected.as_ref() == Some(&thr.id), &index, k))
                .collect()
        };
        let draft_project = pid.clone();
        let new_in_proj = icon_tooltip(
            IconButton::new(&ICON_PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!can_operate)
                .label(format!("New thread in {}", project.title))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.start_new_draft_thread_for_project(Some(draft_project.clone()), false);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k),
            format!("new-in-{}", project.id),
            format!("New thread in {}", project.title),
            None,
            Placement::Bottom,
        );

        let section = SidebarSection::new(project.title.clone())
            .count(count)
            .collapsed(collapsed)
            .action(new_in_proj)
            .on_toggle(move |s: &mut AppState, _| s.toggle_project_collapsed(&pid))
            .rows(rows);
        sb = sb.section(section);
    }

    if !orphan_threads.is_empty() {
        let count = orphan_threads.len();
        total_shown += count;
        let collapsed = !filtering && s.collapsed_projects.contains("__other__");
        let rows: Vec<El> = if collapsed {
            Vec::new()
        } else {
            orphan_threads
                .into_iter()
                .map(|thr| boring_thread_row(s, thr, selected.as_ref() == Some(&thr.id), &index, k))
                .collect()
        };
        let section = SidebarSection::new("Other")
            .count(count)
            .collapsed(collapsed)
            .on_toggle(|s: &mut AppState, _| s.toggle_project_collapsed("__other__"))
            .rows(rows);
        sb = sb.section(section);
    }

    for (count, section) in elsewhere_sections(s, selected.as_deref(), k) {
        total_shown += count;
        sb = sb.section(section);
    }

    if total_shown == 0 {
        let has_query = !s.search.text.trim().is_empty();
        let empty_title = if has_query {
            "No matching threads"
        } else {
            match s.thread_filter {
                ThreadFilter::Active => "No active threads",
                ThreadFilter::Settled => "No settled threads",
                ThreadFilter::Archived => "No archived threads",
            }
        };
        sb = sb.child(
            col()
                .w_full()
                .px(12.0)
                .py(18.0)
                .gap(4.0)
                .child(text(empty_title).font(k.ty.ui_medium).color(c.text_muted))
                .child(
                    text(if has_query {
                        "Clear the filter to see all threads."
                    } else if s.thread_filter != ThreadFilter::Active {
                        "Switch to Active to see current threads."
                    } else {
                        empty_thread_hint(s)
                    })
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
                ),
        );
    }

    sb.build(k)
}

/// Whether a thread of another server shows elapsed seconds in the list.
fn elsewhere_shows_seconds(s: &AppState, now: i64) -> bool {
    let any_sub_min = s
        .working_timer_cache()
        .other
        .iter()
        .any(|e| e.start_secs.is_some_and(|start| (now - start) < 60));
    if !any_sub_min {
        return false;
    }
    let ticks = |t: &ThreadShell| is_working_sub_minute(t, now);
    let others = s.threads_elsewhere();
    let shown = [
        (true, &others.pinned),
        (true, &others.active),
        (s.working_shelf_open, &others.working),
        (s.snoozed_shelf_open, &others.snoozed),
        (s.settled_shelf_open, &others.settled),
    ];
    shown.iter().any(|(open, rows)| *open && rows.iter().any(|it| ticks(it.thread)))
}

/// Only lab cards and open shelves show elapsed seconds. Search results and the
/// classic project list have their own, coarser timestamps.
fn sidebar_shows_seconds(s: &AppState, now: i64) -> bool {
    if !s.is_thread_list_visible()
        || s.boring_sidebar_enabled
        || !s.search.text.trim().is_empty()
        || s.search_history_open
        || (s.search.focused && !s.persisted.recent_searches.is_empty())
    {
        return false;
    }
    if elsewhere_shows_seconds(s, now) {
        return true;
    }
    let cache = s.working_timer_cache();
    let has_sub_min_local = cache
        .main
        .iter()
        .chain(cache.archived.iter())
        .any(|e| e.start_secs.is_some_and(|start| (now - start) < 60));
    if !has_sub_min_local {
        return false;
    }
    let asks = std::cell::OnceCell::new();
    let settled_visible = std::cell::OnceCell::new();
    let shown = |t: &ThreadShell, nested: bool| {
        if !t.is_listed()
            || !s.thread_visible_in_sidebar(&t.id)
            || s.scoped_project_id
                .as_ref()
                .is_some_and(|id| *id != t.project_id)
        {
            return false;
        }
        let asked = asks
            .get_or_init(|| s.child_asks())
            .contains_key(t.id.as_str());
        if !nested && (asked || t.needs_attention()) {
            return false;
        }
        if t.is_archived() || t.is_settled() {
            let open = if t.is_archived() {
                s.archived_shelf_open
            } else {
                s.settled_shelf_open
                    && settled_visible
                        .get_or_init(|| {
                            s.partition_lab_threads()
                                .settled
                                .into_iter()
                                .take(s.settled_visible_limit)
                                .map(|row| row.id.as_str())
                                .collect::<Vec<_>>()
                        })
                        .contains(&t.id.as_str())
            };
            return open
                && !nested
                && !t.is_snoozed()
                && s.sidebar_hovered_thread.as_ref() != Some(&t.id)
                && !s.is_snooze_strip_open(t);
        }
        if t.is_snoozed() {
            return false;
        }
        let selected = s.selected_thread.as_ref() == Some(&t.id);
        if !t.is_pinned()
            && s.working_shelf_enabled
            && t.is_working_or_waiting()
            && !asked
            && !t.needs_attention()
        {
            return !nested && (selected || s.working_shelf_open);
        }
        let section = if t.is_pinned() { "pinned" } else { "active" };
        selected
            || t.group.as_ref().is_none_or(|g| {
                g.id.is_empty() || !s.collapsed_groups.contains(&format!("{section}:{}", g.id))
            })
    };
    let check_entry = |t: &ThreadShell| {
        if t.deleted_at.is_some() || t.needs_attention() {
            return false;
        }
        if t.is_side_chat() {
            // Busy side chats stay listed even when their siblings are folded.
            t.parent_thread_id()
                .and_then(|id| s.thread_by_id(id))
                .is_some_and(|parent| {
                    shown(parent, true)
                        && (t.is_busy()
                            || !s.is_parent_side_chats_collapsed(&parent.id)
                            || s.active_right_panel_side_chat_id() == Some(t.id.as_str()))
                })
        } else {
            shown(t, false)
        }
    };
    cache.main.iter().any(|e| {
        e.start_secs.is_some_and(|start| (now - start) < 60)
            && s.threads.get(e.idx).is_some_and(check_entry)
    }) || cache.archived.iter().any(|e| {
        e.start_secs.is_some_and(|start| (now - start) < 60)
            && s.archived_threads.get(e.idx).is_some_and(check_entry)
    })
}

/// Hash of the thread/project/partition data that determines the lab sidebar index and
/// flattened row list (independent of hover, menus, open shelves, and wall-clock ticks).
fn sidebar_data_hash(s: &AppState) -> u64 {
    let mut h = FastHasher::new();
    s.boring_sidebar_enabled.hash(&mut h);
    s.scoped_project_id.hash(&mut h);
    s.other_servers.rev().hash(&mut h);
    s.working_shelf_enabled.hash(&mut h);
    s.active_right_panel_side_chat_id().hash(&mut h);
    s.thread_completed_unseen
        .cached_hash(1, |set| {
            let mut sh = FastHasher::new();
            hash_unordered(set.len(), set, &mut sh, |id, uh| id.hash(uh));
            sh.finish()
        })
        .hash(&mut h);
    s.observed_completed_at
        .cached_hash(1, |map| {
            let mut mh = FastHasher::new();
            hash_unordered(map.len(), map, &mut mh, |(id, ts), oh| {
                id.hash(oh);
                ts.hash(oh);
            });
            mh.finish()
        })
        .hash(&mut h);
    s.server_tracks_visits().hash(&mut h);
    for queued in s.persisted.queued_thread_changes.iter().filter(|q| q.change.is_about_reading()) {
        queued.command_id.hash(&mut h);
    }
    s.persisted
        .thread_last_visited_at
        .cached_hash(1, |map| {
            let mut mh = FastHasher::new();
            hash_unordered(map.len(), map, &mut mh, |(id, at), vh| {
                id.hash(vh);
                at.hash(vh);
            });
            mh.finish()
        })
        .hash(&mut h);

    s.projects
        .cached_hash(1, |projects| {
            let mut ph = FastHasher::new();
            projects.len().hash(&mut ph);
            for p in projects {
                p.id.hash(&mut ph);
                p.title.hash(&mut ph);
                p.pinned_at.is_some().hash(&mut ph);
                p.archived_at.is_some().hash(&mut ph);
                p.updated_at.hash(&mut ph);
            }
            ph.finish()
        })
        .hash(&mut h);

    s.threads
        .cached_hash(1, |threads| {
            let mut th = FastHasher::new();
            threads.len().hash(&mut th);
            for t in threads {
                hash_thread_shell_meta(t, &mut th);
            }
            th.finish()
        })
        .hash(&mut h);
    s.master_thread_id().hash(&mut h);
    for o in s.other_servers.list() {
        s.persisted.master_threads.get(&o.id).hash(&mut h);
    }
    s.selected_draft_was_listed.hash(&mut h);
    s.draft_threads.len().hash(&mut h);
    let mut draft_vis_xor = 0u64;
    for id in &s.draft_threads {
        let mut dh = FastHasher::new();
        id.hash(&mut dh);
        s.thread_visible_in_sidebar(id).hash(&mut dh);
        draft_vis_xor ^= dh.finish();
    }
    draft_vis_xor.hash(&mut h);
    s.archived_threads
        .cached_hash(1, |threads| {
            let mut th = FastHasher::new();
            threads.len().hash(&mut th);
            for t in threads {
                hash_thread_shell_meta(t, &mut th);
            }
            th.finish()
        })
        .hash(&mut h);
    s.snooze_wake_rev.hash(&mut h);
    h.finish()
}

pub(super) fn sidebar_memo_version_with_data(
    s: &AppState,
    data_hash: u64,
    width: f32,
    win_h: f32,
    k: &Kit,
) -> u64 {
    let mut h = FastHasher::new();
    data_hash.hash(&mut h);
    is_dark(k).hash(&mut h);
    width.to_bits().hash(&mut h);
    s.connection.is_live().hash(&mut h);
    if let Some(hp) = s.host_pressure.as_ref() {
        1u8.hash(&mut h);
        hp.hash_for_memo(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    s.can("orchestration:operate").hash(&mut h);
    s.can_organize_threads().hash(&mut h);
    s.search.hash(&mut h);
    s.search_cursor.hash(&mut h);
    s.search_status_filter.hash(&mut h);
    s.search_history_open.hash(&mut h);
    s.is_sidebar_thread_search_pending().hash(&mut h);
    s.thread_search_last_dispatched.hash(&mut h);
    s.thread_search_error.hash(&mut h);
    hash_unordered(
        s.thread_search_matches.len(),
        &s.thread_search_matches,
        &mut h,
        |(tid, m), mh| {
            tid.hash(mh);
            m.source.hash(mh);
            m.snippet.hash(mh);
            m.message_id.hash(mh);
            m.quality.map(f64::to_bits).hash(mh);
        },
    );
    s.thread_search_extra_threads.len().hash(&mut h);
    for thread in &s.thread_search_extra_threads {
        hash_thread_shell_meta(thread, &mut h);
    }
    s.project_scope_menu_open.hash(&mut h);
    s.pull_requests
        .cached_hash(1, |prs| {
            let mut ph = FastHasher::new();
            prs.len().hash(&mut ph);
            for pr in prs {
                pr.repository.hash(&mut ph);
                pr.number.hash(&mut ph);
                pr.state.hash(&mut ph);
                pr.is_draft.hash(&mut ph);
                pr.mergeability.hash(&mut ph);
                pr.rebase_required.hash(&mut ph);
            }
            ph.finish()
        })
        .hash(&mut h);
    s.master_feed.rev.hash(&mut h);
    s.active_pr_view
        .as_ref()
        .map(|v| {
            (
                v.key.as_str(),
                v.detail.as_ref().map(|d| (d.state.as_str(), d.is_draft)),
                v.fallback_state.as_deref(),
            )
        })
        .hash(&mut h);
    hash_unordered(
        s.cached_pr_views.len(),
        s.cached_pr_views.iter(),
        &mut h,
        |(k, v), ch| {
            k.hash(ch);
            v.detail
                .as_ref()
                .map(|d| (d.state.as_str(), d.is_draft))
                .hash(ch);
            v.fallback_state.as_deref().hash(ch);
        },
    );
    s.on_threads_page().hash(&mut h);
    s.selected_thread.hash(&mut h);
    s.sidebar_hovered_thread.hash(&mut h);
    s.sidebar_hovered_group.hash(&mut h);
    s.sidebar_dragging_thread.hash(&mut h);
    s.sidebar_drag_target.hash(&mut h);
    s.sidebar_snooze_menu_thread.hash(&mut h);
    s.sidebar_group_menu.hash(&mut h);
    s.sidebar_thread_menu.hash(&mut h);
    s.environment.label.hash(&mut h);
    s.persisted.saved_environments.len().hash(&mut h);
    s.pending_open_thread.as_ref().map(|p| (&p.server, &p.thread_id)).hash(&mut h);
    s.renaming_thread.hash(&mut h);
    if s.renaming_thread.is_some() {
        s.rename_input.hash(&mut h);
    }
    s.renaming_group.hash(&mut h);
    if s.renaming_group.is_some() {
        s.rename_group_input.hash(&mut h);
    }
    s.working_shelf_open.hash(&mut h);
    hash_unordered(
        s.expanded_side_chat_parents.len(),
        &s.expanded_side_chat_parents,
        &mut h,
        |p, eh| p.hash(eh),
    );
    hash_unordered(
        s.collapsed_side_chat_parents.len(),
        &s.collapsed_side_chat_parents,
        &mut h,
        |p, ch| p.hash(ch),
    );
    s.snoozed_shelf_open.hash(&mut h);
    s.settled_shelf_open.hash(&mut h);
    s.archived_shelf_open.hash(&mut h);
    // Open shelves are sized from the window.
    let shelf_open = s.working_shelf_open
        || s.snoozed_shelf_open
        || s.settled_shelf_open
        || s.archived_shelf_open;
    shelf_open.then_some(win_h.to_bits()).hash(&mut h);
    s.settled_visible_limit.hash(&mut h);
    s.unloaded_older_settled_count().hash(&mut h);
    s.older_settled_loading.hash(&mut h);
    s.older_settled_error.is_some().hash(&mut h);
    std::mem::discriminant(&s.thread_filter).hash(&mut h);
    s.persisted.recent_searches.hash(&mut h);
    hash_unordered(
        s.collapsed_groups.len(),
        &s.collapsed_groups,
        &mut h,
        |g, gh| g.hash(gh),
    );
    hash_unordered(
        s.collapsed_projects.len(),
        &s.collapsed_projects,
        &mut h,
        |p, ph| p.hash(ph),
    );

    let now_secs = s.clock_now_secs();
    if sidebar_shows_seconds(s, now_secs) {
        now_secs.hash(&mut h);
    } else {
        (now_secs / 60).hash(&mut h);
        // Hash per-thread elapsed minutes so "Working 1m" -> "Working 2m" flips at `start + 60k`
        // rather than lagging up to 59s behind the wall-clock minute boundary.
        let mut elapsed_xor = 0u64;
        let cache = s.working_timer_cache();
        for entry in &cache.main {
            if let Some(start) = entry.start_secs
                && let Some(t) = s.threads.get(entry.idx)
            {
                let mut eh = FastHasher::new();
                t.id.hash(&mut eh);
                ((now_secs - start).max(0) / 60).hash(&mut eh);
                elapsed_xor ^= eh.finish();
            }
        }
        for entry in &cache.archived {
            if let Some(start) = entry.start_secs
                && let Some(t) = s.archived_threads.get(entry.idx)
            {
                let mut eh = FastHasher::new();
                t.id.hash(&mut eh);
                ((now_secs - start).max(0) / 60).hash(&mut eh);
                elapsed_xor ^= eh.finish();
            }
        }
        for entry in &cache.other {
            if let Some(start) = entry.start_secs {
                let mut eh = FastHasher::new();
                entry.id.hash(&mut eh);
                ((now_secs - start).max(0) / 60).hash(&mut eh);
                elapsed_xor ^= eh.finish();
            }
        }
        elapsed_xor.hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
pub(super) fn sidebar_memo_version(s: &AppState, width: f32, win_h: f32, k: &Kit) -> u64 {
    sidebar_memo_version_with_data(s, sidebar_data_hash(s), width, win_h, k)
}

/// Pinned `✦ Hub Feed` navigation entry at the top of the left sidebar so returning to the Hub
/// feed from any thread is always one click away (and visibly active while viewing Hub Feed).
fn sidebar_hub_home_row(s: &AppState, k: &Kit) -> El {
    let active = s.active_tab == crate::app::WorkspaceTab::Master;
    let needs_you = s.hub_needs_count();
    let is_busy = s.is_master_busy();
    let ver = (is_dark(k), active, needs_you, is_busy);
    memo("sidebar-hub-home-wrap", ver, || {
        let c = &k.c;
        let selection = neutral_selection_fill(k);
        let mut btn = row()
            .key("sidebar-hub-home")
            .role("button")
            .tab_stop(k)
            .a11y_selected(active)
            .label(match needs_you {
                0 => "Hub Feed".to_owned(),
                1 => "Hub Feed, 1 needs you".to_owned(),
                n => format!("Hub Feed, {n} need you"),
            })
            .w_full()
            .h(32.0)
            .px(8.0)
            .gap(7.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(if active { selection } else { Color::TRANSPARENT })
            .border(
                1.0,
                if active {
                    c.border_weak
                } else {
                    Color::TRANSPARENT
                },
            )
            .hover_fill(if active { selection } else { c.layer_02 })
            .on_press(|s: &mut AppState, tx: &mut Tx| s.open_master_home(tx))
            .child(
                row()
                    .size(18.0, 18.0)
                    .radius(9.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(if active {
                        c.bg_accent.alpha(0.18)
                    } else {
                        c.layer_02
                    })
                    .child(if is_busy {
                        loading_spinner(10.0, c.text_accent)
                    } else {
                        icon(&ICON_SPARK, 10.5).color(if active {
                            c.text_accent
                        } else {
                            c.icon_muted
                        })
                    }),
            )
            .child(
                text("Hub Feed")
                    .font(if active { k.ty.ui_medium } else { k.ty.ui })
                    .color(if active { c.text_strong } else { c.text_base })
                    .nowrap(),
            )
            .child(el().grow(1.0));

        if needs_you > 0 {
            let label = if needs_you > 99 {
                "99+".to_owned()
            } else {
                needs_you.to_string()
            };
            btn = btn.child(
                row()
                    .key("sidebar-hub-home-badge")
                    .h(16.0)
                    .min_w(16.0)
                    .px(4.5)
                    .radius(8.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(c.warning.fg.alpha(0.16))
                    .border(1.0, c.warning.fg.alpha(0.30))
                    .child(num(label, k.ty.small_medium, c.warning.fg)),
            );
        } else {
            btn = btn.child(status_dot(c.success.fg));
        }

        btn = btn.child(text("⌘1").font(k.ty.small).color(c.text_faint).nowrap());

        col()
            .w_full()
            .px(6.0)
            .pt(6.0)
            .pb(4.0)
            .gap(6.0)
            .shrink_by(0.0)
            .child(btn)
            .child(h_hairline(k).key("sidebar-hub-home-div"))
    })
}

pub fn sidebar(s: &AppState, width: f32, win_h: f32, k: &Kit) -> El {
    let data_hash = sidebar_data_hash(s);
    let version = sidebar_memo_version_with_data(s, data_hash, width, win_h, k);
    let list = memo("sidebar-shell", version, || {
        let inner = if s.boring_sidebar_enabled {
            col()
                .key("sidebar-mode-boring")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(build_boring_sidebar(s, k))
        } else {
            col()
                .key("sidebar-mode-lab")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(build_lab_sidebar(s, width, data_hash, win_h, k))
        };
        col().w_full().h_full().min_h(0.0).child(inner)
    });
    let hub_home = (!s.needs_connection()).then(|| sidebar_hub_home_row(s, k));
    let dock = (!s.needs_connection() && !s.is_master_page_active())
        .then(|| crate::ui::master_thread::sidebar_master_dock(s, k));
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .children(hub_home)
        .child(list.grow(1.0).min_h(0.0))
        .children(dock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_shelves_share_the_room_there_is() {
        let all_fit = shelf_heights(1000.0, &[58.0, 116.0, 32.0], &[MIN_SHELF_H; 3]);
        assert_eq!(all_fit, [58.0, 116.0, 32.0]);

        // What a short shelf leaves goes to the ones that need more.
        let shared = shelf_heights(400.0, &[60.0, 900.0, 900.0], &[MIN_SHELF_H; 3]);
        assert_eq!(shared[0], 60.0);
        assert_eq!(shared[1], shared[2]);
        assert!((shared.iter().sum::<f32>() - 400.0).abs() < 2.0, "{shared:?}");

        let capped = shelf_heights(4000.0, &[4000.0], &[MIN_SHELF_H]);
        assert_eq!(capped, [MAX_SHELF_H]);
        assert!(shelf_heights(0.0, &[500.0], &[MIN_SHELF_H]).iter().all(|h| *h >= MIN_SHELF_H));
        assert!(shelf_heights(300.0, &[], &[]).is_empty());

        // Clipped shelves end partway through a row so the next row peeks into the edge fade.
        let working_cut = shelf_cut_height(348.0, 116.0, WORKING_ROW_H);
        assert!(working_cut > WORKING_ROW_H && working_cut < WORKING_ROW_H * 2.0);
        let slim_cut = shelf_cut_height(192.0, 96.0, SLIM_ROW_H);
        assert!(slim_cut > SLIM_ROW_H * 2.0 && slim_cut < SLIM_ROW_H * 3.0);
    }

    /// One change to the state.
    type Edit = fn(&mut AppState);

    #[test]
    fn sidebar_ticks_by_the_second_only_for_visible_elapsed_seconds() {
        let mut s = AppState::new_with_fixtures();
        s.threads.truncate(1);
        s.archived_threads.clear();
        s.boring_sidebar_enabled = false;
        s.working_shelf_enabled = true;
        s.working_shelf_open = true;
        s.selected_thread = None;
        let t = &mut s.threads[0];
        t.status = "running".into();
        t.activity_run_started_at = Some("2026-12-24T09:00:00Z".into());
        t.pinned_at = None;
        let start = t.working_started_secs().unwrap();
        let k = crate::ui::theme::t3_kit(true);
        let ticks = |s: &mut AppState, elapsed| {
            s.last_working_tick_sec = start + elapsed;
            let before = sidebar_memo_version(s, s.sidebar.width(), 800.0, &k);
            s.last_working_tick_sec += 1;
            sidebar_memo_version(s, s.sidebar.width(), 800.0, &k) != before
        };
        s.sidebar.set_open(false);
        assert!(!ticks(&mut s, 10));
        s.sidebar.set_open(true);
        assert!(ticks(&mut s, 10));
        assert!(!ticks(&mut s, 70));
        s.working_shelf_open = false;
        assert!(!ticks(&mut s, 10));
        s.selected_thread = Some(s.threads[0].id.clone());
        assert!(ticks(&mut s, 10));
        s.scoped_project_id = Some("elsewhere".into());
        assert!(!ticks(&mut s, 10));
        s.scoped_project_id = None;
        s.boring_sidebar_enabled = true;
        assert!(!ticks(&mut s, 10));
    }

    #[test]
    fn everything_the_sidebar_shows_redraws_it() {
        let k = crate::ui::theme::t3_kit(true);
        let start = || {
            let mut s = AppState::new_with_fixtures();
            s.last_working_tick_sec = 1_781_000_000;
            s
        };
        let version = |s: &AppState| sidebar_memo_version(s, s.sidebar.width(), 860.0, &k);
        let before = version(&start());
        assert_eq!(before, version(&start()), "the same state has the same version");

        let edits: [(&str, Edit); 9] = [
            ("environment name", |s| s.environment.label = "Another Mac".to_owned()),
            ("saved environments", |s| {
                s.persisted.saved_environments.push(crate::storage::SavedEnvironment {
                    id: "env-2".to_owned(),
                    label: "Second".to_owned(),
                    base_url: "https://example.invalid".to_owned(),
                    bearer_token: String::new(),
                    managed_local: false,
                    paired_over_https: true,
                });
            }),
            ("when a thread was last visited", |s| {
                let id = s.threads[0].id.clone();
                s.persisted.thread_last_visited_at.insert(id, "2027-01-01T00:00:00Z".to_owned());
            }),
            ("a settled override", |s| {
                s.threads[0].settled_override = Some("settled".into());
            }),
            ("a deleted thread", |s| {
                s.threads[0].deleted_at = Some("2026-12-18T09:00:00Z".into());
            }),
            ("a thread's parent", |s| {
                s.threads[0].lineage = Some(Box::new(crate::protocol::ThreadLineage {
                    parent_thread_id: Some("someone".to_owned()),
                    relationship_to_parent: Some("subagent".to_owned()),
                    ..Default::default()
                }));
            }),
            ("a request in a thread", |s| {
                s.threads[0].pending_runtime_request =
                    Some(Box::new(crate::protocol::PendingRuntimeRequestSummary {
                        request_id: "req".to_owned(),
                        request_kind: Some("command".to_owned()),
                        created_at: None,
                    }));
            }),
            ("a merged pull request", |s| {
                let link = s
                    .threads
                    .iter_mut()
                    .flat_map(|t| &mut t.pull_requests)
                    .next()
                    .expect("a linked pull request");
                link.snapshot.get_or_insert_default().state = Some("merged".to_owned());
            }),
            ("an open shelf", |s| s.settled_shelf_open = !s.settled_shelf_open),
        ];
        for (what, edit) in edits {
            let mut s = start();
            edit(&mut s);
            assert_ne!(before, version(&s), "{what}");
        }
    }
}

#![forbid(unsafe_code)]

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, TextStyle, Tx, col, el, icon, row};
use rune_kit::{Kit, Placement};

use crate::app::{ActiveModal, AppState, ConnectionState, WorkspaceTab};
use crate::custom::spec::RailSide;
use crate::ui::custom;
use crate::ui::theme::{
    ICON_CHART, ICON_GEAR, ICON_PR, ICON_SERVER, ICON_THREADS, ICON_ZAP, TabStop as _,
    icon_tooltip, neutral_selection_fill, num,
};

pub const RAIL_W: f32 = 52.0;
const TILE: f32 = 36.0;

pub(super) fn tile(ic: &'static rune::Icon, label: &str, active: bool, k: &Kit) -> El {
    let c = &k.c;
    let selection = neutral_selection_fill(k);
    row()
        .role("button")
        .label(label.to_owned())
        .a11y_selected(active)
        .size(TILE, TILE)
        .radius(k.radius.md)
        .center()
        .cursor(Cursor::Pointer)
        .tab_stop(k)
        .fill(if active {
            selection
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if active { selection } else { c.layer_02 })
        .child(icon(ic, 20.0).color(if active { c.icon_accent } else { c.icon_muted }))
}

fn count_badge(n: usize, blocking: bool, k: &Kit) -> Option<El> {
    if n == 0 {
        return None;
    }
    let c = &k.c;
    let label = if n > 99 {
        "99+".to_owned()
    } else {
        n.to_string()
    };
    let font = TextStyle::new(10.0, 500.0).lh(12.0);
    let badge = row()
        .pin(None, Some(0.0), Some(0.0), None)
        .h(15.0)
        .min_w(15.0)
        .px(3.0)
        .radius(7.5)
        .center();
    Some(if blocking {
        // Composite over the rail so the glyph beneath never bleeds through the count.
        badge
            .fill(rune_kit::over(c.warning.fg.alpha(0.18), c.bg_base))
            .border(1.0, c.warning.fg.alpha(0.30))
            .child(num(label, font, c.warning.fg))
    } else {
        badge.fill(c.layer_03).child(num(label, font, c.text_base))
    })
}

/// How many threads wait on the user. It opens what they wait for, and the tile it is on doesn't
/// hear of the press.
fn attention_badge(s: &AppState, beside: Placement, k: &Kit) -> Option<El> {
    let waiting = s.threads_waiting_on_user();
    let said = format!(
        "{waiting} {} waiting on you. Open approvals inbox",
        if waiting == 1 { "thread" } else { "threads" }
    );
    Some(icon_tooltip(
        count_badge(waiting, true, k)?
            .role("button")
            .label(said)
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut AppState| s.open_modal(ActiveModal::ApprovalsInbox)),
        "rail-attention-badge",
        "Open approvals inbox",
        Some("⇧⌘I"),
        beside,
    ))
}

/// A small dot on the corner of a tile's icon.
fn status_dot(color: Color, k: &Kit) -> El {
    el().absolute(22.0, 21.0)
        .size(9.0, 9.0)
        .radius(4.5)
        .fill(color)
        .border(1.5, k.c.bg_base)
}

/// Shared connection-status short label and indicator color for the rail and inspector.
pub(crate) fn connection_status_look(conn: &ConnectionState, k: &Kit) -> (&'static str, Color) {
    let c = &k.c;
    match conn {
        ConnectionState::Disconnected => ("Offline", c.text_muted),
        ConnectionState::Connecting(_) => ("Connecting", c.warning.fg),
        ConnectionState::Offline { .. } | ConnectionState::Connected { ws_live: false, .. } => {
            ("Reconnecting", c.warning.fg)
        }
        ConnectionState::Connected { ws_live: true, .. } => ("Connected", c.success.fg),
    }
}

fn connection_status(s: &AppState, k: &Kit) -> (Color, String) {
    let (_, color) = connection_status_look(&s.connection, k);
    let name = match s.environment.label.trim() {
        "" => "server",
        label => label,
    };
    let live_count = s.live_environment_count();
    let tooltip = match &s.connection {
        ConnectionState::Disconnected => "Connect to server".to_owned(),
        ConnectionState::Connecting(_) => "Connecting to server".to_owned(),
        ConnectionState::Offline { label, .. } => {
            let target = if label.trim().is_empty() { name } else { label.as_str() };
            format!("Offline · Reconnecting to {target}")
        }
        ConnectionState::Connected { ws_live: true, .. } if live_count > 1 => {
            format!("Connected to {live_count} environments ({name} active)")
        }
        ConnectionState::Connected { ws_live: true, .. } => format!("Connected to {name}"),
        ConnectionState::Connected { .. } => format!("Reconnecting to {name}"),
    };
    (color, tooltip)
}

/// How much of the window's left and right edge the rail takes: it is on one of them, or hidden.
pub fn sides(s: &AppState) -> [f32; 2] {
    match s.custom.look.spec.layout.rail.unwrap_or(RailSide::Left) {
        RailSide::Left => [RAIL_W, 0.0],
        RailSide::Right => [0.0, RAIL_W],
        RailSide::Hidden => [0.0, 0.0],
    }
}

/// Where the rail's tooltips go, which is over the page.
pub(super) fn tooltip_side(s: &AppState) -> Placement {
    if sides(s)[1] > 0.0 { Placement::Left } else { Placement::Right }
}

/// The app's pages, down an edge of the window. `top` clears the window buttons.
pub fn rail(s: &AppState, top: f32, k: &Kit) -> El {
    let beside = tooltip_side(s);
    let disconnected = s.needs_connection();
    let waiting_threads = s.threads_waiting_on_user();
    let waiting_prs = s.prs_waiting_on_user();
    let mut vh = crate::ui::theme::FastHasher::new();
    crate::ui::theme::is_dark(k).hash(&mut vh);
    top.to_bits().hash(&mut vh);
    (sides(s)[1] > 0.0).hash(&mut vh);
    disconnected.hash(&mut vh);
    s.active_tab.hash(&mut vh);
    s.is_thread_list_visible().hash(&mut vh);
    waiting_threads.hash(&mut vh);
    waiting_prs.hash(&mut vh);
    std::mem::discriminant(&s.connection).hash(&mut vh);
    match &s.connection {
        ConnectionState::Offline { label, .. } => label.hash(&mut vh),
        ConnectionState::Connected { ws_live, .. } => ws_live.hash(&mut vh),
        ConnectionState::Disconnected | ConnectionState::Connecting(_) => {}
    }
    s.environment.label.hash(&mut vh);
    s.live_environment_count().hash(&mut vh);
    s.other_servers.rev().hash(&mut vh);
    s.custom.page.hash(&mut vh);
    let ver = vh.finish();

    custom::memo("nav-rail", ver, || {
        let page = |key: &'static str,
                    ic: &'static rune::Icon,
                    label: &'static str,
                    shortcut: &'static str,
                    tab: WorkspaceTab| {
            let button = tile(ic, label, !disconnected && s.active_tab == tab, k);
            let button = if disconnected {
                button.opacity(0.48)
            } else {
                button
            };
            icon_tooltip(
                button.on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.switch_tab(tab);
                    s.apply_pending_layout_effects(tx);
                }),
                key,
                label,
                Some(shortcut),
                beside,
            )
        };

        let (action, shortcut) = if !s.on_threads_page() || disconnected {
            ("Threads", "⌘1")
        } else if s.is_thread_list_visible() {
            ("Hide thread list", "⌘B")
        } else {
            ("Show thread list", "⌘B")
        };
        // Keep the glyph clear of its count without moving the tile or its hit target.
        let with_count = |tile: El, badge: Option<El>| match badge {
            Some(badge) => tile.pr(4.0).pt(4.0).child(badge),
            None => tile,
        };
        let threads = icon_tooltip(
            with_count(
                tile(
                    &ICON_THREADS,
                    action,
                    !disconnected && s.on_threads_page(),
                    k,
                ),
                attention_badge(s, beside, k),
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                if s.on_threads_page() {
                    s.toggle_thread_list();
                } else {
                    s.switch_tab(WorkspaceTab::Chat);
                    s.apply_pending_layout_effects(tx);
                }
            }),
            "rail-threads",
            action,
            Some(shortcut),
            beside,
        );
        let prs = page(
            "rail-prs",
            &ICON_PR,
            "Pull requests & issues",
            "⌘2",
            WorkspaceTab::PullRequests,
        );
        let prs = with_count(prs, count_badge(waiting_prs, false, k));

        let (dot, connection) = connection_status(s, k);
        let live_envs = s.live_environment_count();
        let server_tile = with_count(
            tile(&ICON_SERVER, &connection, false, k)
                .child(status_dot(dot, k))
                .on_press(|s: &mut AppState| s.open_modal(ActiveModal::Connect)),
            (live_envs > 1).then(|| count_badge(live_envs, false, k)).flatten(),
        );
        let server = icon_tooltip(
            server_tile,
            "rail-server",
            connection,
            Some("⇧⌘,"),
            beside,
        );
        let settings = icon_tooltip(
            tile(&ICON_GEAR, "Settings", false, k)
                .on_press(|s: &mut AppState| s.open_modal(ActiveModal::Settings)),
            "rail-settings",
            "Settings",
            Some("⌘,"),
            beside,
        );

        col()
            .w(RAIL_W)
            .h_full()
            .shrink_by(0.0)
            .items_center()
            .pb(10.0)
            .gap(4.0)
            .child(row().key("rail-top-drag").w_full().h(top).window_drag())
            .child(threads)
            .child(prs)
            .child(page(
                "rail-automations",
                &ICON_ZAP,
                "Automations",
                "⌘3",
                WorkspaceTab::Automations,
            ))
            .child(page("rail-usage", &ICON_CHART, "Usage", "⌘4", WorkspaceTab::Usage))
            .children(custom::place::page_tiles(s, k))
            .child(el().key("rail-spacer-drag").w_full().grow(1.0).window_drag())
            .child(server)
            .child(settings)
    })
}

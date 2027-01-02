#![forbid(unsafe_code)]

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{Kit, Placement, Popover};

use crate::app::master_feed::norm_env_id;
use crate::app::{ActiveModal, AppState, ConnectionState, Reach, WorkspaceTab};
use crate::custom::spec::RailSide;
use crate::protocol::epoch_secs_now;
use crate::ui::custom;
use crate::ui::theme::{
    CONTROL_H_TOOLBAR, ICON_CHART, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_GEAR, ICON_PLUS, ICON_PR,
    ICON_SPARK, ICON_ZAP, TabStop as _, h_hairline, icon_tooltip, neutral_selection_fill, num,
    status_dot,
};
use crate::ui::usage_bar;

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

/// Shared connection-status short label and indicator color for the inspector.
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

/// How much of the window's left and right edge the rail takes. The pages are in the top bar, so
/// there is none until the user's layout puts it on a side.
pub fn sides(s: &AppState) -> [f32; 2] {
    match s.custom.look.spec.layout.rail {
        Some(RailSide::Left) => [RAIL_W, 0.0],
        Some(RailSide::Right) => [0.0, RAIL_W],
        Some(RailSide::Hidden) | None => [0.0, 0.0],
    }
}

/// Whether the pages are on a rail down the side, which the top bar then leaves out.
pub fn is_shown(s: &AppState) -> bool {
    sides(s) != [0.0, 0.0]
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

        // Keep the glyph clear of its count without moving the tile or its hit target.
        let with_count = |tile: El, badge: Option<El>| match badge {
            Some(badge) => tile.pr(4.0).pt(4.0).child(badge),
            None => tile,
        };
        let hub_label = if s.on_threads_page() {
            "Return to Hub feed"
        } else {
            "Hub"
        };
        let master = icon_tooltip(
            with_count(
                tile(
                    &ICON_SPARK,
                    "Hub",
                    !disconnected && s.on_hub_workspace(),
                    k,
                ),
                attention_badge(s, beside, k),
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.open_master_home(tx);
            }),
            "rail-master",
            hub_label,
            Some("⌘1"),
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
            .child(master)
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
            .child(settings)
    })
}

/// How many there are, after the name of a page in the top bar.
fn nav_count(key: &'static str, n: usize, is_urgent: bool, k: &Kit) -> Option<El> {
    let c = &k.c;
    let label = if n > 99 { "99+".to_owned() } else { n.to_string() };
    let (ink, fill) = if is_urgent {
        (c.warning.fg, c.warning.fg.alpha(0.16))
    } else {
        (c.text_muted, c.layer_03)
    };
    (n > 0).then(|| {
        row()
            .key(key)
            .h(15.0)
            .min_w(15.0)
            .px(4.0)
            .radius(7.5)
            .center()
            .shrink_by(0.0)
            .fill(fill)
            .child(num(label, TextStyle::new(10.0, 500.0).lh(12.0), ink))
    })
}

/// The app's pages in the top bar, by name or, where there is no room for that, as icons.
pub fn nav_bar(s: &AppState, has_labels: bool, k: &Kit) -> El {
    let disconnected = s.needs_connection();
    let needs_you = s.hub_needs_count();
    let waiting_prs = s.prs_waiting_on_user();
    let on_hub_ws = s.on_hub_workspace();
    let on_threads = s.on_threads_page();
    let now_secs = epoch_secs_now().div_euclid(60) * 60;
    let usage_pill_data = (!disconnected && has_labels)
        .then(|| usage_bar::usage_pill_data(s, now_secs))
        .flatten();
    let usage_popover_open = usage_pill_data.is_some() && s.usage_bar.popover_open;
    let ver = (
        crate::ui::theme::is_dark(k),
        has_labels,
        disconnected,
        s.active_tab,
        needs_you,
        waiting_prs,
        s.custom.page.clone(),
        s.custom.looks,
        usage_pill_data.clone(),
        usage_popover_open,
    );
    custom::memo("nav-bar", ver, || {
        let c = &k.c;
        let button = |ic: &'static rune::Icon, name: &'static str, is_here: bool, badge: Option<El>| {
            let is_here = is_here && !disconnected;
            let selection = neutral_selection_fill(k);
            let mut button = row()
                .role("button")
                .label(name)
                .a11y_selected(is_here)
                .tab_stop(k)
                .h(CONTROL_H_TOOLBAR)
                .gap(5.0)
                .radius(k.radius.sm)
                .center()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(if is_here { selection } else { Color::TRANSPARENT })
                .hover_fill(if is_here { selection } else { c.layer_02 });
            button = if has_labels {
                button.px(9.0).child(
                    text(name)
                        .font(k.ty.ui_medium)
                        .color(if is_here { c.text_strong } else { c.text_muted })
                        .nowrap(),
                )
            } else {
                button
                    .px(6.0)
                    .min_w(CONTROL_H_TOOLBAR)
                    .child(icon(ic, 16.0).color(if is_here { c.icon_accent } else { c.icon_muted }))
            };
            let button = button.children(badge);
            if disconnected { button.opacity(0.48) } else { button }
        };
        let to_page = |tab: WorkspaceTab| {
            move |s: &mut AppState, tx: &mut Tx| {
                s.switch_tab(tab);
                s.apply_pending_layout_effects(tx);
            }
        };
        let hub_tip = if on_threads && !disconnected {
            match needs_you {
                0 => "Return to Hub feed".to_owned(),
                1 => "Return to Hub feed (1 needs you)".to_owned(),
                n => format!("Return to Hub feed ({n} need you)"),
            }
        } else {
            match needs_you {
                0 => "Hub".to_owned(),
                1 => "Hub: 1 needs you".to_owned(),
                n => format!("Hub: {n} need you"),
            }
        };
        let hub = icon_tooltip(
            button(
                &ICON_SPARK,
                "Hub",
                on_hub_ws,
                nav_count("nav-hub-badge", needs_you, true, k),
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| s.open_master_home(tx)),
            "nav-hub",
            hub_tip,
            Some("⌘1"),
            Placement::Bottom,
        );
        let prs = icon_tooltip(
            button(
                &ICON_PR,
                "Pull requests",
                s.active_tab == WorkspaceTab::PullRequests,
                nav_count("nav-prs-badge", waiting_prs, false, k),
            )
            .on_press(to_page(WorkspaceTab::PullRequests)),
            "nav-prs",
            "Pull requests & issues",
            Some("⌘2"),
            Placement::Bottom,
        );
        let automations = icon_tooltip(
            button(&ICON_ZAP, "Automations", s.active_tab == WorkspaceTab::Automations, None)
                .on_press(to_page(WorkspaceTab::Automations)),
            "nav-automations",
            "Automations",
            Some("⌘3"),
            Placement::Bottom,
        );
        let usage = icon_tooltip(
            button(&ICON_CHART, "Usage", s.active_tab == WorkspaceTab::Usage, None)
                .on_press(to_page(WorkspaceTab::Usage)),
            "nav-usage",
            "Usage",
            Some("⌘4"),
            Placement::Bottom,
        );
        let usage_pill = usage_pill_data
            .as_ref()
            .map(|data| usage_bar::usage_pill(data, usage_popover_open, k));
        row()
            .role("navigation")
            .label("Pages")
            .gap(2.0)
            .center_y()
            .shrink_by(0.0)
            .child(hub)
            .child(prs)
            .child(automations)
            .child(usage)
            .children(usage_pill)
            // The user's own pages.
            .children(custom::place::top_bar_page_buttons(s, k))
    })
}

fn server_name(s: &AppState) -> String {
    let label = s.environment.label.trim();
    if s.needs_connection() || label.is_empty() {
        "No server".to_owned()
    } else {
        label.to_owned()
    }
}

/// Which server this is and how it is doing. It opens the menu of everything that isn't a page.
pub fn server_button(s: &AppState, has_name: bool, k: &Kit) -> El {
    let c = &k.c;
    let (status, color) = connection_status_look(&s.connection, k);
    let name = server_name(s);
    let tip = match s.server_pressure_short_label(None, s.host_pressure_now_ms()) {
        Some(strain) => format!("{name}: {status} · {strain}"),
        None => format!("{name}: {status}"),
    };
    let button = row()
        .role("button")
        .label(format!("{name}, {}. Servers and settings", status.to_lowercase()))
        .expanded(s.nav_server_menu_open)
        .tab_stop(k)
        .h(CONTROL_H_TOOLBAR)
        .px(8.0)
        .gap(6.0)
        .radius(k.radius.sm)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if s.nav_server_menu_open { neutral_selection_fill(k) } else { Color::TRANSPARENT })
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState| {
            s.clear_active_tooltip();
            s.nav_server_menu_open = !s.nav_server_menu_open;
            if s.nav_server_menu_open {
                s.close_notifications_tray();
            }
        })
        .child(status_dot(color))
        .children(has_name.then(|| {
            text(name.clone())
                .max_w(120.0)
                .font(k.ty.ui)
                .color(c.text_base)
                .truncate()
                .shrink_by(0.0)
        }))
        .child(icon(&ICON_CHEVRON_DOWN, 10.0).color(c.icon_muted));
    icon_tooltip(button, "nav-server", tip, None, Placement::Bottom)
}

/// The servers to go to, then settings, and what sets r3 up.
pub fn mount_server_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.nav_server_menu_open {
        return;
    }
    let c = &k.c;
    let item = |key: String, lead: El, title: String, detail: Option<String>, keys: Option<&str>| {
        row()
            .key(key)
            .role("menuitem")
            .tab_stop(k)
            .label(title.clone())
            .w_full()
            .min_h(28.0)
            .px(8.0)
            .gap(8.0)
            .radius(k.radius.sm)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .child(row().w(14.0).center().shrink_by(0.0).child(lead))
            .child(
                text(title)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui)
                    .color(c.text_strong)
                    .truncate(),
            )
            .children(detail.map(|words| {
                text(words).font(k.ty.small).color(c.text_faint).nowrap()
            }))
            .child(el().grow(1.0))
            .children(keys.map(|keys| {
                text(keys.to_owned()).font(k.ty.small).color(c.text_faint).nowrap()
            }))
    };
    let choices = s.server_choices();
    let home = s.home_master_env_id();
    let focused_env = norm_env_id(&s.environment.environment_id);
    let show_home_controls = !choices.is_empty() || focused_env != home;
    let detail = |id: &str, trouble: Option<&str>| {
        let is_home = show_home_controls && norm_env_id(id) == home;
        let words: Vec<&str> = is_home.then_some("Hub home").into_iter().chain(trouble).collect();
        (!words.is_empty()).then(|| words.join(" · "))
    };
    let set_home_btn = |env_id: String, label: &str| {
        row()
            .key(format!("nav-server-set-home/{env_id}"))
            .role("button")
            .tab_stop(k)
            .label(format!("Set {label} as Hub home"))
            .h(20.0)
            .px(6.0)
            .radius(4.5)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(c.layer_02)
            .hover_fill(c.layer_03)
            .on_press(move |s: &mut AppState| {
                s.set_home_master_env(env_id.clone());
                s.nav_server_menu_open = false;
            })
            .child(
                text("Set home")
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .nowrap(),
            )
    };
    let (status, color) = connection_status_look(&s.connection, k);
    let is_live = s.connection.is_live();
    let now_ms = s.host_pressure_now_ms();
    let focused_strain = s.server_pressure_short_label(None, now_ms);
    let focused_name = server_name(s);
    let can_set_focused_home = show_home_controls && is_live && focused_env != home;
    let focused_lead = if focused_strain.is_some() {
        icon(&crate::ui::theme::ICON_ALERT_TRIANGLE, 12.0).color(c.warning.fg)
    } else {
        status_dot(color)
    };
    let mut servers = col().key("nav-server-list").w_full().gap(1.0).child(
        item(
            format!("nav-server-item/{}", s.environment.environment_id),
            focused_lead,
            focused_name.clone(),
            detail(
                &s.environment.environment_id,
                if !is_live { Some(status) } else { focused_strain },
            ),
            None,
        )
        .children(can_set_focused_home.then(|| set_home_btn(focused_env.clone(), &focused_name)))
        .child(icon(&ICON_CHECK, 11.0).color(c.text_accent))
        .on_press(|s: &mut AppState| {
            s.nav_server_menu_open = false;
            if !s.connection.is_live() {
                s.open_modal(ActiveModal::Connect);
            }
        }),
    );
    for server in &choices {
        let is_live = server.reach == Some(Reach::Live);
        let strain = s.server_pressure_short_label(Some(&server.id), now_ms);
        let trouble = server
            .reach
            .map_or(Some("not connected"), Reach::trouble)
            .or(strain);
        let id = server.id.clone();
        let server_norm = norm_env_id(&server.id);
        let can_set_home = show_home_controls && is_live && server_norm != home;
        let server_lead = if is_live && strain.is_some() {
            icon(&crate::ui::theme::ICON_ALERT_TRIANGLE, 12.0).color(c.warning.fg)
        } else {
            status_dot(if is_live { c.success.fg } else { c.text_faint })
        };
        servers = servers.child(
            item(
                format!("nav-server-item/{}", server.id),
                server_lead,
                server.label.clone(),
                detail(&server.id, trouble),
                None,
            )
            .children(can_set_home.then(|| set_home_btn(server_norm, &server.label)))
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.nav_server_menu_open = false;
                if !s.focus_environment(&id, None) {
                    s.open_modal(ActiveModal::Connect);
                }
                s.apply_pending_layout_effects(tx);
            }),
        );
    }
    if choices.len() > 7 {
        servers = servers.h(240.0).scroll(ScrollSpec { stick_bottom: false });
    }
    let glyph = |ic: &'static rune::Icon| icon(ic, 14.0).color(c.icon_muted);
    let entry = |key: &'static str, ic: &'static rune::Icon, title: &'static str, detail: Option<&'static str>, keys: Option<&'static str>| {
        item(key.to_owned(), glyph(ic), title.to_owned(), detail.map(str::to_owned), keys)
    };
    let body = col()
        .key("nav-server-menu")
        .role("menu")
        .w_full()
        .gap(4.0)
        .child(servers)
        .child(entry("nav-server-add", &ICON_PLUS, "Add a server…", None, None).on_press(
            |s: &mut AppState| {
                s.nav_server_menu_open = false;
                s.open_add_environment_modal();
            },
        ))
        .child(h_hairline(k).key("nav-server-menu-div"))
        .child(entry("nav-settings", &ICON_GEAR, "Settings", None, Some("⌘,")).on_press(
            |s: &mut AppState| {
                s.nav_server_menu_open = false;
                s.open_modal(ActiveModal::Settings);
            },
        ))
        .child(entry("nav-customize", &ICON_SPARK, "Customize r3", Some("/ui"), None).on_press(
            |s: &mut AppState, tx: &mut Tx| {
                s.nav_server_menu_open = false;
                s.begin_ui_request_in_hub(tx);
            },
        ))
        .child(entry("nav-github", &ICON_PR, "Set up GitHub → Hub", Some("Agent"), None).on_press(
            |s: &mut AppState, tx: &mut Tx| {
                s.nav_server_menu_open = false;
                if s.start_github_hub_setup() {
                    s.apply_pending_layout_effects(tx);
                }
            },
        ));
    Popover::new("nav-server-popover")
        .anchor_key("nav-server")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(6.0)
        .width(280.0)
        .label("Servers and settings")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| s.nav_server_menu_open = false)
        .child(body)
        .build_overlay(k, layer);
}

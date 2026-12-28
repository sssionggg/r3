#![forbid(unsafe_code)]

//! Electron-parity Settings -> Environments experience:
//! - Independent "Local environment" toggle card
//! - `Map | List` segmented view + `+ Add environment`
//! - Interactive GPU-rendered Environments Map (dot-grid, smooth cubic Bézier route wires,
//!   route pills, machine cards with `+` link handles, curved peer-link connectors with
//!   5-bar access meters & health states, search, zoom/fit, help popover, and Details footer)
//! - Expandable Environments List view with route priority controls & per-host peer links.

use std::collections::{HashMap, HashSet};

use rune::{Color, Cursor, El, LineCap, Shape, canvas_with, col, el, icon, row, text};
use rune_kit::{
    Badge, BadgeVariant, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, TextInput,
};

use crate::app::{
    AppState, ConnectedEnvSummary, MapSelection, Reach, route_address_display, route_label,
};
use crate::protocol::{PeerLinkAccess, PeerLinkHealth, PeerLinkSummary, epoch_secs_now};
use crate::storage::{CatalogRoute, EnvironmentsViewMode, RouteKind};
use crate::ui::theme::{
    ICON_ARROW_DOWN, ICON_ARROW_UP, ICON_CHEVRON_DOWN, ICON_CHEVRON_RIGHT, ICON_CLOSE,
    ICON_CPU, ICON_INFO, ICON_LINK, ICON_MAXIMIZE, ICON_MINIMIZE, ICON_MONITOR, ICON_PIN,
    ICON_PIN_FILLED, ICON_PLUS, ICON_SEARCH, ICON_SERVER, ICON_TRASH, TabStop, h_hairline,
    meta_font, meta_medium_font, mono_tiny, segmented, small_button, status_dot, status_label,
    toggle,
};

use super::dialogs::settings::{empty_row, settings_card, settings_row, settings_section};

/// Route visual state on the map & list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteWireState {
    InUse,
    Standby,
    Offline,
}

#[derive(Clone, Debug)]
struct MapRouteNode {
    route_id: String,
    label: String,
    state: RouteWireState,
    y: f32,
}

#[derive(Clone, Debug)]
struct MapEnvNode {
    summary: ConnectedEnvSummary,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    routes: Vec<MapRouteNode>,
    /// True when synthesized solely as an unconnected target of another machine's peer link.
    synthetic_peer: bool,
}

#[derive(Clone, Debug)]
struct MapPeerEdge {
    source_id: String,
    target_id: String,
    source_label: String,
    target_label: String,
    link: PeerLinkSummary,
    bidirectional: bool,
    access: PeerLinkAccess,
    health: PeerLinkHealth,
    source_idx: usize,
    target_idx: usize,
}

#[derive(Clone, Debug)]
struct FleetGraph {
    envs: Vec<MapEnvNode>,
    edges: Vec<MapPeerEdge>,
    needs_attention_count: usize,
    content_w: f32,
    canvas_h: f32,
    hub_x: f32,
    hub_y: f32,
    hub_w: f32,
    hub_h: f32,
    route_col_x: f32,
    route_pill_w: f32,
}

/// Combines health across a bidirectional peer link by keeping the *worse* (lower `trouble_rank`)
/// status so degraded or expired links are never masked by a healthy reverse direction.
pub(crate) fn combine_peer_edge_health(
    fwd: PeerLinkHealth,
    rev: Option<PeerLinkHealth>,
) -> PeerLinkHealth {
    match rev {
        Some(rh) if rh.trouble_rank() < fwd.trouble_rank() => rh,
        _ => fwd,
    }
}

/// Only collapse reciprocal A→B and B→A peer links into a single bidirectional edge when both
/// directions grant the exact same access level.
pub(crate) fn can_collapse_bidirectional_link(
    fwd: &PeerLinkSummary,
    rev: &PeerLinkSummary,
) -> bool {
    fwd.access_level() == rev.access_level()
}

fn machine_icon(kind: &str) -> &'static rune::Icon {
    match kind {
        "macbook" | "desktop" | "mac" => &ICON_MONITOR,
        "mac-studio" | "mac-mini" => &ICON_CPU,
        _ => &ICON_SERVER,
    }
}

fn route_wire_state(env: &ConnectedEnvSummary, route: &CatalogRoute) -> RouteWireState {
    if !env.enabled {
        return RouteWireState::Offline;
    }
    if env.refused_route_ids.iter().any(|r| r == &route.id) {
        return RouteWireState::Offline;
    }
    if env.reach == Reach::Live {
        if env.active_route_id.as_deref() == Some(route.id.as_str()) {
            return RouteWireState::InUse;
        }
        // When only one route exists and the environment is live, treat it as InUse even before
        // `RouteStatusUpdated` arrives (e.g. legacy single-route connections).
        if env.active_route_id.is_none()
            && env.routes.first().is_some_and(|r| r.id == route.id)
        {
            return RouteWireState::InUse;
        }
        return RouteWireState::Standby;
    }
    RouteWireState::Offline
}

fn build_fleet_graph(s: &AppState) -> FleetGraph {
    let query = s.env_map.search.text.trim().to_ascii_lowercase();
    let mut all = s.connected_environment_summaries();
    // Sort deterministically: remote environments first if local exists, or pinned/live first,
    // matching Electron's clean vertical ordering.
    all.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| a.is_local.cmp(&b.is_local))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    if !query.is_empty() {
        all.retain(|e| {
            e.label.to_ascii_lowercase().contains(&query)
                || e.environment_id.to_ascii_lowercase().contains(&query)
                || e.routes
                    .iter()
                    .any(|r| route_label(r).to_ascii_lowercase().contains(&query))
        });
    }

    let hub_w: f32 = 112.0;
    let hub_h: f32 = 42.0;
    let hub_x: f32 = 14.0;
    let route_col_x: f32 = 166.0;
    let route_pill_w: f32 = 92.0;
    let env_x: f32 = 296.0;
    let env_w: f32 = 184.0;
    let env_h: f32 = 64.0;
    let row_gap: f32 = 34.0;
    let top_pad: f32 = 46.0;

    let mut env_nodes: Vec<MapEnvNode> = Vec::with_capacity(all.len());
    let mut cur_y = top_pad;
    let mut id_to_idx: HashMap<String, usize> = HashMap::new();

    for (idx, summary) in all.into_iter().enumerate() {
        id_to_idx.insert(summary.environment_id.clone(), idx);
        let mut route_nodes: Vec<MapRouteNode> = Vec::new();
        if summary.routes.is_empty() {
            let lbl = if summary.is_local {
                "This device".to_owned()
            } else {
                "Direct".to_owned()
            };
            let st = if summary.reach == Reach::Live {
                RouteWireState::InUse
            } else {
                RouteWireState::Offline
            };
            route_nodes.push(MapRouteNode {
                route_id: "default".to_owned(),
                label: lbl,
                state: st,
                y: 0.0,
            });
        } else {
            for r in &summary.routes {
                route_nodes.push(MapRouteNode {
                    route_id: r.id.clone(),
                    label: route_label(r),
                    state: route_wire_state(&summary, r),
                    y: 0.0,
                });
            }
        }
        let route_stack_h = (route_nodes.len() as f32) * 28.0;
        let card_h = env_h.max(route_stack_h + 10.0);
        let center_y = cur_y + card_h * 0.5;
        let count = route_nodes.len() as f32;
        for (ri, rn) in route_nodes.iter_mut().enumerate() {
            let offset = (ri as f32 - (count - 1.0) * 0.5) * 28.0;
            rn.y = center_y + offset;
        }
        env_nodes.push(MapEnvNode {
            summary,
            x: env_x,
            y: cur_y,
            w: env_w,
            h: card_h,
            routes: route_nodes,
            synthetic_peer: false,
        });
        cur_y += card_h + row_gap;
    }

    // Synthesize target-only peer nodes for outgoing links to unconnected machines so peer links
    // are always visible even when the target machine isn't directly connected from this client.
    let mut extra_peers: Vec<(String, String)> = Vec::new();
    for node in &env_nodes {
        for link in &node.summary.peer_links {
            if link.environment_id.is_empty()
                || id_to_idx.contains_key(&link.environment_id)
                || extra_peers.iter().any(|(id, _)| id == &link.environment_id)
            {
                continue;
            }
            let lbl = if link.label.trim().is_empty() {
                link.environment_id.clone()
            } else {
                link.label.clone()
            };
            if !query.is_empty()
                && !lbl.to_ascii_lowercase().contains(&query)
                && !link.environment_id.to_ascii_lowercase().contains(&query)
            {
                continue;
            }
            extra_peers.push((link.environment_id.clone(), lbl));
        }
    }
    extra_peers.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.0.cmp(&b.0)));
    for (peer_id, peer_label) in extra_peers {
        let idx = env_nodes.len();
        id_to_idx.insert(peer_id.clone(), idx);
        env_nodes.push(MapEnvNode {
            summary: ConnectedEnvSummary {
                environment_id: peer_id,
                label: peer_label,
                machine_kind: "server".to_owned(),
                is_local: false,
                is_focused: false,
                enabled: false,
                pinned: false,
                reach: Reach::Offline,
                active_route_id: None,
                refused_route_ids: Vec::new(),
                routes: Vec::new(),
                peer_links: Vec::new(),
                peer_links_loading: false,
                peer_links_error: None,
                project_count: 0,
                thread_count: 0,
                waiting_count: 0,
            },
            x: env_x,
            y: cur_y,
            w: env_w,
            h: env_h,
            routes: Vec::new(),
            synthetic_peer: true,
        });
        cur_y += env_h + row_gap;
    }

    let canvas_h = (cur_y + 24.0).max(264.0);
    let hub_y = if env_nodes.is_empty() {
        (canvas_h - hub_h) * 0.5
    } else {
        let first_mid = env_nodes[0].y + env_nodes[0].h * 0.5;
        let last = env_nodes.last().unwrap();
        let last_mid = last.y + last.h * 0.5;
        ((first_mid + last_mid) * 0.5 - hub_h * 0.5).max(top_pad)
    };

    // Build peer-link edges, collapsing reciprocal A->B and B->A pairs ONLY when both directions
    // grant identical access levels.
    let now_secs = epoch_secs_now();
    let mut edges: Vec<MapPeerEdge> = Vec::new();
    let mut collapsed_pairs: HashSet<(String, String)> = HashSet::new();

    for (src_idx, node) in env_nodes.iter().enumerate() {
        for link in &node.summary.peer_links {
            let Some(&dst_idx) = id_to_idx.get(&link.environment_id) else {
                continue;
            };
            if src_idx == dst_idx {
                continue;
            }
            let pair_key = if node.summary.environment_id < link.environment_id {
                (node.summary.environment_id.clone(), link.environment_id.clone())
            } else {
                (link.environment_id.clone(), node.summary.environment_id.clone())
            };
            if collapsed_pairs.contains(&pair_key) {
                continue;
            }
            let reverse = env_nodes[dst_idx]
                .summary
                .peer_links
                .iter()
                .find(|l| l.environment_id == node.summary.environment_id);
            let matching_reverse = reverse.filter(|rev| can_collapse_bidirectional_link(link, rev));
            if matching_reverse.is_some() {
                collapsed_pairs.insert(pair_key);
            }
            let fwd_health = link.health_at(now_secs);
            let eff_health = combine_peer_edge_health(
                fwd_health,
                matching_reverse.map(|rev| rev.health_at(now_secs)),
            );
            edges.push(MapPeerEdge {
                source_id: node.summary.environment_id.clone(),
                target_id: link.environment_id.clone(),
                source_label: node.summary.label.clone(),
                target_label: env_nodes[dst_idx].summary.label.clone(),
                access: link.access_level(),
                health: eff_health,
                bidirectional: matching_reverse.is_some(),
                link: link.clone(),
                source_idx: src_idx,
                target_idx: dst_idx,
            });
        }
    }

    let content_w = if edges.is_empty() {
        env_x + env_w + 36.0
    } else {
        env_x + env_w + 26.0 + (edges.len().saturating_sub(1) as f32) * 18.0 + 132.0
    };

    let mut attention_envs = env_nodes
        .iter()
        .filter(|n| {
            !n.synthetic_peer
                && n.summary.enabled
                && !matches!(n.summary.reach, Reach::Live | Reach::Connecting)
        })
        .count();
    attention_envs += edges.iter().filter(|e| e.health.needs_attention()).count();

    FleetGraph {
        envs: env_nodes,
        edges,
        needs_attention_count: attention_envs,
        content_w,
        canvas_h,
        hub_x,
        hub_y,
        hub_w,
        hub_h,
        route_col_x,
        route_pill_w,
    }
}

/// Samples a cubic Bézier curve into polyline points for Rune GPU `Shape::stroke`.
fn sample_cubic_bezier(p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2], steps: usize) -> Vec<[f32; 2]> {
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        let x = uu * u * p0[0] + 3.0 * uu * t * p1[0] + 3.0 * u * tt * p2[0] + tt * t * p3[0];
        let y = uu * u * p0[1] + 3.0 * uu * t * p1[1] + 3.0 * u * tt * p2[1] + tt * t * p3[1];
        pts.push([x, y]);
    }
    pts
}

fn draw_dashed_curve(
    mut shape: Shape,
    pts: &[[f32; 2]],
    width: f32,
    color: Color,
) -> Shape {
    for pair in pts.chunks(2) {
        if pair.len() == 2 {
            shape = shape.segment(pair[0], pair[1], width, LineCap::Round, color);
        }
    }
    shape
}

/// Renders the 5-bar access level meter matching Electron's Environments Map peer-link badge.
pub(crate) fn access_bars_meter(access: PeerLinkAccess, color: Color, inactive: Color) -> El {
    let filled = access.level() + 1;
    canvas_with(move |_, _| {
        let mut shape = Shape::new();
        for i in 0..5u8 {
            let x = i as f32 * 4.0;
            let bar_h = 4.0 + (i as f32) * 2.0;
            let y = 12.0 - bar_h;
            let col = if usize::from(i) < filled { color } else { inactive };
            shape = shape.rounded_rect([x, y, 2.5, bar_h], 1.0, col);
        }
        shape
    })
    .w(20.0)
    .h(12.0)
    .shrink_by(0.0)
}

/// Top-level `SettingsTab::Connections` ("Environments") page.
pub(crate) fn environments_settings_page(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut page = col().w_full().gap(18.0);

    // 1. Local environment toggle card (exact Electron parity at top of Settings -> Environments)
    let local_card = settings_card(
        vec![
            settings_row(
                "Local environment",
                "Run agents on this computer. Turn off to use r3 only with remote environments.",
                toggle(
                    "settings-local-env-toggle",
                    "Local environment",
                    s.persisted.local_environment_enabled,
                    |s: &mut AppState| {
                        let next = !s.persisted.local_environment_enabled;
                        s.set_local_environment_enabled(next);
                    },
                    k,
                ),
                k,
            )
            .key("settings-local-env-row"),
        ],
        k,
    );
    page = page.child(local_card);

    // 2. Environments header (`Environments  [Map | List]          + Add environment`)
    let view_mode = s.persisted.environments_view_mode;
    let env_header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            text("Environments")
                .font(k.ty.ui_medium)
                .color(c.text_strong),
        )
        .child(segmented(
            "settings-env-view-mode",
            &[
                ("settings-env-view-map", "Map", EnvironmentsViewMode::Map),
                ("settings-env-view-list", "List", EnvironmentsViewMode::List),
            ],
            view_mode,
            |s, mode, _| s.set_environments_view_mode(mode),
            k,
        ))
        .child(el().grow(1.0))
        .child(
            small_button("settings-add-environment", "+ Add environment", ButtonVariant::Ghost)
                .on_press(AppState::open_add_environment_modal)
                .build(k),
        );

    let env_body = match view_mode {
        EnvironmentsViewMode::Map => build_environments_map_section(s, k),
        EnvironmentsViewMode::List => build_environments_list_section(s, k),
    };

    page = page.child(
        col()
            .key("settings-section/Environments")
            .w_full()
            .gap(10.0)
            .child(env_header)
            .child(env_body),
    );

    // 3. T3 Connect account & host-linking card (preserves all existing controls & keys!)
    let (status_lbl, status_color) = match &s.connection {
        ConnectionState::Connected { ws_live: true, .. } => ("Connected", c.success.fg),
        ConnectionState::Connected { ws_live: false, .. } => ("Reconnecting…", c.warning.fg),
        ConnectionState::Connecting(_) => ("Connecting…", c.warning.fg),
        ConnectionState::Offline { .. } => ("Offline", c.warning.fg),
        ConnectionState::Disconnected => ("Disconnected", c.text_faint),
    };
    let live_count = s.live_environment_count();
    let active_desc = if live_count > 1 {
        format!(
            "{} active ({live_count} environments connected simultaneously)",
            s.environment.label
        )
    } else if !s.environment.label.trim().is_empty() {
        s.environment.label.clone()
    } else {
        "No environment connected".to_owned()
    };

    let mut conn_rows = vec![
        settings_row(
            "Active server",
            &active_desc,
            row()
                .gap(12.0)
                .center_y()
                .child(status_label(status_lbl, status_color, k))
                .child(
                    small_button(
                        "settings-open-connect",
                        if matches!(s.connection, ConnectionState::Disconnected) {
                            "Connect…"
                        } else {
                            "Manage…"
                        },
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| s.open_modal(crate::app::ActiveModal::Connect))
                    .build(k),
                ),
            k,
        ),
        settings_row(
            "T3 Connect",
            s.persisted
                .cloud_account
                .as_ref()
                .map(|a| a.email.as_str())
                .unwrap_or("Sign in to reach your servers from anywhere."),
            small_button(
                "",
                if s.persisted.cloud_account.is_some() {
                    "Manage…"
                } else {
                    "Sign in…"
                },
                ButtonVariant::Outline,
            )
            .on_press(|s: &mut AppState| {
                s.connect_tab = crate::app::ConnectModalTab::T3Connect;
                s.open_modal(crate::app::ActiveModal::Connect);
            })
            .build(k)
            .key("settings-cloud-account"),
            k,
        ),
    ];

    if s.connection.is_live()
        && let Some(link_st) = s.host_cloud_link_state.as_ref()
    {
        let (desc, ctrl) = if link_st.linked && link_st.link_revoked != Some(true) {
            let host_txt = link_st
                .tunnel_hostname
                .as_deref()
                .unwrap_or("This host is linked to T3 Connect.");
            (host_txt.to_owned(), status_label("Linked", c.success.fg, k))
        } else if link_st.linkable_here && s.cloud_account().is_some() {
            (
                "Expose this host over T3 Connect to reach it from your other devices.".to_owned(),
                small_button(
                    "settings-enable-t3-connect",
                    if s.host_cloud_link_busy {
                        "Enabling…"
                    } else {
                        "Enable T3 Connect"
                    },
                    ButtonVariant::Contrast,
                )
                .disabled(s.host_cloud_link_busy)
                .on_press(|s: &mut AppState| s.link_current_host_to_t3_connect())
                .build(k),
            )
        } else {
            (
                if s.cloud_account().is_none() {
                    "Sign in to T3 Connect to link this host.".to_owned()
                } else {
                    "Run `t3 connect` on this host to link it to T3 Connect.".to_owned()
                },
                status_label("Not linked", c.text_muted, k),
            )
        };
        conn_rows.push(
            settings_row("T3 Connect on this host", &desc, ctrl, k).key("settings-host-link"),
        );
    }

    conn_rows.push(
        settings_row(
            "Publish T3 Connect activity",
            "Share live agent activity, notifications, and Live Activities through T3 Connect when linking a host.",
            toggle(
                "settings-t3-connect-activity",
                "Publish T3 Connect activity",
                s.persisted.t3_connect_publish_activity,
                AppState::toggle_t3_connect_publish_activity,
                k,
            ),
            k,
        )
        .key("settings-t3-connect-activity-row"),
    );

    page = page.child(settings_section(
        "T3 Connect & Host",
        None,
        None,
        settings_card(conn_rows, k),
        k,
    ));

    if s.connection.is_live() {
        let can_settings = s.can("settings:write");
        let can_providers = s.can("providers:manage");
        let hs = &s.server_settings;
        let host_rows = vec![
            settings_row(
                "Fast worktree checkout",
                "Prepare a new worktree while you type a draft so the first message starts sooner.",
                toggle(
                    "settings-host-fast-worktree",
                    "Fast worktree checkout",
                    hs.fast_worktree_checkout,
                    |s: &mut AppState| {
                        let next = !s.server_settings.fast_worktree_checkout;
                        s.update_server_setting_bool(
                            "fastWorktreeCheckout",
                            next,
                            if next {
                                "Enabled fast worktree checkout"
                            } else {
                                "Disabled fast worktree checkout"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Keep awake while agents work",
                "Prevent this host from sleeping while a thread is running.",
                toggle(
                    "settings-host-keep-awake",
                    "Keep awake while agents work",
                    hs.keep_awake_while_agents_work,
                    |s: &mut AppState| {
                        let next = !s.server_settings.keep_awake_while_agents_work;
                        s.update_server_setting_bool(
                            "keepAwakeWhileAgentsWork",
                            next,
                            if next {
                                "Host will stay awake while agents work"
                            } else {
                                "Disabled keep-awake on this host"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Agent browser access",
                "Allow agents on this host to open and interact with the built-in browser.",
                toggle(
                    "settings-host-browser-access",
                    "Agent browser access",
                    hs.enable_agent_browser_access,
                    |s: &mut AppState| {
                        let next = !s.server_settings.enable_agent_browser_access;
                        s.update_server_setting_bool(
                            "enableAgentBrowserAccess",
                            next,
                            if next {
                                "Enabled agent browser access"
                            } else {
                                "Disabled agent browser access"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Guest thread sharing",
                "Allow creating shareable guest links for threads on this host.",
                toggle(
                    "settings-host-guest-sharing",
                    "Guest thread sharing",
                    hs.guest_sharing_enabled,
                    |s: &mut AppState| {
                        let next = !s.server_settings.guest_sharing_enabled;
                        s.update_server_setting_bool(
                            "guestSharingEnabled",
                            next,
                            if next {
                                "Enabled guest thread sharing"
                            } else {
                                "Disabled guest thread sharing"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Pull request review guides",
                "Allow generating structured review walkthroughs on pull requests.",
                toggle(
                    "settings-host-review-guides",
                    "Pull request review guides",
                    hs.review_guides_enabled,
                    |s: &mut AppState| {
                        let next = !s.server_settings.review_guides_enabled;
                        s.update_server_setting_bool(
                            "reviewGuidesEnabled",
                            next,
                            if next {
                                "Enabled pull request review guides"
                            } else {
                                "Disabled pull request review guides"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Prompt suggestions",
                "Predict a suggested follow-up prompt after completed turns.",
                toggle(
                    "settings-host-prompt-suggestions",
                    "Prompt suggestions",
                    hs.prompt_suggestions_enabled,
                    |s: &mut AppState| {
                        let next = !s.server_settings.prompt_suggestions_enabled;
                        s.update_server_setting_bool(
                            "promptSuggestionsEnabled",
                            next,
                            if next {
                                "Enabled prompt suggestions"
                            } else {
                                "Disabled prompt suggestions"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_settings),
                k,
            ),
            settings_row(
                "Auto-update providers",
                "Automatically update installed agent CLIs on this host when newer versions release.",
                toggle(
                    "settings-host-auto-update-providers",
                    "Auto-update providers",
                    hs.auto_update_providers,
                    |s: &mut AppState| {
                        let next = !s.server_settings.auto_update_providers;
                        s.update_server_setting_bool(
                            "autoUpdateProviders",
                            next,
                            if next {
                                "Enabled automatic provider updates"
                            } else {
                                "Disabled automatic provider updates"
                            },
                        );
                    },
                    k,
                )
                .disabled(!can_providers),
                k,
            ),
        ];
        page = page.child(settings_section(
            "Host settings",
            Some("Runtime preferences saved on the active server."),
            None,
            settings_card(host_rows, k),
            k,
        ));

        let cleanup_desc = match s.last_storage_cleanup.as_ref() {
            Some(rep) => format!(
                "Last run removed {} items and kept {}.",
                rep.counts.removed, rep.counts.kept
            ),
            None => "Remove expired worktrees, old logs, and stale browser artifacts.".to_owned(),
        };
        let can_maintain = s.can("environment:maintain");
        let db_row = if let Some(st) = s.db_storage.as_ref().filter(|st| !st.can_reclaim()) {
            let cmd_text = st.compact_command.clone();
            let desc = if !cmd_text.is_empty() {
                format!("Run on the host while offline (restarts the service): {cmd_text}")
            } else {
                "This host cannot restart itself for database compaction.".to_owned()
            };
            settings_row(
                "Database space",
                &desc,
                small_button("settings-host-db-copy-cmd", "Copy command", ButtonVariant::Outline)
                    .disabled(cmd_text.is_empty())
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        tx.copy(cmd_text.clone());
                        s.set_notice_banner("Copied compact command");
                    })
                    .build(k),
                k,
            )
        } else if s.confirming_db_reclaim {
            let minutes = s.db_storage.as_ref().map_or(1, |st| st.reclaim_minutes());
            let env_label = if s.environment.label.trim().is_empty() {
                "this server"
            } else {
                s.environment.label.trim()
            };
            let warn = format!(
                "Restarts {env_label} to rebuild its database (~{minutes} min). Running agents stop when it restarts."
            );
            settings_row(
                "Restart and reclaim database?",
                &warn,
                row()
                    .gap(6.0)
                    .center_y()
                    .child(
                        small_button(
                            "settings-host-db-reclaim-cancel",
                            "Cancel",
                            ButtonVariant::Ghost,
                        )
                        .on_press(AppState::cancel_reclaim_database_space)
                        .build(k),
                    )
                    .child(
                        small_button(
                            "settings-host-db-reclaim-confirm",
                            "Restart and reclaim",
                            ButtonVariant::Contrast,
                        )
                        .disabled(!can_maintain || s.db_reclaiming)
                        .on_press(AppState::reclaim_database_space)
                        .build(k),
                    ),
                k,
            )
        } else {
            let desc = match s.db_storage.as_ref() {
                Some(st) if st.reclaim_failure.is_some() => format!(
                    "Last reclaim failed: {}",
                    st.reclaim_failure.as_deref().unwrap_or_default()
                ),
                Some(st) => format!(
                    "Restarts the server to compact the SQLite database (~{} min). Running agents stop when it restarts.",
                    st.reclaim_minutes()
                ),
                None => "Restarts the server to compact the SQLite database and reclaim unused disk space. Running agents stop when it restarts.".to_owned(),
            };
            settings_row(
                "Database space",
                &desc,
                small_button(
                    "settings-host-db-reclaim",
                    if s.db_reclaiming {
                        "Restarting…"
                    } else {
                        "Reclaim database space"
                    },
                    ButtonVariant::Outline,
                )
                .disabled(!can_maintain || s.db_reclaiming)
                .on_press(AppState::request_reclaim_database_space)
                .build(k),
                k,
            )
        };
        let maint_rows = vec![
            settings_row(
                "Storage cleanup",
                &cleanup_desc,
                small_button(
                    "settings-host-storage-cleanup",
                    if s.storage_cleanup_running {
                        "Cleaning…"
                    } else {
                        "Clean up storage"
                    },
                    ButtonVariant::Outline,
                )
                .disabled(!can_settings || s.storage_cleanup_running)
                .on_press(AppState::run_storage_cleanup)
                .build(k),
                k,
            ),
            db_row,
        ];
        page = page.child(settings_section(
            "Storage & database",
            None,
            None,
            settings_card(maint_rows, k),
            k,
        ));
    }

    page
}

use crate::app::ConnectionState;

/// Interactive GPU Environments Map panel + Details footer.
fn build_environments_map_section(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let graph = build_fleet_graph(s);
    let zoom = s.env_map.zoom.clamp(0.45, 1.5);
    let pan = s.env_map.pan;
    const VIEWPORT_W: f32 = 636.0;

    // 1. Top toolbar inside map container: `Find a machine` | `Link several…` | `?`
    let live_count = graph
        .envs
        .iter()
        .filter(|e| e.summary.reach == Reach::Live)
        .count();
    let top_bar = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .child(
            row()
                .w(210.0)
                .h(28.0)
                .px(8.0)
                .gap(6.0)
                .radius(k.radius.md)
                .fill(c.bg_deep)
                .border(1.0, c.border_weak)
                .center_y()
                .child(icon(&ICON_SEARCH, 12.0).color(c.text_faint))
                .child(
                    TextInput::new(&s.env_map.search)
                        .plain()
                        .placeholder("Find a machine")
                        .width(None)
                        .on_edit(|s: &mut AppState| &mut s.env_map.search)
                        .build(k)
                        .key("env-map-search")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children((!s.env_map.search.text.is_empty()).then(|| {
                    IconButton::new(&ICON_CLOSE)
                        .label("Clear machine search")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(|s: &mut AppState| s.env_map.search = rune::TextEdit::default())
                        .build(k)
                        .key("env-map-search-clear")
                })),
        )
        .child(el().grow(1.0))
        .child(
            small_button("env-map-link-several", "Link several…", ButtonVariant::Outline)
                .disabled(live_count < 2)
                .on_press(AppState::open_link_several_dialog)
                .build(k),
        )
        .child(
            IconButton::new(&ICON_INFO)
                .label("Environments map help")
                .control_size(ControlSize::Small)
                .variant(if s.env_map.help_open {
                    IconButtonVariant::Ghost
                } else {
                    IconButtonVariant::GhostMuted
                })
                .on_press(|s: &mut AppState| s.env_map.help_open = !s.env_map.help_open)
                .build(k)
                .key("env-map-help"),
        );

    // 2. GPU vector canvas drawing dot grid, Bézier route wires, and curved peer-link edges.
    let dot_color = c.border_weak.alpha(0.45);
    let in_use_col = c.success.fg;
    let standby_col = c.text_faint.alpha(0.65);
    let offline_col = c.text_faint.alpha(0.4);
    let warn_col = c.warning.fg;
    let danger_col = c.danger.fg;
    let graph_for_canvas = graph.clone();

    let viewport_h = (graph.canvas_h * zoom).clamp(260.0, 420.0);
    let content_w = graph.content_w;
    let content_h = graph.canvas_h;
    let clamp_pan = move |p: [f32; 2], z: f32| -> [f32; 2] {
        let min_x = (VIEWPORT_W - content_w * z - 28.0).min(0.0);
        let min_y = (viewport_h - content_h * z - 28.0).min(0.0);
        [p[0].clamp(min_x, 40.0), p[1].clamp(min_y, 40.0)]
    };

    let bg_canvas = canvas_with(move |[w, h], _scale| {
        let mut shape = Shape::new();
        if w <= 2.0 || h <= 2.0 {
            return shape;
        }
        // Dot grid background
        let step = (22.0 * zoom).clamp(12.0, 36.0);
        let ox = pan[0].rem_euclid(step);
        let oy = pan[1].rem_euclid(step);
        let mut gx = ox;
        while gx < w {
            let mut gy = oy;
            while gy < h {
                shape = shape.rounded_rect([gx, gy, 1.5, 1.5], 0.75, dot_color);
                gy += step;
            }
            gx += step;
        }

        let tx = |x: f32| x * zoom + pan[0];
        let ty = |y: f32| y * zoom + pan[1];

        let hub_out_x = tx(graph_for_canvas.hub_x + graph_for_canvas.hub_w);
        let hub_mid_y = ty(graph_for_canvas.hub_y + graph_for_canvas.hub_h * 0.5);
        let pill_l_x = tx(graph_for_canvas.route_col_x);
        let pill_r_x = tx(graph_for_canvas.route_col_x + graph_for_canvas.route_pill_w);

        // Route wires: This device -> Route pill -> Environment card (skipped for synthetic peers)
        for env_node in &graph_for_canvas.envs {
            if env_node.synthetic_peer {
                continue;
            }
            let env_in_x = tx(env_node.x);
            let env_mid_y = ty(env_node.y + env_node.h * 0.5);
            for route in &env_node.routes {
                let ry = ty(route.y);
                let (stroke_col, stroke_w, dashed) = match route.state {
                    RouteWireState::InUse => (in_use_col, 2.0, false),
                    RouteWireState::Standby => (standby_col, 1.4, false),
                    RouteWireState::Offline => (offline_col, 1.4, true),
                };
                // Left segment: hub -> route pill
                let dx1 = (pill_l_x - hub_out_x) * 0.5;
                let pts1 = sample_cubic_bezier(
                    [hub_out_x, hub_mid_y],
                    [hub_out_x + dx1, hub_mid_y],
                    [pill_l_x - dx1, ry],
                    [pill_l_x, ry],
                    24,
                );
                // Right segment: route pill -> environment card
                let dx2 = (env_in_x - pill_r_x) * 0.5;
                let pts2 = sample_cubic_bezier(
                    [pill_r_x, ry],
                    [pill_r_x + dx2, ry],
                    [env_in_x - dx2, env_mid_y],
                    [env_in_x, env_mid_y],
                    16,
                );
                if dashed {
                    shape = draw_dashed_curve(shape, &pts1, stroke_w, stroke_col);
                    shape = draw_dashed_curve(shape, &pts2, stroke_w, stroke_col);
                } else {
                    shape = shape.stroke(pts1, stroke_w, stroke_col);
                    shape = shape.stroke(pts2, stroke_w, stroke_col);
                }
            }
        }

        // Curved peer-link edges in a dedicated right-hand lane clear of route wires & `+` handles
        for (edge_idx, edge) in graph_for_canvas.edges.iter().enumerate() {
            let src = &graph_for_canvas.envs[edge.source_idx];
            let dst = &graph_for_canvas.envs[edge.target_idx];
            let edge_col = match edge.health {
                PeerLinkHealth::Reachable { .. }
                | PeerLinkHealth::Unreachable { .. }
                | PeerLinkHealth::Failing { .. } => warn_col,
                PeerLinkHealth::Expired => danger_col,
            };
            let right_edge = src.x + src.w;
            let lane_x = tx(right_edge + 26.0 + (edge_idx as f32) * 18.0);
            let sy = ty(src.y + src.h * 0.5 + 14.0);
            let dy = ty(dst.y + dst.h * 0.5 - 14.0);
            let ex = tx(right_edge);

            let r = (8.0 * zoom).min((dy - sy).abs() * 0.4);
            let dir = if dy < sy { -1.0 } else { 1.0 };
            let pts = vec![
                [ex, sy],
                [lane_x - r, sy],
                [lane_x, sy + dir * r],
                [lane_x, dy - dir * r],
                [lane_x - r, dy],
                [ex + 3.0, dy],
            ];
            shape = shape.stroke(pts, 2.2, edge_col);
            // Arrowhead pointing LEFT into target card right edge
            let arrow = 5.0 * zoom;
            shape = shape.segment(
                [ex + arrow + 2.0, dy - arrow * 0.75],
                [ex + 2.0, dy],
                2.0,
                LineCap::Round,
                edge_col,
            );
            shape = shape.segment(
                [ex + arrow + 2.0, dy + arrow * 0.75],
                [ex + 2.0, dy],
                2.0,
                LineCap::Round,
                edge_col,
            );
            if edge.bidirectional {
                shape = shape.segment(
                    [ex + arrow + 2.0, sy - arrow * 0.75],
                    [ex + 2.0, sy],
                    2.0,
                    LineCap::Round,
                    edge_col,
                );
                shape = shape.segment(
                    [ex + arrow + 2.0, sy + arrow * 0.75],
                    [ex + 2.0, sy],
                    2.0,
                    LineCap::Round,
                    edge_col,
                );
            }
        }
        shape
    })
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));

    // 3. Positioned interactive overlay nodes inside the map viewport (with drag & wheel panning)
    let mut overlay = el()
        .key("env-map-canvas")
        .w_full()
        .h(viewport_h)
        .fill(c.bg_deep)
        .clip_rounded(0.0)
        .cursor(Cursor::Grab)
        .on_drag(move |s: &mut AppState, drag, _| {
            let z = s.env_map.zoom.clamp(0.45, 1.5);
            if drag.phase == rune::Phase::Down {
                drag.data_xy = clamp_pan(s.env_map.pan, z);
            }
            s.env_map.pan = clamp_pan([drag.data_xy[0] + drag.dx, drag.data_xy[1] + drag.dy], z);
        })
        .on_wheel(move |s: &mut AppState, ev, _| {
            let z = s.env_map.zoom.clamp(0.45, 1.5);
            let cur = clamp_pan(s.env_map.pan, z);
            s.env_map.pan = clamp_pan([cur[0] + ev.dx, cur[1] + ev.dy], z);
            true
        })
        .child(bg_canvas);

    // Column headings ("This app", "Environments")
    overlay = overlay
        .child(
            text("This app")
                .font(meta_font(k))
                .color(c.text_faint)
                .pin(
                    Some((graph.hub_x * zoom + pan[0]).max(8.0)),
                    Some(14.0),
                    None,
                    None,
                ),
        )
        .child(
            text("Environments")
                .font(meta_font(k))
                .color(c.text_faint)
                .pin(
                    Some(
                        (graph.envs.first().map_or(296.0, |n| n.x) * zoom + pan[0]).max(180.0),
                    ),
                    Some(14.0),
                    None,
                    None,
                ),
        );

    // Left hub: "This device"
    let hub_selected = s.env_map.selected == Some(MapSelection::ThisDevice);
    let hub_pill = row()
        .key("env-map-hub")
        .role("button")
        .tab_stop(k)
        .label("This device")
        .w(graph.hub_w * zoom)
        .h(graph.hub_h * zoom)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius((graph.hub_h * zoom) * 0.5)
        .fill(c.layer_01)
        .border(
            1.5,
            if hub_selected {
                c.border_focus
            } else {
                c.border_base
            },
        )
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut AppState| {
            s.env_map.selected = Some(MapSelection::ThisDevice);
        })
        .child(icon(&ICON_MONITOR, 15.0).color(c.icon_muted))
        .child(
            text("This device")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate(),
        )
        .pin(
            Some(graph.hub_x * zoom + pan[0]),
            Some(graph.hub_y * zoom + pan[1]),
            None,
            None,
        );
    overlay = overlay.child(hub_pill);

    // Route pills & Environment cards
    if graph.envs.is_empty() {
        overlay = overlay.child(
            col()
                .pin(Some(240.0), Some(100.0), None, None)
                .gap(6.0)
                .child(
                    text("No environments match")
                        .font(k.ty.ui_medium)
                        .color(c.text_muted),
                )
                .child(
                    small_button("env-map-empty-add", "+ Add environment", ButtonVariant::Outline)
                        .on_press(AppState::open_add_environment_modal)
                        .build(k),
                ),
        );
    }

    for env_node in &graph.envs {
        let env_id = env_node.summary.environment_id.clone();
        let is_selected = matches!(
            &s.env_map.selected,
            Some(MapSelection::Environment(id)) if id == &env_id
        );

        // Route pills in center column
        for rn in &env_node.routes {
            let (pill_border, pill_text, pill_bg) = match rn.state {
                RouteWireState::InUse => (c.success.fg.alpha(0.75), c.text_strong, c.layer_01),
                RouteWireState::Standby => (c.border_weak, c.text_muted, c.layer_01.alpha(0.85)),
                RouteWireState::Offline => (c.border_weak.alpha(0.6), c.text_faint, c.bg_deep),
            };
            let click_env_id = env_id.clone();
            let pill_h = 22.0;
            let pill = row()
                .key(format!("env-map-route/{}/{}", env_id, rn.route_id))
                .role("button")
                .tab_stop(k)
                .label(format!("{} route {}", env_node.summary.label, rn.label))
                .w(graph.route_pill_w * zoom)
                .h(pill_h)
                .px(8.0)
                .center()
                .radius(pill_h * 0.5)
                .fill(pill_bg)
                .border(1.0, pill_border)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.env_map.selected = Some(MapSelection::Environment(click_env_id.clone()));
                })
                .child(
                    text(rn.label.clone())
                        .font(meta_medium_font(k))
                        .color(pill_text)
                        .truncate(),
                )
                .pin(
                    Some(graph.route_col_x * zoom + pan[0]),
                    Some(rn.y * zoom + pan[1] - pill_h * 0.5),
                    None,
                    None,
                );
            overlay = overlay.child(pill);
        }

        // Environment machine card
        let dot_col = match env_node.summary.reach {
            Reach::Live => c.success.fg,
            Reach::Connecting => c.warning.fg,
            Reach::Offline => c.text_faint,
            Reach::Refused(_) => c.danger.fg,
        };
        let links_out_txt = if env_node.synthetic_peer {
            "Linked peer".to_owned()
        } else {
            match env_node.summary.peer_links.len() {
                0 => "No links out".to_owned(),
                1 => "1 link out".to_owned(),
                n => format!("{n} links out"),
            }
        };
        let card_select_id = env_id.clone();
        let card = row()
            .key(format!("env-map-node/{env_id}"))
            .role("button")
            .tab_stop(k)
            .label(env_node.summary.label.clone())
            .w(env_node.w * zoom)
            .h(env_node.h * zoom)
            .px(12.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.lg)
            .fill(c.layer_01)
            .border(
                if is_selected { 1.5 } else { 1.0 },
                if is_selected {
                    c.border_focus
                } else if env_node.summary.is_focused {
                    c.border_strong
                } else {
                    c.border_weak
                },
            )
            .hover_fill(c.layer_02)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                s.env_map.selected = Some(MapSelection::Environment(card_select_id.clone()));
            })
            .child(
                col()
                    .gap(2.0)
                    .items_center()
                    .child(icon(machine_icon(&env_node.summary.machine_kind), 16.0).color(c.icon_muted))
                    .child(status_dot(dot_col)),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(env_node.summary.label.clone())
                            .font(k.ty.ui_medium)
                            .color(c.text_strong)
                            .truncate(),
                    )
                    .child(
                        text(links_out_txt)
                            .font(meta_font(k))
                            .color(c.text_muted)
                            .truncate(),
                    ),
            )
            .pin(
                Some(env_node.x * zoom + pan[0]),
                Some(env_node.y * zoom + pan[1]),
                None,
                None,
            );
        overlay = overlay.child(card);

        // Blue circular `+` link handle on the right edge of directly connected environment cards
        if !env_node.synthetic_peer {
            let link_src_id = env_id.clone();
            let handle_sz = 22.0;
            let plus_handle = row()
                .key(format!("env-map-link-plus/{env_id}"))
                .role("button")
                .tab_stop(k)
                .label(format!("Link {} to another environment", env_node.summary.label))
                .w(handle_sz)
                .h(handle_sz)
                .center()
                .radius(handle_sz * 0.5)
                .fill(c.bg_accent)
                .hover_fill(c.bg_accent.alpha(0.85))
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.open_link_environment_dialog(link_src_id.clone(), None);
                })
                .child(icon(&ICON_PLUS, 12.0).color(Color::WHITE))
                .pin(
                    Some((env_node.x + env_node.w) * zoom + pan[0] - handle_sz * 0.5),
                    Some((env_node.y + env_node.h * 0.5) * zoom + pan[1] - handle_sz * 0.5),
                    None,
                    None,
                );
            overlay = overlay.child(plus_handle);
        }
    }

    // Peer-link access meter badge pills positioned in the dedicated right-hand peer-link lane
    for (edge_idx, edge) in graph.edges.iter().enumerate() {
        let src = &graph.envs[edge.source_idx];
        let dst = &graph.envs[edge.target_idx];
        let mid_y = ((src.y + src.h * 0.5) + (dst.y + dst.h * 0.5)) * 0.5;
        let lane_x = src.x + src.w + 26.0 + (edge_idx as f32) * 18.0;
        let badge_x = (lane_x + 6.0) * zoom + pan[0];
        let badge_y = mid_y * zoom + pan[1] - 12.0;
        let edge_selected = matches!(
            &s.env_map.selected,
            Some(MapSelection::PeerLink { source_id, target_id })
                if source_id == &edge.source_id && target_id == &edge.target_id
        );
        let accent_col = if matches!(edge.health, PeerLinkHealth::Expired) {
            c.danger.fg
        } else {
            c.warning.fg
        };
        let src_click = edge.source_id.clone();
        let dst_click = edge.target_id.clone();
        let badge_label = if edge.bidirectional {
            format!("{} ↔", edge.access.label())
        } else {
            edge.access.label().to_owned()
        };
        let badge = row()
            .key(format!("env-map-link/{}/{}", edge.source_id, edge.target_id))
            .role("button")
            .tab_stop(k)
            .label(format!(
                "Link from {} to {}: {}",
                edge.source_label, edge.target_label, badge_label
            ))
            .h(24.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(12.0)
            .fill(c.layer_01)
            .border(
                if edge_selected { 1.5 } else { 1.0 },
                if edge_selected {
                    c.border_focus
                } else {
                    accent_col.alpha(0.55)
                },
            )
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                s.env_map.selected = Some(MapSelection::PeerLink {
                    source_id: src_click.clone(),
                    target_id: dst_click.clone(),
                });
            })
            .child(access_bars_meter(edge.access, accent_col, c.border_base))
            .child(text(badge_label).font(meta_medium_font(k)).color(accent_col))
            .pin(Some(badge_x), Some(badge_y), None, None);
        overlay = overlay.child(badge);
    }

    // Optional `?` Help popover overlaid in top-right of map viewport
    if s.env_map.help_open {
        overlay = overlay.child(
            col()
                .key("env-map-help-popover")
                .w(240.0)
                .px(10.0)
                .py(10.0)
                .gap(4.0)
                .radius(k.radius.md)
                .fill(c.surface_float)
                .border(1.0, c.border_base)
                .child(
                    text("How the map works")
                        .font(meta_medium_font(k))
                        .color(c.text_strong),
                )
                .child(
                    text("• Green wires are routes currently in use; grey wires are standby failovers.")
                        .font(meta_font(k))
                        .color(c.text_muted)
                        .wrap(),
                )
                .child(
                    text("• Click the blue + handle on any machine to grant it peer access to another environment.")
                        .font(meta_font(k))
                        .color(c.text_muted)
                        .wrap(),
                )
                .pin(None, Some(8.0), Some(10.0), None),
        );
    }

    // 4. Bottom legend + zoom controls bar
    let legend_swatch = |col_swatch: Color, dashed: bool, lbl: &'static str| {
        row()
            .gap(5.0)
            .center_y()
            .child(
                canvas_with(move |[w, h], _| {
                    let y = h * 0.5;
                    let mut sh = Shape::new();
                    if dashed {
                        sh = sh
                            .segment([0.0, y], [4.0, y], 1.5, LineCap::Round, col_swatch)
                            .segment([7.0, y], [11.0, y], 1.5, LineCap::Round, col_swatch)
                            .segment([14.0, y], [18.0, y], 1.5, LineCap::Round, col_swatch);
                    } else {
                        sh = sh.segment([0.0, y], [w, y], 1.8, LineCap::Round, col_swatch);
                    }
                    sh
                })
                .w(18.0)
                .h(10.0),
            )
            .child(text(lbl).font(meta_font(k)).color(c.text_faint))
    };

    let bottom_bar = row()
        .w_full()
        .px(12.0)
        .py(7.0)
        .gap(14.0)
        .center_y()
        .child(legend_swatch(c.success.fg, false, "In use"))
        .child(legend_swatch(c.text_faint.alpha(0.75), false, "Standby"))
        .child(legend_swatch(c.text_faint.alpha(0.55), true, "Offline"))
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&ICON_LINK, 11.0).color(c.warning.fg))
                .child(text("Link").font(meta_font(k)).color(c.text_faint)),
        )
        .child(el().grow(1.0))
        .child(
            row()
                .gap(2.0)
                .px(4.0)
                .py(2.0)
                .radius(k.radius.sm)
                .fill(c.bg_deep)
                .border(1.0, c.border_weak)
                .center_y()
                .child(
                    IconButton::new(&ICON_MINIMIZE)
                        .label("Zoom out")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(|s: &mut AppState| {
                            s.env_map.zoom = (s.env_map.zoom - 0.15).clamp(0.45, 1.5);
                        })
                        .build(k)
                        .key("env-map-zoom-out"),
                )
                .child(
                    IconButton::new(&ICON_PLUS)
                        .label("Zoom in")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(|s: &mut AppState| {
                            s.env_map.zoom = (s.env_map.zoom + 0.15).clamp(0.45, 1.5);
                        })
                        .build(k)
                        .key("env-map-zoom-in"),
                )
                .child(
                    IconButton::new(&ICON_MAXIMIZE)
                        .label("Fit map to view")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(move |s: &mut AppState| {
                            let fit_w = (VIEWPORT_W - 20.0) / content_w.max(1.0);
                            let fit_h = (viewport_h - 16.0) / content_h.max(1.0);
                            let fit_zoom = fit_w.min(fit_h).clamp(0.45, 1.0);
                            s.env_map.zoom = fit_zoom;
                            s.env_map.pan = [
                                ((VIEWPORT_W - content_w * fit_zoom) * 0.5).max(0.0),
                                ((viewport_h - content_h * fit_zoom) * 0.5).max(0.0),
                            ];
                        })
                        .build(k)
                        .key("env-map-zoom-fit"),
                ),
        );

    let map_frame = col()
        .key("env-map-frame")
        .w_full()
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg)
        .child(top_bar)
        .child(h_hairline(k).key("env-map-top-div"))
        .child(overlay)
        .child(h_hairline(k).key("env-map-bottom-div"))
        .child(bottom_bar);

    // 5. Interactive Details footer underneath the map frame
    let footer = build_map_details_footer(s, &graph, k);

    col().w_full().gap(10.0).child(map_frame).child(footer)
}

fn build_map_details_footer(s: &AppState, graph: &FleetGraph, k: &Kit) -> El {
    let c = &k.c;
    match s.env_map.selected.as_ref() {
        Some(MapSelection::Environment(env_id)) => {
            if let Some(node) = graph
                .envs
                .iter()
                .find(|n| n.summary.environment_id == *env_id)
            {
                return build_selected_env_details(&node.summary, k);
            }
        }
        Some(MapSelection::PeerLink {
            source_id,
            target_id,
        }) => {
            if let Some(edge) = graph
                .edges
                .iter()
                .find(|e| e.source_id == *source_id && e.target_id == *target_id)
            {
                return build_selected_link_details(edge, k);
            }
        }
        Some(MapSelection::ThisDevice) | None => {}
    }

    let machines_word = if graph.envs.len() == 1 {
        "machine"
    } else {
        "machines"
    };
    let links_word = if graph.edges.len() == 1 {
        "link"
    } else {
        "links"
    };
    let mut summary_row = row()
        .key("env-map-summary")
        .w_full()
        .px(4.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!(
                "{} {machines_word}, {} {links_word}",
                graph.envs.len(),
                graph.edges.len()
            ))
            .font(k.ty.ui_medium)
            .color(c.text_strong),
        );
    if graph.needs_attention_count > 0 {
        summary_row = summary_row.child(
            text(format!("· {} needs attention", graph.needs_attention_count))
                .font(meta_font(k))
                .color(c.warning.fg),
        );
    }
    summary_row
        .child(el().grow(1.0))
        .child(
            text("Click a machine or link for details")
                .font(meta_font(k))
                .color(c.text_faint),
        )
}

fn build_selected_env_details(env: &ConnectedEnvSummary, k: &Kit) -> El {
    let c = &k.c;
    let env_id = env.environment_id.clone();
    let status_txt = match env.reach {
        Reach::Live => "Connected",
        Reach::Connecting => "Connecting…",
        Reach::Offline => "Offline",
        Reach::Refused(_) => "Needs attention",
    };
    let status_col = match env.reach {
        Reach::Live => c.success.fg,
        Reach::Connecting => c.warning.fg,
        Reach::Offline => c.text_faint,
        Reach::Refused(_) => c.danger.fg,
    };

    let focus_id = env_id.clone();
    let link_id = env_id.clone();
    let toggle_id = env_id.clone();
    let toggle_next = !env.enabled;
    let remove_id = env_id.clone();

    let header = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .child(icon(machine_icon(&env.machine_kind), 15.0).color(c.icon_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(env.label.clone())
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(
                    text(format!(
                        "{} projects · {} threads",
                        env.project_count, env.thread_count
                    ))
                    .font(meta_font(k))
                    .color(c.text_muted),
                ),
        )
        .child(status_label(status_txt, status_col, k))
        .children((!env.is_focused && env.reach == Reach::Live).then(|| {
            small_button(
                format!("env-details-focus/{env_id}"),
                "Focus",
                ButtonVariant::Contrast,
            )
            .on_press(move |s: &mut AppState| {
                s.focus_environment(&focus_id, None);
            })
            .build(k)
        }))
        .child(
            small_button(
                format!("env-details-link/{env_id}"),
                "Link…",
                ButtonVariant::Outline,
            )
            .disabled(env.reach != Reach::Live)
            .on_press(move |s: &mut AppState| {
                s.open_link_environment_dialog(link_id.clone(), None);
            })
            .build(k),
        )
        .child(
            small_button(
                format!("env-details-toggle/{env_id}"),
                if env.enabled { "Disable" } else { "Enable" },
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState| {
                s.set_catalog_environment_enabled(&toggle_id, toggle_next);
            })
            .build(k),
        )
        .children((!env.is_local).then(|| {
            IconButton::new(&ICON_TRASH)
                .label("Remove environment")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(move |s: &mut AppState| {
                    s.env_map.selected = None;
                    s.remove_catalog_environment(&remove_id);
                })
                .build(k)
                .key(format!("env-details-remove/{env_id}"))
        }))
        .child(
            IconButton::new(&ICON_CLOSE)
                .label("Close details")
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::GhostMuted)
                .on_press(|s: &mut AppState| s.env_map.selected = None)
                .build(k)
                .key("env-details-close"),
        );

    let mut rows = vec![header];
    if !env.routes.is_empty() {
        rows.push(build_routes_list_block(env, k));
    }
    settings_card(rows, k).key(format!("env-details-card/{env_id}"))
}

fn build_selected_link_details(edge: &MapPeerEdge, k: &Kit) -> El {
    let c = &k.c;
    let accent_col = if matches!(edge.health, PeerLinkHealth::Expired) {
        c.danger.fg
    } else if edge.health.needs_attention() {
        c.warning.fg
    } else {
        c.success.fg
    };
    let src_unlink = edge.source_id.clone();
    let dst_unlink = edge.target_id.clone();
    let src_unlink_fwd = edge.source_id.clone();
    let dst_unlink_fwd = edge.target_id.clone();
    let src_unlink_rev = edge.target_id.clone();
    let dst_unlink_rev = edge.source_id.clone();
    let src_relink = edge.source_id.clone();
    let dst_relink = edge.target_id.clone();
    let is_bidi = edge.bidirectional;

    let arrow_sym = if is_bidi { "↔" } else { "→" };
    let mut detail = col()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(access_bars_meter(edge.access, accent_col, c.border_base))
                .child(
                    text(format!(
                        "{} {arrow_sym} {}",
                        edge.source_label, edge.target_label
                    ))
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .truncate()
                    .grow(1.0),
                )
                .child(
                    Badge::new(edge.access.label())
                        .variant(BadgeVariant::Neutral)
                        .build(k),
                )
                .child(status_label(edge.health.label(), accent_col, k))
                .child(
                    small_button("peer-link-relink-btn", "Edit", ButtonVariant::Outline)
                        .on_press(move |s: &mut AppState| {
                            s.open_link_environment_dialog(
                                src_relink.clone(),
                                Some(dst_relink.clone()),
                            );
                        })
                        .build(k),
                )
                .child(
                    small_button(
                        "peer-link-unlink-btn",
                        if is_bidi { "Unlink both" } else { "Unlink" },
                        ButtonVariant::Danger,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.env_map.selected = None;
                        s.unlink_peer_link(&src_unlink, &dst_unlink);
                        if is_bidi {
                            s.unlink_peer_link(&dst_unlink, &src_unlink);
                        }
                    })
                    .build(k),
                )
                .child(
                    IconButton::new(&ICON_CLOSE)
                        .label("Close link details")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(|s: &mut AppState| s.env_map.selected = None)
                        .build(k)
                        .key("peer-link-details-close"),
                ),
        )
        .child(
            text(edge.access.description())
                .font(meta_font(k))
                .color(c.text_muted),
        );

    if is_bidi {
        detail = detail.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    small_button(
                        "peer-link-unlink-fwd",
                        format!("Unlink {} → {}", edge.source_label, edge.target_label),
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.env_map.selected = None;
                        s.unlink_peer_link(&src_unlink_fwd, &dst_unlink_fwd);
                    })
                    .build(k),
                )
                .child(
                    small_button(
                        "peer-link-unlink-rev",
                        format!("Unlink {} → {}", edge.target_label, edge.source_label),
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.env_map.selected = None;
                        s.unlink_peer_link(&src_unlink_rev, &dst_unlink_rev);
                    })
                    .build(k),
                ),
        );
    }

    if let Some(err) = edge.link.last_error.as_deref().filter(|e| !e.is_empty()) {
        detail = detail.child(
            text(err.to_owned())
                .font(meta_font(k))
                .color(c.warning.fg)
                .wrap(),
        );
    }
    settings_card(vec![detail], k).key(format!(
        "peer-link-details/{}/{}",
        edge.source_id, edge.target_id
    ))
}

fn build_routes_list_block(env: &ConnectedEnvSummary, k: &Kit) -> El {
    let c = &k.c;
    let route_count = env.routes.len();
    let mut box_col = col().w_full().px(14.0).py(8.0).gap(6.0).child(
        text("Routes (failover priority order)")
            .font(meta_medium_font(k))
            .color(c.text_faint),
    );
    for (idx, route) in env.routes.iter().enumerate() {
        let state = route_wire_state(env, route);
        let (st_txt, st_col) = match state {
            RouteWireState::InUse => ("In use", c.success.fg),
            RouteWireState::Standby => ("Standby", c.text_muted),
            RouteWireState::Offline => ("Offline", c.text_faint),
        };
        let addr = route_address_display(route).unwrap_or_else(|| {
            if route.kind == RouteKind::Relay {
                "Cloud relay".to_owned()
            } else {
                String::new()
            }
        });
        let env_up = env.environment_id.clone();
        let rid_up = route.id.clone();
        let env_dn = env.environment_id.clone();
        let rid_dn = route.id.clone();
        let env_rm = env.environment_id.clone();
        let rid_rm = route.id.clone();
        let removable =
            !route.learned && env.routes.iter().filter(|r| !r.learned).count() > 1;
        let up_key = format!("env-route-up/{}/{}", env.environment_id, route.id);
        let dn_key = format!("env-route-down/{}/{}", env.environment_id, route.id);
        let rm_key = format!("env-route-remove/{}/{}", env.environment_id, route.id);

        let r_row = row()
            .key(format!("env-route-row/{}/{}", env.environment_id, route.id))
            .w_full()
            .gap(8.0)
            .center_y()
            .child(status_dot(st_col))
            .child(
                text(route_label(route))
                    .font(k.ty.ui_medium)
                    .color(c.text_base),
            )
            .children(route.learned.then(|| {
                Badge::new("Auto")
                    .variant(BadgeVariant::Neutral)
                    .build(k)
            }))
            .child(
                text(addr)
                    .font(mono_tiny(k))
                    .color(c.text_muted)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(status_label(st_txt, st_col, k))
            .children((idx > 0).then(|| {
                IconButton::new(&ICON_ARROW_UP)
                    .label("Move route higher priority")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .on_press(move |s: &mut AppState| s.move_catalog_route(&env_up, &rid_up, -1))
                    .build(k)
                    .key(up_key)
            }))
            .children((idx + 1 < route_count).then(|| {
                IconButton::new(&ICON_ARROW_DOWN)
                    .label("Move route lower priority")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .on_press(move |s: &mut AppState| s.move_catalog_route(&env_dn, &rid_dn, 1))
                    .build(k)
                    .key(dn_key)
            }))
            .children(removable.then(|| {
                IconButton::new(&ICON_TRASH)
                    .label("Remove route")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .on_press(move |s: &mut AppState| s.remove_catalog_route(&env_rm, &rid_rm))
                    .build(k)
                    .key(rm_key)
            }));
        box_col = box_col.child(r_row);
    }
    box_col
}

/// Environments List View (when `Map | List` is set to `List`).
fn build_environments_list_section(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let summaries = s.connected_environment_summaries();
    let mut stack = col().w_full().gap(14.0);

    if summaries.is_empty() {
        stack = stack.child(settings_card(
            vec![empty_row(
                "No environments configured yet. Click + Add environment to connect a machine.",
                k,
            )],
            k,
        ));
    } else {
        let mut rows: Vec<El> = Vec::new();
        for env in &summaries {
            let env_id = env.environment_id.clone();
            let expanded = s.env_map.expanded_list_envs.contains(&env_id);
            let dot_col = match env.reach {
                Reach::Live => c.success.fg,
                Reach::Connecting => c.warning.fg,
                Reach::Offline => c.text_faint,
                Reach::Refused(_) => c.danger.fg,
            };
            let active_route_lbl = env
                .active_route_id
                .as_deref()
                .and_then(|rid| env.routes.iter().find(|r| r.id == rid))
                .or_else(|| env.routes.first())
                .map(route_label)
                .unwrap_or_else(|| {
                    if env.is_local {
                        "This device".to_owned()
                    } else {
                        "Direct".to_owned()
                    }
                });

            let exp_id = env_id.clone();
            let pin_id = env_id.clone();
            let focus_id = env_id.clone();
            let toggle_id = env_id.clone();
            let toggle_next = !env.enabled;
            let link_id = env_id.clone();
            let remove_id = env_id.clone();

            let header = row()
                .key(format!("env-list-row/{env_id}"))
                .w_full()
                .px(14.0)
                .py(10.0)
                .gap(8.0)
                .center_y()
                .child(
                    IconButton::new(if expanded {
                        &ICON_CHEVRON_DOWN
                    } else {
                        &ICON_CHEVRON_RIGHT
                    })
                    .label("Expand routes and links")
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .on_press(move |s: &mut AppState| {
                        if !s.env_map.expanded_list_envs.remove(&exp_id) {
                            s.env_map.expanded_list_envs.insert(exp_id.clone());
                        }
                    })
                    .build(k)
                    .key(format!("env-list-expand/{env_id}")),
                )
                .child(status_dot(dot_col))
                .child(icon(machine_icon(&env.machine_kind), 14.0).color(c.icon_muted))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(env.label.clone())
                                        .font(k.ty.ui_medium)
                                        .color(c.text_strong)
                                        .truncate(),
                                )
                                .child(
                                    Badge::new(active_route_lbl)
                                        .variant(BadgeVariant::Neutral)
                                        .build(k),
                                )
                                .children(env.is_focused.then(|| {
                                    Badge::new("Focused")
                                        .variant(BadgeVariant::Success)
                                        .build(k)
                                })),
                        )
                        .child(
                            text(format!(
                                "{} routes · {} peer links · {} threads",
                                env.routes.len().max(1),
                                env.peer_links.len(),
                                env.thread_count
                            ))
                            .font(meta_font(k))
                            .color(c.text_muted),
                        ),
                )
                .children((!env.is_focused && env.reach == Reach::Live).then(|| {
                    small_button(
                        format!("env-list-focus/{env_id}"),
                        "Focus",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.focus_environment(&focus_id, None);
                    })
                    .build(k)
                }))
                .child(
                    IconButton::new(if env.pinned {
                        &ICON_PIN_FILLED
                    } else {
                        &ICON_PIN
                    })
                    .label(if env.pinned { "Unpin" } else { "Pin" })
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::GhostMuted)
                    .on_press(move |s: &mut AppState| {
                        s.toggle_catalog_environment_pinned(&pin_id);
                    })
                    .build(k)
                    .key(format!("env-list-pin/{env_id}")),
                )
                .child(toggle(
                    format!("env-list-toggle/{env_id}"),
                    "Enable environment",
                    env.enabled,
                    move |s: &mut AppState| {
                        s.set_catalog_environment_enabled(&toggle_id, toggle_next);
                    },
                    k,
                ))
                .children((!env.is_local).then(|| {
                    IconButton::new(&ICON_TRASH)
                        .label("Remove environment")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(move |s: &mut AppState| {
                            s.remove_catalog_environment(&remove_id);
                        })
                        .build(k)
                        .key(format!("env-list-remove/{env_id}"))
                }));

            let mut item = col().key(format!("env-list-card/{env_id}")).w_full().child(header);
            if expanded {
                item = item.child(h_hairline(k).key("env-list-routes-div"));
                item = item.child(build_routes_list_block(env, k));

                // Per-host Linked environments section
                let mut links_col = col().w_full().px(14.0).py(8.0).gap(6.0).child(
                    row()
                        .w_full()
                        .center_y()
                        .child(
                            text("Linked environments")
                                .font(meta_medium_font(k))
                                .color(c.text_faint)
                                .grow(1.0),
                        )
                        .child(
                            small_button(
                                format!("env-list-add-link/{env_id}"),
                                "+ Link environment",
                                ButtonVariant::Ghost,
                            )
                            .disabled(env.reach != Reach::Live)
                            .on_press(move |s: &mut AppState| {
                                s.open_link_environment_dialog(link_id.clone(), None);
                            })
                            .build(k),
                        ),
                );
                if env.peer_links_loading {
                    links_col = links_col.child(
                        text("Loading linked environments…")
                            .font(meta_font(k))
                            .color(c.text_faint),
                    );
                } else if let Some(err) = env.peer_links_error.as_deref() {
                    links_col = links_col.child(
                        text(err.to_owned())
                            .font(meta_font(k))
                            .color(c.warning.fg)
                            .wrap(),
                    );
                } else if env.peer_links.is_empty() {
                    links_col = links_col.child(
                        text("No outgoing environment links yet.")
                            .font(meta_font(k))
                            .color(c.text_faint),
                    );
                } else {
                    let now_secs = epoch_secs_now();
                    for peer in &env.peer_links {
                        let health = peer.health_at(now_secs);
                        let access = peer.access_level();
                        let h_col = if matches!(health, PeerLinkHealth::Expired) {
                            c.danger.fg
                        } else if health.needs_attention() {
                            c.warning.fg
                        } else {
                            c.success.fg
                        };
                        let u_src = env.environment_id.clone();
                        let u_dst = peer.environment_id.clone();
                        links_col = links_col.child(
                            row()
                                .key(format!(
                                    "env-list-peer/{}/{}",
                                    env.environment_id, peer.environment_id
                                ))
                                .w_full()
                                .gap(8.0)
                                .center_y()
                                .child(access_bars_meter(access, h_col, c.border_base))
                                .child(
                                    text(peer.label.clone())
                                        .font(k.ty.ui_medium)
                                        .color(c.text_base)
                                        .grow(1.0)
                                        .truncate(),
                                )
                                .child(
                                    Badge::new(access.label())
                                        .variant(BadgeVariant::Neutral)
                                        .build(k),
                                )
                                .child(status_label(health.label(), h_col, k))
                                .child(
                                    small_button(
                                        format!(
                                            "env-list-unlink/{}/{}",
                                            env.environment_id, peer.environment_id
                                        ),
                                        "Unlink",
                                        ButtonVariant::Ghost,
                                    )
                                    .on_press(move |s: &mut AppState| {
                                        s.unlink_peer_link(&u_src, &u_dst);
                                    })
                                    .build(k),
                                ),
                        );
                    }
                }
                item = item.child(h_hairline(k).key("env-list-peers-div"));
                item = item.child(links_col);
            }
            rows.push(item);
        }
        stack = stack.child(settings_card(rows, k));
    }

    // Available un-added T3 Connect machines for 1-click simultaneous add!
    let known_ids: HashSet<&str> = summaries
        .iter()
        .map(|e| e.environment_id.as_str())
        .collect();
    let available_cloud: Vec<_> = s
        .cloud_environments
        .iter()
        .filter(|e| !known_ids.contains(e.environment_id.as_str()))
        .collect();
    if !available_cloud.is_empty() {
        let mut cloud_rows = Vec::new();
        for env in available_cloud {
            let cid = env.environment_id.clone();
            let clbl = env.label.clone();
            cloud_rows.push(
                row()
                    .key(format!("env-list-cloud-add/{cid}"))
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .gap(10.0)
                    .center_y()
                    .child(icon(&ICON_SERVER, 14.0).color(c.icon_muted))
                    .child(
                        col()
                            .grow(1.0)
                            .gap(1.0)
                            .child(
                                text(env.label.clone())
                                    .font(k.ty.ui_medium)
                                    .color(c.text_base),
                            )
                            .child(
                                text("Available via T3 Connect")
                                    .font(meta_font(k))
                                    .color(c.text_muted),
                            ),
                    )
                    .child(
                        small_button(
                            format!("env-list-cloud-connect/{cid}"),
                            "Add & connect",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.add_t3_connect_environment_simultaneously(
                                cid.clone(),
                                clbl.clone(),
                            );
                        })
                        .build(k),
                    ),
            );
        }
        stack = stack.child(settings_section(
            "Available on T3 Connect",
            Some("Add these machines to run simultaneously alongside your current environments."),
            None,
            settings_card(cloud_rows, k),
            k,
        ));
    }

    // Discovered local servers not yet in catalog
    let available_local: Vec<_> = s
        .discovered_local_servers
        .iter()
        .enumerate()
        .filter(|(_, srv)| !known_ids.contains(srv.environment_id.as_str()))
        .collect();
    if !available_local.is_empty() {
        let mut local_rows = Vec::new();
        for (idx, srv) in available_local {
            local_rows.push(
                row()
                    .key(format!("env-list-local-add/{}", srv.environment_id))
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .gap(10.0)
                    .center_y()
                    .child(icon(&ICON_MONITOR, 14.0).color(c.icon_muted))
                    .child(
                        col()
                            .grow(1.0)
                            .gap(1.0)
                            .child(
                                text(srv.label.clone())
                                    .font(k.ty.ui_medium)
                                    .color(c.text_base),
                            )
                            .child(
                                text(srv.origin.clone())
                                    .font(mono_tiny(k))
                                    .color(c.text_muted),
                            ),
                    )
                    .child(
                        small_button(
                            format!("env-list-local-attach/{}", srv.environment_id),
                            "Add",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| s.add_discovered_local_server(idx))
                        .build(k),
                    ),
            );
        }
        stack = stack.child(settings_section(
            "Running on this computer",
            None,
            None,
            settings_card(local_rows, k),
            k,
        ));
    }

    stack
}

/// Compact multi-environment switcher bar mounted at the top of hub views (Pull Requests &
/// Issues, Automations, Usage) when >1 environment is connected simultaneously.
pub(crate) fn hub_env_bar(s: &AppState, k: &Kit) -> Option<El> {
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == Reach::Live)
        .collect();
    if live_envs.len() <= 1 {
        return None;
    }
    let c = &k.c;
    let mut bar = row()
        .key("hub-env-bar")
        .w_full()
        .px(16.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .fill(c.bg_deep)
        .child(
            text("Environment")
                .font(meta_medium_font(k))
                .color(c.text_faint),
        );
    for env in live_envs {
        let eid = env.environment_id.clone();
        let active = env.is_focused;
        bar = bar.child(
            row()
                .key(format!("hub-env-pill/{eid}"))
                .role("button")
                .tab_stop(k)
                .label(env.label.clone())
                .h(24.0)
                .px(9.0)
                .gap(5.0)
                .center_y()
                .radius(12.0)
                .fill(if active {
                    crate::ui::theme::neutral_selection_fill(k)
                } else {
                    c.layer_01
                })
                .border(
                    1.0,
                    if active {
                        c.border_strong
                    } else {
                        c.border_weak
                    },
                )
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.focus_environment(&eid, None);
                })
                .child(status_dot(c.success.fg))
                .child(
                    text(env.label)
                        .font(if active {
                            k.ty.small_medium
                        } else {
                            meta_font(k)
                        })
                        .color(if active { c.text_strong } else { c.text_muted }),
                ),
        );
    }
    Some(
        col()
            .w_full()
            .shrink_by(0.0)
            .child(bar)
            .child(h_hairline(k).key("hub-env-bar-div")),
    )
}

/// Popover menu anchored under the toolbar environment switcher pill (`toolbar-env-switcher`).
pub(crate) fn mount_toolbar_env_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.toolbar_env_menu_open {
        return;
    }
    let summaries = s.connected_environment_summaries();
    let c = &k.c;
    let mut list = col().w_full().gap(2.0).child(
        text("Connected environments")
            .px(8.0)
            .pt(4.0)
            .pb(2.0)
            .font(k.ty.small_medium)
            .color(c.text_faint),
    );
    for env in summaries {
        let eid = env.environment_id.clone();
        let dot_col = match env.reach {
            Reach::Live => c.success.fg,
            Reach::Connecting => c.warning.fg,
            Reach::Offline => c.text_faint,
            Reach::Refused(_) => c.danger.fg,
        };
        let route_lbl = env
            .active_route_id
            .as_deref()
            .and_then(|rid| env.routes.iter().find(|r| r.id == rid))
            .or_else(|| env.routes.first())
            .map(route_label);
        list = list.child(
            row()
                .key(format!("toolbar-env-opt/{eid}"))
                .role("button")
                .tab_stop(k)
                .label(env.label.clone())
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .center_y()
                .fill(if env.is_focused {
                    crate::ui::theme::neutral_selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.toolbar_env_menu_open = false;
                    s.select_toolbar_environment(&eid);
                })
                .child(status_dot(dot_col))
                .child(
                    text(env.label)
                        .font(if env.is_focused {
                            k.ty.ui_medium
                        } else {
                            k.ty.ui
                        })
                        .color(c.text_strong)
                        .grow(1.0)
                        .truncate(),
                )
                .children((env.waiting_count > 0).then(|| {
                    Badge::new(format!("{} waiting", env.waiting_count))
                        .variant(BadgeVariant::Warning)
                        .build(k)
                }))
                .children(route_lbl.map(|lbl| {
                    Badge::new(lbl).variant(BadgeVariant::Neutral).build(k)
                })),
        );
    }
    list = list
        .child(h_hairline(k).my(3.0).key("toolbar-env-actions-div"))
        .child(
            row()
                .key("toolbar-env-open-map")
                .role("button")
                .tab_stop(k)
                .label("Environments map")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .center_y()
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState| {
                    s.toolbar_env_menu_open = false;
                    s.settings_tab = crate::app::SettingsTab::Connections;
                    s.open_modal(crate::app::ActiveModal::Settings);
                })
                .child(icon(&ICON_SERVER, 13.0).color(c.icon_muted))
                .child(
                    text("Environments map…")
                        .font(k.ty.small_medium)
                        .color(c.text_base),
                ),
        )
        .child(
            row()
                .key("toolbar-env-add")
                .role("button")
                .tab_stop(k)
                .label("Add environment")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(k.radius.sm)
                .center_y()
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState| {
                    s.toolbar_env_menu_open = false;
                    s.open_add_environment_modal();
                })
                .child(icon(&ICON_PLUS, 13.0).color(c.icon_muted))
                .child(
                    text("Add environment…")
                        .font(k.ty.small_medium)
                        .color(c.text_base),
                ),
        );

    rune_kit::Popover::new("toolbar-env-popover")
        .anchor_key("toolbar-env-switcher")
        .placement(rune_kit::Placement::BottomEnd)
        .gutter(6.0)
        .padding(4.0)
        .width(260.0)
        .label("Connected environments")
        .open(true)
        .child(list)
        .on_close(|s: &mut AppState| s.toolbar_env_menu_open = false)
        .build_overlay(k, layer);
}

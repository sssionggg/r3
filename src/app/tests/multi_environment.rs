#![forbid(unsafe_code)]

//! Simultaneous multi-environment runtime, multi-route catalog & failover, peer links, and
//! Electron-parity Environments Map / List / Switcher UI tests.

use std::sync::mpsc::Receiver;

use rune::Runtime;

use super::harness::{
    click, commands, forget, live, runtime, says, settle, shows, shows_text, test_thread, write,
};
use super::*;
use crate::app::env_catalog::{
    RELAY_ROUTE_ID, higher_priority_probe_targets, make_direct_route, make_relay_route,
    merge_learned_routes, migrate_legacy_to_catalog, rebind_loopback_route_port,
    sends_token_in_clear, usable_routes,
};
use crate::app::file_edit::UnsavedFile;
use crate::app::{Reach, SettingsTab};
use crate::client::{ClientCommand, ClientEvent, ConnectRouteTarget};
use crate::composer_md::to_markdown;
use crate::local_server::DiscoveredLocalServer;
use crate::protocol::{
    AuthSessionState, EnvironmentDescriptor, PeerLinkAccess, PeerLinkHealth, PeerLinkSummary,
    PendingRuntimeRequestSummary, ProjectShell, ServerConfigSnapshot, ServerDirectEndpoint,
    ShellSnapshot, ThreadShell, epoch_secs_now,
};
use crate::storage::{
    CatalogEnvironment, CatalogRoute, EnvironmentsViewMode, PersistedState, RouteAuth, RouteKind,
    SavedEnvironment, SavedSshTarget,
};
use crate::t3_connect::PersistedCloudAccount;

const LOCAL_ID: &str = "env-local";
const STUDIO_ID: &str = "env-studio";

fn env_descriptor(id: &str, label: &str, os: &str) -> EnvironmentDescriptor {
    let mut d = EnvironmentDescriptor::disconnected();
    d.environment_id = id.to_owned();
    d.label = label.to_owned();
    d.platform.os = os.to_owned();
    d.capabilities.thread_visited_tracking = Some(true);
    d.capabilities.peer_link_pairing_codes = Some(true);
    d
}

fn project(id: &str, title: &str) -> ProjectShell {
    ProjectShell {
        id: id.to_owned(),
        title: title.to_owned(),
        ..Default::default()
    }
}

fn thread(id: &str, project_id: &str, title: &str, hour: u32) -> ThreadShell {
    let at = format!("2026-12-27T{hour:02}:00:00Z");
    ThreadShell {
        status: "completed".to_owned(),
        created_at: "2026-12-01T00:00:00Z".to_owned(),
        updated_at: at.clone(),
        latest_run_id: Some("run-1".into()),
        latest_run_completed_at: Some(at.into_boxed_str()),
        last_visited_at: Some("2026-12-27T23:00:00Z".into()),
        ..test_thread(id, project_id, title)
    }
}

fn account() -> PersistedCloudAccount {
    PersistedCloudAccount {
        client_token: "cloud-tok-1".to_owned(),
        session_id: "sess-1".to_owned(),
        email: "dev@example.com".to_owned(),
        account_id: "acct-1".to_owned(),
    }
}

/// Builds a simultaneous two-machine fleet matching the Electron screenshot topology:
/// - Focused: `Dev MacBook Pro` (`env-local`, local loopback `This device`)
/// - Pooled live: `Build Mac Studio` (`env-studio`, `LAN` In use + `T3 Connect` Standby)
fn two_live_environments() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, local_sent) = live();
    state.environment = env_descriptor(LOCAL_ID, "Dev MacBook Pro", "darwin");
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    state.auth_session = AuthSessionState::default();
    state.persisted.local_environment_enabled = true;
    state.persisted.cloud_account = Some(account());

    let local_route = make_direct_route("http://127.0.0.1:3773", "tok-local".to_owned(), false, false);
    state.active_route_id = Some(local_route.id.clone());

    let lan_route = CatalogRoute {
        id: "learned:env-studio:http://192.168.1.50:3773".to_owned(),
        kind: RouteKind::Lan,
        base_url: Some("http://192.168.1.50:3773".to_owned()),
        ssh_target: None,
        auth: RouteAuth::T3Connect,
        learned: true,
        tailscale_network: false,
        managed_local: false,
    };
    let relay_route = make_relay_route();

    state.persisted.environment_catalog = vec![
        CatalogEnvironment {
            environment_id: LOCAL_ID.to_owned(),
            label: "Dev MacBook Pro".to_owned(),
            machine_kind: Some("macbook".to_owned()),
            is_local: true,
            enabled: true,
            pinned: false,
            routes: vec![local_route],
        },
        CatalogEnvironment {
            environment_id: STUDIO_ID.to_owned(),
            label: "Build Mac Studio".to_owned(),
            machine_kind: Some("mac-studio".to_owned()),
            is_local: false,
            enabled: true,
            pinned: false,
            routes: vec![lan_route.clone(), relay_route],
        },
    ];
    state.projects = vec![project("p-r3", "r3")].into();
    state.threads = vec![
        thread("local-1", "p-r3", "Multi-environment runtime", 12),
        thread("local-2", "p-r3", "Rune GPU shaders", 10),
    ]
    .into();
    state.select_thread("local-1".to_owned());

    let mut rt = runtime(state);

    // Bring Build Mac Studio online in the simultaneous pool.
    let send_studio = |rt: &mut Runtime<AppState>, ev: ClientEvent| {
        rt.state.other_servers.wires[STUDIO_ID]
            .1
            .send(ev)
            .expect("studio wire alive");
        settle(rt);
    };
    send_studio(
        &mut rt,
        ClientEvent::Connected {
            base_url: "http://192.168.1.50:3773".to_owned(),
            bearer_token: String::new(),
            descriptor: Box::new(env_descriptor(
                STUDIO_ID,
                "Build Mac Studio",
                "darwin",
            )),
            ws_live: true,
            paired_over_https: false,
            via_t3_connect: true,
        },
    );
    send_studio(&mut rt, ClientEvent::SessionLoaded(AuthSessionState::default()));
    send_studio(
        &mut rt,
        ClientEvent::RouteStatusUpdated {
            active_route_id: Some(lan_route.id),
            refused_route_ids: Vec::new(),
        },
    );
    send_studio(
        &mut rt,
        ClientEvent::ShellLoaded(ShellSnapshot {
            projects: vec![project("p-studio", "studio-bench")],
            threads: vec![
                thread("studio-1", "p-studio", "Benchmark metal kernels", 11),
                thread("studio-2", "p-studio", "Build release artifacts", 9),
            ],
            ..Default::default()
        }),
    );

    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    (rt, local_sent)
}

#[test]
fn simultaneous_live_pool_hot_swaps_without_reconnect_and_preserves_unsaved_work() {
    let (mut rt, local_sent) = two_live_environments();

    assert_eq!(rt.state.live_environment_count(), 2);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);

    // Create unsaved composer draft + unsaved file edit on LOCAL.
    rt.update(|s, _| {
        write(s, "Draft message on MacBook Pro");
        s.unsaved_files.insert(
            ("/repo/r3".to_owned(), "src/main.rs".to_owned()),
            UnsavedFile {
                text: "fn main() { println!(\"unsaved\"); }".to_owned(),
                replaces: vec!["rev-1".to_owned()],
            },
        );
    });
    settle(&mut rt);

    // Hot-swap to STUDIO: must happen in O(1) with ZERO reconnect commands.
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, Some("studio-1".to_owned())));
    });
    settle(&mut rt);

    let local_cmds = commands(&local_sent);
    assert!(
        !local_cmds
            .iter()
            .any(|c| matches!(c, ClientCommand::Connect(_) | ClientCommand::ConnectMultiRoute { .. } | ClientCommand::Disconnect)),
        "hot-swap must never disconnect or reconnect local bridge"
    );
    assert!(local_cmds.iter().any(|c| matches!(c, ClientCommand::SetBackgroundMode(true))));
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-1"));
    assert_eq!(rt.state.live_environment_count(), 2);
    assert_eq!(rt.state.other_servers.get(LOCAL_ID).unwrap().reach, Reach::Live);

    // Write a separate draft on STUDIO.
    rt.update(|s, _| write(s, "Draft message on Mac Studio"));
    settle(&mut rt);

    // Quit guard (`unsaved_work_items(false)`) must protect unsaved work across BOTH machines!
    let quit_losses = rt.state.unsaved_work_items(false);
    assert!(
        quit_losses.iter().any(|msg| msg.contains("MacBook Pro") && msg.contains("unsaved file edit")),
        "quit guard should include pooled MacBook Pro unsaved file edit: {quit_losses:?}"
    );
    assert!(
        quit_losses.iter().any(|msg| msg.contains("unsent drafts")),
        "quit guard should include focused Mac Studio draft: {quit_losses:?}"
    );

    // Switch back to LOCAL and confirm 100% restoration of both draft & file edit.
    rt.update(|s, _| {
        assert!(s.focus_environment(LOCAL_ID, None));
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(to_markdown(&rt.state.composer), "Draft message on MacBook Pro");
    assert_eq!(
        rt.state
            .unsaved_files
            .get(&("/repo/r3".to_owned(), "src/main.rs".to_owned()))
            .map(|f| f.text.as_str()),
        Some("fn main() { println!(\"unsaved\"); }")
    );

    // And STUDIO still preserves its own draft in the pool!
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, None));
    });
    settle(&mut rt);
    assert_eq!(to_markdown(&rt.state.composer), "Draft message on Mac Studio");
}

#[test]
fn multi_route_catalog_learns_direct_endpoints_blocks_https_downgrade_and_rebinds_loopback() {
    // 1. T3 Connect relay learns LAN + Tailscale endpoints ahead of Relay and triggers ProbeBetterRoute.
    let (mut state, sent) = live();
    state.environment = env_descriptor(STUDIO_ID, "Build Mac Studio", "darwin");
    state.connected_via_t3_connect = true;
    state.active_route_id = Some(RELAY_ROUTE_ID.to_owned());
    state.persisted.cloud_account = Some(account());
    state.persisted.environment_catalog = vec![CatalogEnvironment {
        environment_id: STUDIO_ID.to_owned(),
        label: "Build Mac Studio".to_owned(),
        machine_kind: Some("mac-studio".to_owned()),
        is_local: false,
        enabled: true,
        pinned: false,
        routes: vec![make_relay_route()],
    }];
    forget(&sent);

    state.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
        direct_endpoints: vec![
            ServerDirectEndpoint {
                kind: "lan".to_owned(),
                http_base_url: "http://192.168.1.50:3773".to_owned(),
            },
            ServerDirectEndpoint {
                kind: "tailnet".to_owned(),
                http_base_url: "https://studio.tailnet.ts.net".to_owned(),
            },
        ],
        ..Default::default()
    })));

    let cat = &state.persisted.environment_catalog[0];
    let kinds: Vec<RouteKind> = cat.routes.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        vec![RouteKind::Lan, RouteKind::Tailnet, RouteKind::Relay],
        "learned LAN and Tailnet routes must be ordered ahead of Relay"
    );
    assert!(cat.routes[0].learned && matches!(cat.routes[0].auth, RouteAuth::T3Connect));
    assert!(cat.routes[1].learned && cat.routes[1].tailscale_network);

    let emitted = commands(&sent);
    let probe = emitted.iter().find_map(|c| match c {
        ClientCommand::ProbeBetterRoute { routes } => Some(routes),
        _ => None,
    });
    let probe_routes = probe.expect("learning faster direct routes while on Relay must emit ProbeBetterRoute");
    assert_eq!(probe_routes.len(), 2);
    assert!(matches!(
        &probe_routes[0],
        ConnectRouteTarget::T3Connect { direct_base_url: Some(url), .. }
            if url == "http://192.168.1.50:3773"
    ));

    // Also verify higher_priority_probe_targets returns empty when already on top LAN route.
    let top_route_id = state.persisted.environment_catalog[0].routes[0].id.clone();
    let dpop = state.ensure_dpop_keypair();
    let none = higher_priority_probe_targets(
        &state.persisted.environment_catalog[0],
        Some(&top_route_id),
        state.cloud_account(),
        dpop.as_ref(),
        &state.persisted.cached_connect_sessions,
    );
    assert!(none.is_empty());

    // 2. HTTPS downgrade protection: an HTTPS-paired bearer token must NEVER learn or dial plain HTTP LAN.
    let https_route = make_direct_route("https://studio.example.com", "secret-https-tok".to_owned(), true, false);
    let mut https_env = CatalogEnvironment {
        environment_id: "env-https".to_owned(),
        label: "Secure Host".to_owned(),
        machine_kind: None,
        is_local: false,
        enabled: true,
        pinned: false,
        routes: vec![https_route.clone()],
    };
    let changed = merge_learned_routes(
        &mut https_env,
        Some(&https_route.id),
        &[
            ServerDirectEndpoint {
                kind: "lan".to_owned(),
                http_base_url: "http://192.168.1.99:3773".to_owned(),
            },
            ServerDirectEndpoint {
                kind: "tailnet".to_owned(),
                http_base_url: "https://secure.tailnet.ts.net".to_owned(),
            },
        ],
    );
    assert!(changed);
    assert!(
        !https_env
            .routes
            .iter()
            .any(|r| r.base_url.as_deref() == Some("http://192.168.1.99:3773")),
        "plain HTTP LAN endpoint must NOT be learned for an HTTPS-paired bearer token"
    );
    assert!(
        https_env
            .routes
            .iter()
            .any(|r| r.base_url.as_deref() == Some("https://secure.tailnet.ts.net")),
        "HTTPS tailnet route is safe to learn"
    );

    let bad_route = CatalogRoute {
        id: "direct:http://192.168.1.99:3773".to_owned(),
        kind: RouteKind::Lan,
        base_url: Some("http://192.168.1.99:3773".to_owned()),
        ssh_target: None,
        auth: RouteAuth::Bearer {
            token: "secret-https-tok".to_owned(),
            paired_over_https: true,
            shared_from_route_id: None,
        },
        learned: false,
        tailscale_network: false,
        managed_local: false,
    };
    https_env.routes.push(bad_route.clone());
    assert!(sends_token_in_clear(&https_env.routes, &bad_route));
    assert!(
        !usable_routes(&https_env).iter().any(|r| r.id == bad_route.id),
        "usable_routes must exclude any route that would leak an HTTPS token over plain HTTP"
    );

    // 3. Loopback port rebinding when local server restarts on a fresh port.
    let mut local_env = CatalogEnvironment {
        environment_id: LOCAL_ID.to_owned(),
        label: "Dev MacBook Pro".to_owned(),
        machine_kind: Some("macbook".to_owned()),
        is_local: true,
        enabled: true,
        pinned: false,
        routes: vec![make_direct_route("http://127.0.0.1:3773", "tok".to_owned(), false, false)],
    };
    let rebound = rebind_loopback_route_port(
        &mut local_env,
        &[DiscoveredLocalServer {
            base_dir: std::path::PathBuf::from("/tmp/t3"),
            origin: "http://127.0.0.1:51234".to_owned(),
            pid: 9001,
            environment_id: LOCAL_ID.to_owned(),
            label: "Dev MacBook Pro".to_owned(),
            server_version: Some("0.2.0".to_owned()),
        }],
    );
    assert!(rebound);
    assert_eq!(local_env.routes[0].base_url.as_deref(), Some("http://127.0.0.1:51234"));

    // 4. Legacy persistence migration is idempotent and merges direct + SSH + Relay routes on one env.
    let mut persisted = PersistedState::default();
    persisted.saved_environments.push(SavedEnvironment {
        id: STUDIO_ID.to_owned(),
        label: "Build Mac Studio".to_owned(),
        base_url: "http://192.168.1.50:3773".to_owned(),
        bearer_token: "lan-tok".to_owned(),
        managed_local: false,
        paired_over_https: false,
    });
    persisted.saved_ssh_targets.push(SavedSshTarget {
        host: "studio.lan".to_owned(),
        user: Some("dev".to_owned()),
        ssh_port: Some(22),
        remote_port: 3773,
        label: Some("Build Mac Studio".to_owned()),
        environment_id: Some(STUDIO_ID.to_owned()),
        bearer_token: "ssh-tok".to_owned(),
    });
    persisted
        .opened_connect_servers
        .insert(STUDIO_ID.to_owned(), "Build Mac Studio".to_owned());

    migrate_legacy_to_catalog(&mut persisted);
    migrate_legacy_to_catalog(&mut persisted); // idempotent!
    assert_eq!(persisted.environment_catalog.len(), 1);
    let migrated_kinds: Vec<RouteKind> = persisted.environment_catalog[0]
        .routes
        .iter()
        .map(|r| r.kind)
        .collect();
    assert_eq!(migrated_kinds, vec![RouteKind::Lan, RouteKind::Ssh, RouteKind::Relay]);
}

#[test]
fn local_environment_toggle_keeps_remote_environments_live() {
    let (mut rt, local_sent) = two_live_environments();
    assert!(rt.state.persisted.local_environment_enabled);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);

    // Turning OFF Local environment stops managed local server & swaps focus to live remote STUDIO
    // without disconnecting STUDIO!
    rt.update(|s, _| s.set_local_environment_enabled(false));
    settle(&mut rt);

    assert!(!rt.state.persisted.local_environment_enabled);
    assert!(
        commands(&local_sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::StopManagedLocalServer)),
        "host bridge should be asked to stop the managed local server"
    );
    assert_eq!(
        rt.state.environment.environment_id, STUDIO_ID,
        "turning off Local environment must seamlessly focus the live remote environment"
    );
    assert!(rt.state.connection.is_live());
    assert!(rt.state.other_servers.get(LOCAL_ID).is_none());

    // Re-enabling Local environment while a local server is discovered keeps remote STUDIO focused
    // and re-enables the local catalog entry!
    rt.update(|s, _| {
        s.discovered_local_servers = vec![DiscoveredLocalServer {
            base_dir: std::path::PathBuf::from("/tmp/t3"),
            origin: "http://127.0.0.1:3773".to_owned(),
            pid: 1234,
            environment_id: LOCAL_ID.to_owned(),
            label: "Dev MacBook Pro".to_owned(),
            server_version: Some("0.2.0".to_owned()),
        }];
        s.set_local_environment_enabled(true);
    });
    settle(&mut rt);

    assert!(rt.state.persisted.local_environment_enabled);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert!(
        rt.state
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == LOCAL_ID)
            .is_some_and(|e| e.enabled)
    );
}

#[test]
fn peer_links_health_codeless_two_way_link_mesh_and_unlink() {
    // 1. Health classification across states.
    let now = epoch_secs_now();
    let iso_offset = |delta_secs: i64| -> String {
        jiff::Timestamp::from_second(now + delta_secs)
            .expect("valid timestamp")
            .to_string()
    };
    let healthy = PeerLinkSummary {
        environment_id: STUDIO_ID.to_owned(),
        label: "Build Mac Studio".to_owned(),
        status: "reachable".to_owned(),
        access: "full-access".to_owned(),
        expires_at: iso_offset(10 * 86_400),
        ..Default::default()
    };
    assert_eq!(healthy.access_level(), PeerLinkAccess::FullAccess);
    assert_eq!(
        healthy.health_at(now),
        PeerLinkHealth::Reachable {
            expires_in_days: None
        }
    );
    assert!(!healthy.health_at(now).needs_attention());

    let expiring = PeerLinkSummary {
        expires_at: iso_offset(2 * 86_400),
        ..healthy.clone()
    };
    assert_eq!(
        expiring.health_at(now),
        PeerLinkHealth::Reachable {
            expires_in_days: Some(2)
        }
    );
    assert!(expiring.health_at(now).needs_attention());

    let expired = PeerLinkSummary {
        expires_at: iso_offset(-60),
        ..healthy.clone()
    };
    assert_eq!(expired.health_at(now), PeerLinkHealth::Expired);
    assert!(expired.health_at(now).needs_attention());

    let failing = PeerLinkSummary {
        status: "reachable".to_owned(),
        last_error: Some("connection refused".to_owned()),
        ..healthy.clone()
    };
    assert_eq!(
        failing.health_at(now),
        PeerLinkHealth::Failing {
            detail: "connection refused".to_owned()
        }
    );

    // 2. Code-less two-way linking between LOCAL <-> STUDIO via LinkEnvironmentDialog.
    let (mut rt, local_sent) = two_live_environments();
    rt.update(|s, _| {
        s.open_link_environment_dialog(LOCAL_ID.to_owned(), Some(STUDIO_ID.to_owned()));
        if let Some(d) = s.peer_link_dialog.as_mut() {
            d.access = PeerLinkAccess::FullAccess;
            d.also_link_back = true;
        }
        s.submit_link_environment_dialog();
    });
    settle(&mut rt);

    // Step A: Target STUDIO was asked to mint a pairing code.
    let studio_cmds = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    let mint_req_1 = studio_cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::MintPeerLinkPairingCode { request_id, access }
                if access == "full-access" =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("target STUDIO must receive MintPeerLinkPairingCode");

    // Step B: STUDIO returns minted code -> LOCAL sends LinkPeerEnvironment targeting STUDIO's LAN URL.
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PeerLinkPairingCodeMinted {
            request_id: mint_req_1,
            result: Ok("MINTED-STUDIO-1".to_owned()),
        })
        .unwrap();
    settle(&mut rt);

    let local_cmds = commands(&local_sent);
    let link_req_1 = local_cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::LinkPeerEnvironment {
                request_id,
                url,
                pairing_code,
                access,
                expected_environment_id,
                ..
            } if url == "http://192.168.1.50:3773"
                && pairing_code == "MINTED-STUDIO-1"
                && access == "full-access"
                && expected_environment_id.as_deref() == Some(STUDIO_ID) =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("source LOCAL must send LinkPeerEnvironment with STUDIO's URL and minted code");

    // Step C: Forward link succeeds -> because `also_link_back == true`, LOCAL mints reverse code!
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PeerLinkCreated {
            request_id: link_req_1,
            result: Ok(Box::new(healthy.clone())),
        });
    });
    settle(&mut rt);

    let local_cmds = commands(&local_sent);
    let mint_req_2 = local_cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::MintPeerLinkPairingCode { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("also_link_back must mint a reverse pairing code on LOCAL");

    // Step D: LOCAL returns reverse code -> STUDIO receives reverse LinkPeerEnvironment.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PeerLinkPairingCodeMinted {
            request_id: mint_req_2,
            result: Ok("MINTED-LOCAL-2".to_owned()),
        });
    });
    settle(&mut rt);

    let studio_cmds = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    let link_req_2 = studio_cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::LinkPeerEnvironment {
                request_id,
                pairing_code,
                expected_environment_id,
                ..
            } if pairing_code == "MINTED-LOCAL-2"
                && expected_environment_id.as_deref() == Some(LOCAL_ID) =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("STUDIO must receive reverse LinkPeerEnvironment");

    // Step E: Reverse link finishes -> dialog closes back to Settings & refreshes peer links!
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PeerLinkCreated {
            request_id: link_req_2,
            result: Ok(Box::new(PeerLinkSummary {
                environment_id: LOCAL_ID.to_owned(),
                label: "Dev MacBook Pro".to_owned(),
                status: "reachable".to_owned(),
                access: "full-access".to_owned(),
                ..Default::default()
            })),
        })
        .unwrap();
    settle(&mut rt);

    assert!(rt.state.peer_link_dialog.is_none());
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);

    // 3. Unlink sends UnlinkPeerEnvironment and removes from peer_links on completion.
    rt.update(|s, _| {
        s.peer_links = vec![healthy.clone()];
        s.unlink_peer_link(LOCAL_ID, STUDIO_ID);
    });
    settle(&mut rt);
    assert!(commands(&local_sent).iter().any(|c| matches!(
        c,
        ClientCommand::UnlinkPeerEnvironment { environment_id } if environment_id == STUDIO_ID
    )));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::PeerLinkRemoved {
            environment_id: STUDIO_ID.to_owned(),
            result: Ok(()),
        });
    });
    assert!(rt.state.peer_links.is_empty());

    // 4. LinkSeveral queues all ordered pairs across selected live machines.
    rt.update(|s, _| {
        s.open_link_several_dialog();
        s.submit_link_several_dialog();
    });
    settle(&mut rt);
    let dlg = rt.state.link_several_dialog.as_ref().expect("link several open");
    assert_eq!(dlg.total, 2, "2 selected machines -> 2 directed pairs (A->B and B->A)");
    assert!(dlg.busy);
}

#[test]
fn environments_map_list_and_peer_link_dialogs_render_and_interact_headlessly() {
    let (mut rt, _sent) = two_live_environments();
    // Add the exact peer link shown in the Electron screenshot (MacBook Pro -> Mac Studio, Full access).
    rt.update(|s, _| {
        s.peer_links = vec![PeerLinkSummary {
            environment_id: STUDIO_ID.to_owned(),
            label: "Build Mac Studio".to_owned(),
            status: "reachable".to_owned(),
            access: "full-access".to_owned(),
            ..Default::default()
        }];
        s.persisted.environments_view_mode = EnvironmentsViewMode::Map;
        s.settings_tab = SettingsTab::Connections;
        s.open_modal(ActiveModal::Settings);
    });
    settle(&mut rt);

    // Map view elements match the Electron Environments Map surface.
    assert!(shows(&rt, "settings-local-env-row"));
    assert!(shows(&rt, "settings-local-env-toggle"));
    assert!(shows(&rt, "env-map-frame"));
    assert!(shows(&rt, "env-map-hub"));
    assert!(shows(&rt, &format!("env-map-node/{LOCAL_ID}")));
    assert!(shows(&rt, &format!("env-map-node/{STUDIO_ID}")));
    assert!(shows(&rt, &format!("env-map-route/{STUDIO_ID}/learned:env-studio:http://192.168.1.50:3773")));
    assert!(shows(&rt, &format!("env-map-route/{STUDIO_ID}/{RELAY_ROUTE_ID}")));
    assert!(shows(&rt, &format!("env-map-link/{LOCAL_ID}/{STUDIO_ID}")));
    assert!(shows(&rt, &format!("env-map-link-plus/{LOCAL_ID}")));
    assert!(shows(&rt, "env-map-summary"));
    assert!(says(&rt, "2 machines, 1 link"));

    // Selecting a machine node opens its Details footer card.
    click(&mut rt, &format!("env-map-node/{STUDIO_ID}"));
    assert!(shows(&rt, &format!("env-details-card/{STUDIO_ID}")));

    // Selecting a peer-link edge shows its link Details footer.
    click(&mut rt, &format!("env-map-link/{LOCAL_ID}/{STUDIO_ID}"));
    assert!(shows(&rt, &format!("peer-link-details/{LOCAL_ID}/{STUDIO_ID}")));
    assert!(says(&rt, "Full access"));

    // Clicking the `+` handle opens the LinkEnvironment dialog cleanly.
    click(&mut rt, &format!("env-map-link-plus/{LOCAL_ID}"));
    assert_eq!(rt.state.active_modal, ActiveModal::LinkEnvironment);
    assert!(shows(&rt, &format!("peer-link-target/{STUDIO_ID}")));
    assert!(shows(&rt, "peer-link-access/full-access"));
    click(&mut rt, "peer-link-cancel");
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);

    // Switching to List view shows both machines and expands routes + Linked environments.
    click(&mut rt, "settings-env-view-list");
    assert_eq!(rt.state.persisted.environments_view_mode, EnvironmentsViewMode::List);
    assert!(shows(&rt, &format!("env-list-row/{STUDIO_ID}")));
    click(&mut rt, &format!("env-list-expand/{STUDIO_ID}"));
    assert!(shows(&rt, &format!("env-route-row/{STUDIO_ID}/{RELAY_ROUTE_ID}")));
    assert!(shows_text(&rt, "Linked environments"));
}

#[test]
fn draft_hero_toolbar_rail_hubs_and_approvals_inbox_work_across_multiple_environments() {
    let (mut rt, local_sent) = two_live_environments();

    // Put a waiting approval request on pooled STUDIO while LOCAL is focused!
    let mut waiting_thread = thread("studio-1", "p-studio", "Benchmark metal kernels", 13);
    waiting_thread.status = "waiting".to_owned();
    waiting_thread.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
        request_id: "req-studio-1".to_owned(),
        request_kind: Some("command".to_owned()),
    }));
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ThreadUpdated(Box::new(waiting_thread)))
        .unwrap();
    settle(&mut rt);

    // 1. Rail shows multi-environment status button & badge count `2`.
    assert!(shows(&rt, "rail-server"));
    assert!(shows_text(&rt, "2"));

    // 2. Toolbar environment switcher switches directly to STUDIO with 0 reconnects!
    assert!(shows(&rt, "toolbar-env-switcher"));
    click(&mut rt, "toolbar-env-switcher");
    assert!(shows(&rt, &format!("toolbar-env-opt/{STUDIO_ID}")));
    click(&mut rt, &format!("toolbar-env-opt/{STUDIO_ID}"));
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert!(
        !commands(&local_sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::Connect(_)))
    );

    // 3. Draft Hero environment switcher changes target machine AND preserves typed composer text!
    rt.update(|s, _| s.start_new_draft_thread());
    settle(&mut rt);
    rt.update(|s, _| write(s, "Check GPU shader cache"));
    settle(&mut rt);
    assert!(shows(&rt, "draft-hero-env-label"));
    click(&mut rt, "draft-hero-env-label");
    assert!(shows(&rt, &format!("draft-hero-env-opt/{LOCAL_ID}")));
    click(&mut rt, &format!("draft-hero-env-opt/{LOCAL_ID}"));
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(rt.state.is_active_thread_draft_hero());
    assert_eq!(to_markdown(&rt.state.composer), "Check GPU shader cache");

    // 4. Hub environment switcher bar renders across PRs & Issues, Automations, and Usage, and switches focus.
    for tab in [
        WorkspaceTab::PullRequests,
        WorkspaceTab::Automations,
        WorkspaceTab::Usage,
    ] {
        rt.update(move |s, _| s.switch_tab(tab));
        settle(&mut rt);
        assert!(shows(&rt, "hub-env-bar"), "hub env bar should show on {tab:?}");
        assert!(shows(&rt, &format!("hub-env-pill/{LOCAL_ID}")));
        assert!(shows(&rt, &format!("hub-env-pill/{STUDIO_ID}")));
    }
    click(&mut rt, &format!("hub-env-pill/{STUDIO_ID}"));
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);

    // 5. Multi-environment Approvals Inbox lists the waiting thread on pooled STUDIO while LOCAL is focused
    //    and jumps straight to STUDIO + selects that thread!
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        s.focus_environment(LOCAL_ID, Some("local-1".to_owned()));
        s.open_modal(ActiveModal::ApprovalsInbox);
    });
    settle(&mut rt);
    let items = rt.state.attention_items();
    let studio_item = items
        .iter()
        .find(|it| it.environment_id.as_deref() == Some(STUDIO_ID) && it.thread_id == "studio-1")
        .unwrap_or_else(|| panic!("Approvals Inbox must include waiting threads from pooled environments: {items:?}"))
        .clone();
    assert!(says(&rt, "Benchmark metal kernels"));
    assert!(says(&rt, "Build Mac Studio"));
    click(&mut rt, &format!("approvals-inbox-jump/{}", studio_item.key()));
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-1"));
}

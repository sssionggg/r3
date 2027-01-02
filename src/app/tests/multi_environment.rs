#![forbid(unsafe_code)]

//! Simultaneous multi-environment runtime, multi-route catalog & failover, peer links, and
//! Electron-parity Environments Map / List / Switcher UI tests.

use std::sync::mpsc::Receiver;

use rune::Runtime;

use super::harness::{
    click, commands, forget, live, press, runtime, says, settle, shows, shows_text, test_thread,
    write,
};
use super::*;
use crate::app::env_catalog::{
    RELAY_ROUTE_ID, build_connect_route_targets, higher_priority_probe_targets, make_direct_route,
    make_relay_route,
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
    PendingRuntimeRequestSummary, ProjectShell, ProviderAuthState, ServerConfigSnapshot, ServerDirectEndpoint,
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
        id: "learned:env-studio:https://192.168.1.50:3773".to_owned(),
        kind: RouteKind::Lan,
        base_url: Some("https://192.168.1.50:3773".to_owned()),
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
            base_url: "https://192.168.1.50:3773".to_owned(),
            bearer_token: String::new(),
            descriptor: Box::new(env_descriptor(
                STUDIO_ID,
                "Build Mac Studio",
                "darwin",
            )),
            ws_live: true,
            paired_over_https: true,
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
        direct_endpoints: Some(vec![
            ServerDirectEndpoint {
                kind: "lan".to_owned(),
                http_base_url: "http://192.168.1.50:3773".to_owned(),
            },
            ServerDirectEndpoint {
                kind: "tailnet".to_owned(),
                http_base_url: "http://studio.tailnet.ts.net".to_owned(),
            },
            ServerDirectEndpoint {
                kind: "lan".to_owned(),
                http_base_url: "https://192.168.1.50:3773".to_owned(),
            },
            ServerDirectEndpoint {
                kind: "tailnet".to_owned(),
                http_base_url: "https://studio.tailnet.ts.net".to_owned(),
            },
        ]),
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
            if url == "https://192.168.1.50:3773"
    ));

    assert!(matches!(
        &probe_routes[1],
        ConnectRouteTarget::T3Connect { direct_base_url: Some(url), .. }
            if url == "https://studio.tailnet.ts.net"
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
                http_base_url: "http://secure.tailnet.ts.net".to_owned(),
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

    assert_eq!(https_env.routes.len(), 2, "HTTP tailnet must also be rejected");
    let targets = build_connect_route_targets(&https_env, None, None, &Default::default());
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().all(|target| matches!(
        target, ConnectRouteTarget::Direct { cfg, .. } if cfg.require_https
    )));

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
fn stale_plain_t3_connect_routes_never_reach_probes_and_are_pruned_on_refresh() {
    let (mut state, _) = live();
    let key = state.ensure_dpop_keypair().unwrap();
    let mut env = CatalogEnvironment {
        environment_id: STUDIO_ID.to_owned(),
        routes: vec![make_relay_route()],
        ..Default::default()
    };
    let mut reported = Vec::new();
    for (url, kind, label) in [
        ("http://192.168.1.50:3773", RouteKind::Lan, "lan"),
        ("http://studio.tailnet.ts.net", RouteKind::Tailnet, "tailnet"),
    ] {
        let route = CatalogRoute {
            id: format!("learned:{url}"),
            kind,
            base_url: Some(url.to_owned()),
            auth: RouteAuth::T3Connect,
            learned: true,
            tailscale_network: kind == RouteKind::Tailnet,
            ..Default::default()
        };
        assert!(sends_token_in_clear(&env.routes, &route));
        env.routes.insert(0, route);
        reported.push(ServerDirectEndpoint {
            http_base_url: url.to_owned(),
            kind: label.to_owned(),
        });
    }
    assert_eq!(usable_routes(&env), vec![&make_relay_route()]);
    assert!(higher_priority_probe_targets(
        &env,
        Some(RELAY_ROUTE_ID),
        Some(&account()),
        Some(&key),
        &Default::default(),
    ).is_empty());
    assert!(merge_learned_routes(&mut env, Some(RELAY_ROUTE_ID), &reported));
    assert_eq!(env.routes, vec![make_relay_route()]);
    assert!(!merge_learned_routes(&mut env, Some(RELAY_ROUTE_ID), &reported));
}

#[test]
fn server_tailnet_labels_cannot_reclassify_manual_routes_or_downgrade_bearer_tokens() {
    let manual = make_direct_route("https://studio.example", "secret".to_owned(), true, false);
    let mut env = CatalogEnvironment {
        routes: vec![manual.clone()],
        ..Default::default()
    };
    let reported = ServerDirectEndpoint {
        kind: "tailnet".to_owned(),
        http_base_url: "https://studio.example".to_owned(),
    };
    assert!(!merge_learned_routes(&mut env, Some(&manual.id), &[reported]));
    assert_eq!(env.routes, vec![manual]);

    let mut tailnet = make_direct_route("http://other.ts.net", "secret".to_owned(), true, false);
    tailnet.tailscale_network = true;
    assert!(sends_token_in_clear(&[], &tailnet));
    for (source_url, unsafe_to_share) in [
        ("https://studio.example", true),
        ("http://127.0.0.1:3773", true),
        ("http://studio.ts.net", true),
        ("http://192.168.1.50:3773", false),
    ] {
        let source = make_direct_route(source_url, "secret".to_owned(), false, false);
        tailnet.auth = RouteAuth::Bearer {
            token: String::new(),
            paired_over_https: false,
            shared_from_route_id: Some(source.id.clone()),
        };
        assert_eq!(sends_token_in_clear(&[source], &tailnet), unsafe_to_share, "{source_url}");
    }
}

#[test]
fn peer_links_prefer_https_relay_over_reported_and_catalog_http_tailnet_urls() {
    let (mut state, _) = live();
    state.environment = env_descriptor(STUDIO_ID, "Studio", "darwin");
    state.direct_endpoints = vec![ServerDirectEndpoint {
        kind: "tailnet".to_owned(),
        http_base_url: "http://reported.ts.net".to_owned(),
    }];
    let mut route = make_direct_route("http://catalog.ts.net", String::new(), false, false);
    route.tailscale_network = true;
    state.persisted.environment_catalog = vec![CatalogEnvironment {
        environment_id: STUDIO_ID.to_owned(),
        routes: vec![route],
        ..Default::default()
    }];
    state.persisted.cached_connect_sessions.insert(
        STUDIO_ID.to_owned(),
        crate::storage::PersistedConnectHostSession {
            environment_id: STUDIO_ID.to_owned(),
            account_id: "acct".to_owned(),
            label: "Studio".to_owned(),
            http_base_url: "https://relay.example".to_owned(),
            ws_base_url: "wss://relay.example".to_owned(),
            access_token: String::new(),
            expires_at_epoch_ms: 0,
            dpop_thumbprint: String::new(),
        },
    );
    assert_eq!(
        state.peer_link_urls_for_target(STUDIO_ID),
        ["https://relay.example", "http://reported.ts.net", "http://catalog.ts.net"]
    );
}

fn provider_auth_reply(id: &str, phase: &str, flow: &str, url: &str) -> Box<ProviderAuthState> {
    Box::new(ProviderAuthState {
        instance_id: id.to_owned(),
        phase: phase.to_owned(),
        flow_id: Some(flow.to_owned()),
        authorization_url: Some(url.to_owned()),
        ..Default::default()
    })
}

#[test]
fn provider_sign_in_opens_one_valid_https_url_per_instance_and_click() {
    use crate::app::types::OPENED_EXTERNAL_URLS;

    let (mut state, _) = live();
    let reply = |id, flow, url| Ok(provider_auth_reply(id, "waiting", flow, url));
    state.start_provider_auth("codex");
    state.finish_provider_auth_state("other", reply("other", "a", "https://unsolicited.test"));
    state.finish_provider_auth_state("codex", reply("other", "b", "https://mismatch.test"));
    state.finish_provider_auth_state("codex", reply("codex", "c", "https://[bad"));
    state.finish_provider_auth_state("codex", reply("codex", "d", "http://signin.test"));
    let manual = &state.provider_auth_states["codex"];
    assert_eq!(manual.effective_url(), Some("http://signin.test"));
    assert!(manual.message.as_deref().unwrap().contains("http://signin.test"));
    assert!(OPENED_EXTERNAL_URLS.take().is_empty());

    state.start_provider_auth("second");
    state.finish_provider_auth_state("codex", reply("codex", "e", "HTTPS://SIGNIN.test:443/login"));
    state.finish_provider_auth_state("codex", reply("codex", "f", "https://again.test"));
    state.finish_provider_auth_state("second", reply("second", "e", "https://second.test"));
    assert_eq!(OPENED_EXTERNAL_URLS.take(), ["https://signin.test/login", "https://second.test/"]);

    state.cancel_provider_auth("codex");
    state.start_provider_auth("codex");
    state.finish_provider_auth_state("codex", reply("codex", "e", "https://signin.test"));
    assert_eq!(OPENED_EXTERNAL_URLS.take(), ["https://signin.test/"]);
}

#[test]
fn provider_auth_cancel_error_completion_and_focus_change_revoke_pending_launches() {
    use crate::app::types::OPENED_EXTERNAL_URLS;

    let (mut state, _) = live();
    for id in ["cancel", "error", "failed", "succeeded", "idle"] {
        state.start_provider_auth(id);
        match id {
            "cancel" => state.cancel_provider_auth(id),
            "error" => state.finish_provider_auth_state(id, Err("failed".to_owned())),
            phase => state.finish_provider_auth_state(
                id, Ok(provider_auth_reply(id, phase, "x", "https://terminal.test")),
            ),
        }
        state.finish_provider_auth_state(
            id, Ok(provider_auth_reply(id, "waiting", "y", "https://late.test")),
        );
    }
    let (mut rt, _) = two_live_environments();
    rt.state.start_provider_auth("codex");
    assert!(rt.state.focus_environment(STUDIO_ID, None));
    assert!(rt.state.focus_environment(LOCAL_ID, None));
    rt.state.finish_provider_auth_state(
        "codex", Ok(provider_auth_reply("codex", "waiting", "z", "https://late.test")),
    );
    assert!(OPENED_EXTERNAL_URLS.take().is_empty());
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
    // Give LOCAL a reachable Tailnet endpoint so STUDIO can reverse-link back to LOCAL without
    // using loopback (`127.0.0.1` must be filtered out of peer-link URLs).
    rt.update(|s, _| {
        s.direct_endpoints = vec![ServerDirectEndpoint {
            kind: "tailnet".to_owned(),
            http_base_url: "https://macbook.tailnet.ts.net".to_owned(),
        }];
    });
    rt.update(|s, _| {
        s.open_link_environment_dialog(LOCAL_ID.to_owned(), Some(STUDIO_ID.to_owned()));
        let dlg = s.peer_link_dialog.as_mut().expect("dialog open");
        assert_eq!(dlg.access, PeerLinkAccess::ApprovalRequired);
        assert!(!dlg.also_link_back);
        dlg.access = PeerLinkAccess::FullAccess;
        dlg.also_link_back = true;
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
            } if url == "https://192.168.1.50:3773"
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
                url,
                pairing_code,
                expected_environment_id,
                ..
            } if url == "https://macbook.tailnet.ts.net"
                && !url.contains("127.0.0.1")
                && pairing_code == "MINTED-LOCAL-2"
                && expected_environment_id.as_deref() == Some(LOCAL_ID) =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("STUDIO must receive reverse LinkPeerEnvironment with non-loopback URL");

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
            result: Ok(crate::protocol::PeerLinkUnlinkOutcome {
                removed: true,
                ended_there: true,
            }),
        });
    });
    assert!(rt.state.peer_links.is_empty());

    // 4. LinkSeveral waits for loaded peer links, then queues all unlinked directed pairs!
    rt.update(|s, _| {
        s.open_link_several_dialog();
        // Submitting while `peer_links_loading == true` must wait instead of queueing stale pairs.
        s.submit_link_several_dialog();
    });
    assert!(
        rt.state
            .link_several_dialog
            .as_ref()
            .is_some_and(|d| !d.busy && !d.errors.is_empty()),
        "LinkSeveral must wait while existing peer links are still loading"
    );
    // Deliver empty peer-link snapshots for both LOCAL and STUDIO, then submit!
    rt.update(|s, _| s.apply_event(ClientEvent::PeerLinksLoaded(Vec::new())));
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PeerLinksLoaded(Vec::new()))
        .unwrap();
    settle(&mut rt);
    rt.update(|s, _| s.submit_link_several_dialog());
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
    assert!(shows(&rt, &format!("env-map-route/{STUDIO_ID}/learned:env-studio:https://192.168.1.50:3773")));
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
        created_at: None,
    }));
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ThreadUpdated(Box::new(waiting_thread)))
        .unwrap();
    settle(&mut rt);

    // 1. One button names the server; the others, and the settings, are in its menu.
    assert!(!shows(&rt, "rail-server") && !shows(&rt, "nav-server-menu"));
    click(&mut rt, "nav-server");
    assert!(shows(&rt, &format!("nav-server-item/{STUDIO_ID}")) && shows(&rt, "nav-settings"));
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "nav-server-menu"));

    // 2. Toolbar stays clean (no redundant toolbar environment switcher pill); focusing STUDIO
    //    directly hot-swaps with 0 reconnects.
    assert!(!shows(&rt, "toolbar-env-switcher"));
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, None));
    });
    settle(&mut rt);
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
    assert!(shows(&rt, &format!("draft-hero-env-opt/{STUDIO_ID}")));
    assert!(
        shows_text(&rt, "Dev MacBook Pro") && shows_text(&rt, "Build Mac Studio"),
        "Run new thread on popover must render visible environment labels inside each row"
    );
    click(&mut rt, &format!("draft-hero-env-opt/{LOCAL_ID}"));
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(rt.state.is_active_thread_draft_hero());
    assert_eq!(to_markdown(&rt.state.composer), "Check GPU shader cache");

    // 4. Hub environment switcher bar renders on host-scoped Automations and Usage, while
    //    Pull Requests & Issues unifies all connected servers without a top environment bar
    //    (matching Electron). Switching focus must not reorder the pills under the user's cursor.
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    assert!(
        !shows(&rt, "hub-env-bar"),
        "Pull Requests & Issues should unify all environments without a top hub-env-bar"
    );
    for tab in [WorkspaceTab::Automations, WorkspaceTab::Usage] {
        rt.update(move |s, _| s.switch_tab(tab));
        settle(&mut rt);
        assert!(shows(&rt, "hub-env-bar"), "hub env bar should show on {tab:?}");
        assert!(shows(&rt, &format!("hub-env-pill/{LOCAL_ID}")));
        assert!(shows(&rt, &format!("hub-env-pill/{STUDIO_ID}")));
    }
    let pill_order_before: Vec<String> = rt
        .state
        .connected_environment_summaries()
        .into_iter()
        .map(|e| e.environment_id)
        .collect();
    let local_x_before = rt.find(&format!("hub-env-pill/{LOCAL_ID}")).unwrap().0;
    let studio_x_before = rt.find(&format!("hub-env-pill/{STUDIO_ID}")).unwrap().0;
    click(&mut rt, &format!("hub-env-pill/{STUDIO_ID}"));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    let pill_order_after_studio: Vec<String> = rt
        .state
        .connected_environment_summaries()
        .into_iter()
        .map(|e| e.environment_id)
        .collect();
    assert_eq!(
        pill_order_after_studio, pill_order_before,
        "switching environments in Usage must not reorder environment pills"
    );
    let local_x_after = rt.find(&format!("hub-env-pill/{LOCAL_ID}")).unwrap().0;
    let studio_x_after = rt.find(&format!("hub-env-pill/{STUDIO_ID}")).unwrap().0;
    assert_eq!(
        local_x_before < studio_x_before,
        local_x_after < studio_x_after,
        "environment pill left-to-right order must stay fixed across focus switches"
    );
    click(&mut rt, &format!("hub-env-pill/{LOCAL_ID}"));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    click(&mut rt, &format!("hub-env-pill/{STUDIO_ID}"));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    let pill_order_roundtrip: Vec<String> = rt
        .state
        .connected_environment_summaries()
        .into_iter()
        .map(|e| e.environment_id)
        .collect();
    assert_eq!(pill_order_roundtrip, pill_order_before);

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

// ---------------------------------------------------------------------------
// Adversarial review regression suites (Suites 1, 2, 4, 5)
// ---------------------------------------------------------------------------

struct TempDraftDir(std::path::PathBuf);

impl TempDraftDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("r3-multi-env-drafts-{}", uuid::Uuid::new_v4())))
    }
}

impl Drop for TempDraftDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Regression Suite 1: Disk-backed `DraftKeeper` hot-swap + quit/restart round-trip verifying
/// zero cross-environment draft overwrite or loss.
#[test]
fn disk_backed_draft_keeper_hot_swap_and_quit_restart_never_cross_overwrite_or_lose_drafts() {
    let dir = TempDraftDir::new();
    let (mut rt, _local_sent) = two_live_environments();

    // Seed a pre-existing disk draft for STUDIO so we verify first-focus hydration too!
    let studio_disk_key = format!("{STUDIO_ID}@connect:acct-1");
    {
        let mut files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
        let mut seeded = crate::saved_drafts::ServerDrafts::default();
        seeded.composers.insert(
            "studio-1".to_owned(),
            crate::saved_drafts::SavedDraft {
                markdown: "Pre-existing studio disk draft".to_owned(),
                ..Default::default()
            },
        );
        files.save(&studio_disk_key, seeded);
        files.finish();
    }

    // Bind DraftKeeper on LOCAL and write a draft.
    rt.update(|s, _| {
        s.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
        s.restore_drafts();
        assert!(s.keeps_drafts(), "DraftKeeper must be active on LOCAL");
        write(s, "Local MacBook draft");
        s.save_drafts();
    });
    settle(&mut rt);

    // Hot-swap to STUDIO: must flush LOCAL, rebind DraftKeeper to STUDIO, and hydrate STUDIO's
    // pre-existing disk draft!
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, Some("studio-1".to_owned())));
        assert!(s.keeps_drafts(), "DraftKeeper must rebind and stay active on STUDIO");
    });
    settle(&mut rt);
    assert_eq!(
        to_markdown(&rt.state.composer),
        "Pre-existing studio disk draft",
        "STUDIO's disk draft must hydrate on first focus"
    );

    // Edit STUDIO's composer and flush via `save_drafts()` + `poll_drafts`.
    rt.update(|s, tx| {
        write(s, "Updated Studio draft after hot-swap");
        s.poll_drafts(tx);
        s.save_drafts();
        s.draft_keeper.files.finish();
    });
    settle(&mut rt);

    // Verify LOCAL's disk drafts were NOT overwritten by STUDIO's composer!
    let files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
    let local_on_disk = files.of(LOCAL_ID);
    assert_eq!(
        local_on_disk
            .composers
            .get("local-1")
            .map(|d| d.markdown.as_str()),
        Some("Local MacBook draft"),
        "LOCAL's disk draft must never be overwritten by STUDIO's DraftKeeper poll"
    );
    let studio_on_disk = files.of(&studio_disk_key);
    assert_eq!(
        studio_on_disk
            .composers
            .get("studio-1")
            .map(|d| d.markdown.as_str()),
        Some("Updated Studio draft after hot-swap"),
        "STUDIO's disk draft must save under STUDIO's own key"
    );

    // Simulate a background draft change on pooled LOCAL (e.g. returned message) and quit!
    rt.update(|s, _| {
        s.other_servers
            .get_mut_pub(LOCAL_ID)
            .unwrap()
            .live
            .composer_content
            .markdown = "Local draft updated before quit".to_owned();
        s.on_app_quit();
    });

    // Fresh restart: connect to LOCAL and STUDIO and confirm both drafts survive on disk.
    let mut fresh_local = AppState::new(false);
    fresh_local.environment = env_descriptor(LOCAL_ID, "Dev MacBook Pro", "darwin");
    fresh_local.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    fresh_local.selected_thread = Some("local-1".to_owned());
    fresh_local.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
    fresh_local.restore_drafts();
    assert_eq!(
        to_markdown(&fresh_local.composer),
        "Local draft updated before quit",
        "pooled LOCAL draft flushed by on_app_quit must restore after restart"
    );

    let mut fresh_studio = AppState::new(false);
    fresh_studio.environment = env_descriptor(STUDIO_ID, "Build Mac Studio", "darwin");
    fresh_studio.connection = ConnectionState::Connected {
        base_url: "https://192.168.1.50:3773".to_owned(),
        ws_live: true,
    };
    fresh_studio.connected_via_t3_connect = true;
    fresh_studio.persisted.cloud_account = Some(account());
    fresh_studio.selected_thread = Some("studio-1".to_owned());
    fresh_studio.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
    fresh_studio.restore_drafts();
    assert_eq!(
        to_markdown(&fresh_studio.composer),
        "Updated Studio draft after hot-swap",
        "focused STUDIO draft flushed by on_app_quit must restore after restart"
    );
}

/// Regression Suite 2: Failed/cancelled additive connect, `Reach::Connecting` focus guard,
/// Hide/Disable/Remove/Local-Off/Disconnect unsaved-work guards, sign-out/SessionRevoked token
/// scrubbing, and versioned legacy migration non-resurrection.
#[test]
fn failed_cancelled_additive_connect_and_guards_preserve_pooled_environments_and_unsaved_work() {
    let (mut rt, local_sent) = two_live_environments();

    // Put unsaved file edits on BOTH focused LOCAL and pooled STUDIO.
    rt.update(|s, _| {
        s.unsaved_files.insert(
            ("/repo/local".to_owned(), "src/lib.rs".to_owned()),
            UnsavedFile {
                text: "local edit".to_owned(),
                replaces: vec!["r1".to_owned()],
            },
        );
        s.other_servers
            .get_mut_pub(STUDIO_ID)
            .unwrap()
            .live
            .unsaved_files
            .insert(
                ("/repo/studio".to_owned(), "src/bench.rs".to_owned()),
                UnsavedFile {
                    text: "studio edit".to_owned(),
                    replaces: vec!["r2".to_owned()],
                },
            );
    });
    settle(&mut rt);

    // 1. Open `+ Add environment` modal and submit an invalid URL via Enter (`submit_connect_modal`).
    rt.update(|s, _| {
        s.open_add_environment_modal();
        assert!(s.connect_additive_mode);
        s.connect_tab = ConnectModalTab::Direct;
        s.server_url = rune::TextEdit::new("not a valid url :::");
        s.submit_connect_modal();
    });
    settle(&mut rt);
    assert!(rt.state.connect_error.is_some());
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(rt.state.connection.is_live());
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);
    assert!(rt.state.other_servers.get(STUDIO_ID).unwrap().live.unsaved_files.len() == 1);

    // 2. Submit invalid SSH host in additive mode: must preserve LOCAL + STUDIO.
    rt.update(|s, _| {
        s.connect_tab = ConnectModalTab::Ssh;
        s.ssh_host_input = rune::TextEdit::new("");
        s.submit_connect_modal();
    });
    settle(&mut rt);
    assert!(rt.state.connect_error.is_some());
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);

    // 3. Start a valid additive connect, then cancel it -> LOCAL + STUDIO stay live!
    rt.update(|s, _| {
        s.connect_tab = ConnectModalTab::Direct;
        s.server_url = rune::TextEdit::new("https://gpu.example.com");
        s.submit_connect_modal();
        assert!(s.pending_additive_bridge.is_some());
        assert!(s.is_connecting());
        s.cancel_connecting();
        assert!(s.pending_additive_bridge.is_none());
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(rt.state.connection.is_live());
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);

    // 4. `SessionRevoked` on pending additive bridge leaves LOCAL + STUDIO live & intact.
    rt.update(|s, _| {
        let (bridge, _cmd_rx, ev_tx) = crate::client::ServerBridge::recording_and_answering();
        s.pending_additive_bridge = Some(bridge);
        s.pending_additive_status = Some("Connecting to https://gpu.example.com".to_owned());
        ev_tx
            .send(ClientEvent::SessionRevoked("Token expired".to_owned()))
            .unwrap();
        assert!(s.poll_pending_additive_bridge());
        assert!(s.pending_additive_bridge.is_none());
        assert!(s.connect_error.is_some());
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(rt.state.connection.is_live());
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);

    // 5. Attempting to focus a `Reach::Connecting` server MUST be rejected (never drops to Disconnected).
    rt.update(|s, _| {
        let mut connecting_srv = crate::app::OtherServer::new(
            "env-connecting".to_owned(),
            "Connecting Box".to_owned(),
        );
        connecting_srv.reach = Reach::Connecting;
        s.other_servers.list_mut().push(connecting_srv);
        assert!(!s.focus_environment("env-connecting", None));
        s.other_servers.list_mut().retain(|o| o.id != "env-connecting");
    });
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);

    // 6. Hiding STUDIO from sidebar keeps it live in the pool with its unsaved work intact.
    rt.update(|s, _| s.set_server_listed(STUDIO_ID, false));
    settle(&mut rt);
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().reach, Reach::Live);
    assert_eq!(rt.state.other_servers.get(STUDIO_ID).unwrap().live.unsaved_files.len(), 1);
    rt.update(|s, _| s.set_server_listed(STUDIO_ID, true));

    // 7. Disable, Remove, Local-Off, and Disconnect MUST guard pooled & focused unsaved work!
    rt.update(|s, _| s.set_catalog_environment_enabled(STUDIO_ID, false));
    assert!(
        rt.state.pending_disconnect_confirm.is_some(),
        "disabling STUDIO with unsaved work must prompt before dropping it"
    );
    assert!(rt.state.other_servers.get(STUDIO_ID).is_some());
    rt.update(|s, _| s.cancel_disconnect());

    rt.update(|s, _| s.remove_catalog_environment(STUDIO_ID));
    assert!(
        rt.state.pending_disconnect_confirm.is_some(),
        "removing STUDIO with unsaved work must prompt before dropping it"
    );
    rt.update(|s, _| s.cancel_disconnect());

    rt.update(|s, _| s.set_local_environment_enabled(false));
    assert!(
        rt.state.pending_disconnect_confirm.is_some(),
        "turning off Local environment with unsaved work must prompt"
    );
    rt.update(|s, _| s.cancel_disconnect());

    // Clear LOCAL's unsaved work so ONLY pooled STUDIO has unsaved work -> Disconnect MUST still prompt!
    rt.update(|s, _| {
        s.unsaved_files.clear();
        s.disconnect_from_server();
    });
    let (_, summary) = rt
        .state
        .disconnect_prompt()
        .expect("disconnect_from_server must guard pooled STUDIO unsaved work");
    assert!(
        summary.contains("Build Mac Studio"),
        "disconnect summary should name pooled STUDIO unsaved work: {summary}"
    );
    rt.update(|s, _| s.cancel_disconnect());

    // 8. `SessionRevoked` on focused slot does NOT destroy live pooled environments, and scrubs
    //    matching catalog bearer tokens!
    rt.update(|s, _| {
        s.apply_event(ClientEvent::SessionRevoked("revoked".to_owned()));
    });
    settle(&mut rt);
    assert!(
        rt.state.other_servers.get(STUDIO_ID).is_some_and(|o| o.reach == Reach::Live),
        "SessionRevoked on focused slot must NOT wipe pooled live environments"
    );
    let local_cat = rt
        .state
        .persisted
        .environment_catalog
        .iter()
        .find(|e| e.environment_id == LOCAL_ID)
        .unwrap();
    assert!(
        matches!(&local_cat.routes[0].auth, RouteAuth::Bearer { token, .. } if token.is_empty()),
        "SessionRevoked must scrub catalog bearer token for the revoked environment"
    );

    // 9. T3 Connect sign-out broadcasts `DropCloudSessions` & prunes Relay / T3Connect routes.
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    rt.update(|s, _| {
        s.cloud_sign_out();
        s.apply_event(ClientEvent::CloudSignedOut);
    });
    assert!(
        commands(&rt.state.other_servers.wires[STUDIO_ID].0)
            .iter()
            .any(|c| matches!(c, ClientCommand::DropCloudSessions)),
        "cloud_sign_out must broadcast DropCloudSessions to pooled bridges"
    );
    assert!(
        !rt.state
            .persisted
            .environment_catalog
            .iter()
            .flat_map(|e| &e.routes)
            .any(|r| r.kind == RouteKind::Relay || matches!(r.auth, RouteAuth::T3Connect)),
        "signing out of T3 Connect must prune all Relay and RouteAuth::T3Connect routes"
    );

    // 10. Versioned legacy migration never resurrects a deleted catalog environment on restart.
    let mut persisted = PersistedState::default();
    persisted.saved_environments.push(SavedEnvironment {
        id: "env-del".to_owned(),
        label: "Deleted Host".to_owned(),
        base_url: "https://deleted.example.com".to_owned(),
        bearer_token: "tok".to_owned(),
        managed_local: false,
        paired_over_https: true,
    });
    migrate_legacy_to_catalog(&mut persisted);
    assert_eq!(persisted.catalog_migration_version, 1);
    assert_eq!(persisted.environment_catalog.len(), 1);
    persisted.environment_catalog.clear();
    migrate_legacy_to_catalog(&mut persisted);
    assert!(
        persisted.environment_catalog.is_empty(),
        "versioned migration must not resurrect deleted environments on restart"
    );
}

/// Regression Suite 4: Background streaming timeline gap prevention, delivery/upload/file-save
/// failures, pooled `ShellLoaded` preserving local draft threads, pooled search extra threads,
/// and `shown_workspace` reset on hot-swap refocus.
#[test]
fn background_events_preserve_drafts_prevent_sequence_gaps_and_reattach_workspace_on_refocus() {
    let (mut rt, local_sent) = two_live_environments();

    // Put STUDIO into focus briefly so we can populate a draft thread, cached timeline, uploading
    // attachment, and workspace state, then park STUDIO back into the background pool.
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, Some("studio-1".to_owned())));
        s.start_new_draft_thread();
        let draft_id = s.selected_thread.clone().unwrap();
        write(s, "Draft work on studio");
        s.select_thread("studio-1".to_owned());
        s.timelines.insert(
            "studio-1".to_owned(),
            vec![crate::protocol::TimelineItem::UserMessage {
                id: "u-1".to_owned(),
                message_id: "m-1".to_owned(),
                text: "Initial prompt".to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-27T11:00:00Z".to_owned(),
                automation: None,
            }],
        );
        s.thread_sequences.insert("studio-1".to_owned(), 10);
        s.composer_attachments.push(ComposerAttachment {
            local_id: "att-local-1".to_owned(),
            kind: "image".to_owned(),
            name: "shot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size_bytes: 128,
            status: ComposerAttachmentStatus::Uploading,
            preview: None,
            raw_bytes: None,
        });
        assert!(s.draft_threads.contains(&draft_id));
        // Park STUDIO back into pool by focusing LOCAL.
        assert!(s.focus_environment(LOCAL_ID, Some("local-1".to_owned())));
    });
    settle(&mut rt);

    let draft_id_on_studio = rt
        .state
        .other_servers
        .get(STUDIO_ID)
        .unwrap()
        .live
        .draft_threads
        .iter()
        .next()
        .cloned()
        .expect("STUDIO should retain draft thread in pool");

    // 1. Pooled `ShellLoaded` must NOT delete STUDIO's local draft thread!
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ShellLoaded(ShellSnapshot {
            projects: vec![project("p-studio", "studio-bench")],
            threads: vec![thread("studio-1", "p-studio", "Benchmark metal kernels", 11)],
            ..Default::default()
        }))
        .unwrap();
    settle(&mut rt);
    assert!(
        rt.state
            .other_servers
            .get(STUDIO_ID)
            .unwrap()
            .threads
            .iter()
            .any(|t| t.id == draft_id_on_studio),
        "pooled ShellLoaded must preserve local draft threads"
    );

    // 2. Streaming delta + sequence update on pooled STUDIO must NOT advance `thread_sequences`
    //    blindly — it must mark `studio-1` stale so refocusing fetches a gap-free snapshot!
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ThreadTextDelta {
            thread_id: "studio-1".to_owned(),
            target: "message".to_owned(),
            id: "a-1".to_owned(),
            mirror_item_id: None,
            chunk: "streaming chunk".to_owned(),
            done: false,
        })
        .unwrap();
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ThreadSequenceUpdated {
            thread_id: "studio-1".to_owned(),
            sequence: 18,
        })
        .unwrap();
    settle(&mut rt);
    {
        let studio = rt.state.other_servers.get(STUDIO_ID).unwrap();
        assert_eq!(
            studio.live.thread_sequences.get("studio-1"),
            Some(&10),
            "background ThreadSequenceUpdated must NOT advance cursor past applied timeline"
        );
        assert!(studio.live.stale_timeline_threads.contains("studio-1"));
    }

    // 3. Background `MessageDispatchFailed`, `AttachmentUploadReady`, `ProjectFileSaveFailed`, and
    //    `ThreadSearchResults` with extra settled threads all land in `server.live`!
    rt.update(|s, _| {
        s.search = rune::TextEdit::new("kernel");
        s.sync_sidebar_search();
    });
    settle(&mut rt);
    let studio_tx = &rt.state.other_servers.wires[STUDIO_ID].1;
    studio_tx
        .send(ClientEvent::MessageDispatchFailed {
            thread_id: "studio-1".to_owned(),
            message_id: "m-lost".to_owned(),
            draft: Box::new(crate::client::MessageDraft::text_only(
                crate::client::ComposerKind::Main,
                "Unsent background reply".to_owned(),
            )),
            error: "socket closed".to_owned(),
        })
        .unwrap();
    studio_tx
        .send(ClientEvent::AttachmentUploadReady {
            local_id: "att-local-1".to_owned(),
            attachment_id: "srv-att-99".to_owned(),
        })
        .unwrap();
    studio_tx
        .send(ClientEvent::ProjectFileSaveFailed {
            save: crate::client::FileSave {
                cwd: "/repo/studio".to_owned(),
                relative_path: "Cargo.toml".to_owned(),
                contents: std::sync::Arc::from("[package]\nname = \"bench\""),
                replaces: Some(vec!["rev-old".to_owned()]),
            },
            failure: crate::client::FileSaveFailure::Other("disk full".to_owned()),
        })
        .unwrap();
    let mut old_settled = thread("studio-old-1", "p-studio", "Old kernel tune", 5);
    old_settled.settled_at = Some("2026-12-20T00:00:00Z".into());
    studio_tx
        .send(ClientEvent::ThreadSearchResults {
            query: "kernel".to_owned(),
            matches: vec![crate::protocol::ThreadSearchMatch {
                thread_id: "studio-old-1".to_owned(),
                project_id: "p-studio".to_owned(),
                message_id: Some("msg-old-1".to_owned()),
                snippet: "kernel benchmark".to_owned(),
                ..Default::default()
            }],
            threads: vec![old_settled],
        })
        .unwrap();
    settle(&mut rt);

    // Pooled search extra thread must be discoverable via `find_thread` and `thread_elsewhere`.
    assert!(rt.state.other_servers.find_thread("studio-old-1").is_some());
    assert!(rt.state.thread_elsewhere(STUDIO_ID, "studio-old-1").is_some());

    // Focus STUDIO and verify every background state update arrived cleanly + stale timeline evicted!
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, Some("studio-1".to_owned())));
    });
    settle(&mut rt);
    assert!(
        !rt.state.thread_sequences.contains_key("studio-1"),
        "stale sequence cursor must be cleared on focus so worker fetches a complete snapshot"
    );
    assert!(
        commands(&rt.state.other_servers.wires[STUDIO_ID].0)
            .iter()
            .any(|c| matches!(c, ClientCommand::SelectThread(tid) if tid == "studio-1")),
        "focusing STUDIO with a background-stale active thread must re-subscribe via SelectThread"
    );
    assert!(
        to_markdown(&rt.state.composer).contains("Unsent background reply"),
        "background MessageDispatchFailed draft must be returned to the composer on focus"
    );
    assert!(
        rt.state.composer_attachments.iter().any(|a| {
            a.local_id == "att-local-1"
                && a.status == ComposerAttachmentStatus::Ready("srv-att-99".to_owned())
        }),
        "background AttachmentUploadReady must update attachment status"
    );
    assert_eq!(
        rt.state
            .unsaved_files
            .get(&("/repo/studio".to_owned(), "Cargo.toml".to_owned()))
            .map(|u| u.text.as_str()),
        Some("[package]\nname = \"bench\""),
        "background ProjectFileSaveFailed must preserve edit in unsaved_files"
    );

    // 4. Returning to LOCAL resets `shown_workspace` and re-syncs workspace/terminals!
    forget(&local_sent);
    rt.update(|s, _| {
        s.other_servers
            .get_mut_pub(LOCAL_ID)
            .unwrap()
            .projects[0]
            .workspace_root = "/repo/r3".to_owned();
        assert!(s.focus_environment(LOCAL_ID, Some("local-1".to_owned())));
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.shown_workspace.cwd.as_deref(),
        Some("/repo/r3"),
        "sync_active_workspace must re-bind workspace after hot-swap"
    );
    assert!(
        commands(&local_sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::TerminalAttach(_) | ClientCommand::RefreshVcsStatus { .. })),
        "refocusing LOCAL must re-attach terminals and workspace status"
    );
}

/// Regression Suite 5: Hub switcher preserves `PullRequests`/`Automations`/`Usage` tab, Access
/// Settings clears `last_created_pairing` & `confirming_revoke_others` on env switch, frozen
/// pending peer-link dialog rejects mid-flight mutations & wrong senders, `trouble_rank` chooses
/// worse health & preserves asymmetric links, and `PrJob` is bound to its environment.
#[test]
fn hub_tab_preservation_access_clearing_frozen_peer_link_trouble_rank_and_pr_job_binding() {
    let (mut rt, _local_sent) = two_live_environments();

    // 1. Hub switcher preserves Automations and Usage tabs across env switches; PullRequests
    //    unifies all live servers without a hub env bar and still preserves the tab on focus swap.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::PullRequests);
        assert!(s.focus_environment(LOCAL_ID, None));
    });
    settle(&mut rt);
    assert!(!shows(&rt, "hub-env-bar"));
    rt.update(|s, _| assert!(s.focus_environment(STUDIO_ID, None)));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);

    for tab in [WorkspaceTab::Automations, WorkspaceTab::Usage] {
        rt.update(move |s, _| {
            s.switch_tab(tab);
            assert!(s.focus_environment(LOCAL_ID, None));
        });
        settle(&mut rt);
        click(&mut rt, &format!("hub-env-pill/{STUDIO_ID}"));
        assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
        assert_eq!(
            rt.state.active_tab, tab,
            "clicking hub env switcher on {tab:?} must keep {tab:?} active instead of kicking to Chat"
        );
    }

    // 2. Access Settings clears `last_created_pairing` and `confirming_revoke_others` on env switch!
    rt.update(|s, _| {
        s.last_created_pairing = Some(crate::protocol::AuthPairingCredentialResult {
            id: "pair-1".to_owned(),
            credential: "SECRET-PAIR-CODE".to_owned(),
            label: Some("Laptop".to_owned()),
            expires_at: "2026-12-28T00:00:00Z".to_owned(),
            purpose: None,
            access: None,
        });
        s.confirming_revoke_others = true;
        assert!(s.focus_environment(LOCAL_ID, None));
    });
    assert!(rt.state.last_created_pairing.is_none());
    assert!(!rt.state.confirming_revoke_others);

    // 3. Frozen pending peer-link dialog resists mid-flight target/access mutation & wrong sender!
    rt.update(|s, _| {
        s.open_link_environment_dialog(LOCAL_ID.to_owned(), Some(STUDIO_ID.to_owned()));
        let d = s.peer_link_dialog.as_mut().unwrap();
        assert_eq!(d.access, PeerLinkAccess::ApprovalRequired);
        assert!(!d.also_link_back);
        d.access = PeerLinkAccess::ReadOnly;
        s.submit_link_environment_dialog();
        assert!(s.peer_link_dialog.as_ref().unwrap().busy);
        // Simulate hostile/accidental mutation of UI fields while request is in flight.
        let d = s.peer_link_dialog.as_mut().unwrap();
        d.target_env_id = Some("env-hijacked".to_owned());
        d.access = PeerLinkAccess::FullAccess;
        d.also_link_back = true;
    });
    settle(&mut rt);

    let studio_cmds = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    let mint_req = studio_cmds
        .iter()
        .find_map(|c| match c {
            ClientCommand::MintPeerLinkPairingCode { request_id, access }
                if access == "read-only" =>
            {
                Some(*request_id)
            }
            _ => None,
        })
        .expect("STUDIO must be asked to mint a read-only pairing code");

    // A spoofed/wrong sender replying with the same request_id must be ignored!
    rt.update(|s, _| {
        s.handle_peer_link_code_minted(
            "env-hijacked",
            mint_req,
            Ok("SPOOFED-CODE".to_owned()),
        );
    });
    assert!(
        rt.state.peer_link_dialog.as_ref().is_some_and(|d| d.busy),
        "wrong sender env_id must be rejected"
    );

    // The legitimate sender (STUDIO) completes minting -> LinkPeerEnvironment MUST use the
    // snapshotted ReadOnly access and STUDIO_ID target, ignoring the mutated dialog fields!
    let local_sent_ref = {
        let (bridge, rx, _tx) = crate::client::ServerBridge::recording_and_answering();
        rt.state.bridge = Some(bridge);
        rx
    };
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PeerLinkPairingCodeMinted {
            request_id: mint_req,
            result: Ok("LEGIT-RO-CODE".to_owned()),
        })
        .unwrap();
    settle(&mut rt);
    let sent_after_mint = commands(&local_sent_ref);
    assert!(
        sent_after_mint.iter().any(|c| matches!(
            c,
            ClientCommand::LinkPeerEnvironment {
                access,
                expected_environment_id,
                pairing_code,
                ..
            } if access == "read-only"
                && expected_environment_id.as_deref() == Some(STUDIO_ID)
                && pairing_code == "LEGIT-RO-CODE"
        )),
        "in-flight peer link must honor immutable submit-time snapshot, got: {sent_after_mint:?}"
    );
    rt.update(|s, _| s.close_peer_link_dialogs());

    // 4. `trouble_rank` picks the WORSE health on bidirectional edges, and asymmetric access levels
    //    do NOT collapse into a single edge!
    let healthy = PeerLinkHealth::Reachable {
        expires_in_days: None,
    };
    let expiring = PeerLinkHealth::Reachable {
        expires_in_days: Some(2),
    };
    let failing = PeerLinkHealth::Failing {
        detail: "refused".to_owned(),
    };
    assert_eq!(
        crate::ui::environments_map::combine_peer_edge_health(
            healthy.clone(),
            Some(PeerLinkHealth::Expired)
        ),
        PeerLinkHealth::Expired
    );
    assert_eq!(
        crate::ui::environments_map::combine_peer_edge_health(expiring, Some(failing.clone())),
        failing
    );
    let link_ro = PeerLinkSummary {
        environment_id: STUDIO_ID.to_owned(),
        label: "Build Mac Studio".to_owned(),
        access: "read-only".to_owned(),
        status: "reachable".to_owned(),
        ..Default::default()
    };
    let link_full = PeerLinkSummary {
        environment_id: LOCAL_ID.to_owned(),
        label: "Dev MacBook Pro".to_owned(),
        access: "full-access".to_owned(),
        status: "reachable".to_owned(),
        ..Default::default()
    };
    assert!(
        !crate::ui::environments_map::can_collapse_bidirectional_link(&link_ro, &link_full),
        "asymmetric access levels must remain separate directed edges"
    );
    assert!(crate::ui::environments_map::can_collapse_bidirectional_link(
        &link_ro,
        &PeerLinkSummary {
            access: "read-only".to_owned(),
            ..link_full.clone()
        }
    ));

    // Also confirm Map renders an unconnected synthetic peer node AND separate edges for asymmetric links.
    rt.update(|s, _| {
        s.peer_links = vec![
            link_ro.clone(),
            PeerLinkSummary {
                environment_id: "env-external".to_owned(),
                label: "External GPU Box".to_owned(),
                access: "approval-required".to_owned(),
                status: "reachable".to_owned(),
                ..Default::default()
            },
        ];
        s.other_servers.get_mut_pub(STUDIO_ID).unwrap().live.peer_links = vec![link_full.clone()];
        s.persisted.environments_view_mode = EnvironmentsViewMode::Map;
        s.settings_tab = SettingsTab::Connections;
        s.open_modal(ActiveModal::Settings);
    });
    settle(&mut rt);
    assert!(shows(&rt, "env-map-node/env-external"), "unconnected peer target must synthesize a map node");
    assert!(shows(&rt, &format!("env-map-link/{LOCAL_ID}/{STUDIO_ID}")));
    assert!(shows(&rt, &format!("env-map-link/{STUDIO_ID}/{LOCAL_ID}")));
}

#[test]
fn hot_swap_clears_handoff_unsubscribes_suggestions_and_routes_background_tier2_tier3_events() {
    let (mut rt, local_sent) = two_live_environments();

    // 1. Background `ShellLoaded` on STUDIO_ID carries `older_settled`; focusing STUDIO_ID preserves it.
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ShellLoaded(ShellSnapshot {
            snapshot_sequence: 7,
            projects: vec![project("p-studio", "studio")],
            threads: vec![thread("studio-1", "p-studio", "Studio thread", 11)],
            archived_threads: Vec::new(),
            older_settled: Some(crate::protocol::OlderSettledSummary {
                before: "2026-12-01T00:00:00Z".to_owned(),
                as_of_sequence: 7,
                counts: vec![crate::protocol::OlderSettledCount {
                    project_id: "p-studio".to_owned(),
                    count: 14,
                }],
            }),
            ..Default::default()
        }))
        .expect("studio wire alive");
    settle(&mut rt);

    // 2. Start prompt suggestion subscription and handoff dialog on LOCAL_ID, then hot-swap to STUDIO_ID.
    rt.update(|s, _| {
        s.prompt_suggestion_subscribed_thread = Some("local-1".to_owned());
        s.thread_handoff_dialog = Some(crate::app::ThreadHandoffDialogState {
            thread_id: "local-1".to_owned(),
            turn_item_id: None,
            loading: false,
            submitting: false,
            error: None,
            options: Vec::new(),
            selected_env_id: None,
            selected_project_id: None,
        });
    });
    forget(&local_sent);

    rt.update(|s, _| {
        s.focus_environment(STUDIO_ID, None);
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert!(rt.state.thread_handoff_dialog.is_none());
    assert_eq!(rt.state.unloaded_older_settled_count(), 14);
    assert!(
        commands(&local_sent).iter().any(|c| matches!(
            c,
            ClientCommand::SubscribePromptSuggestion { thread_id: None }
        )),
        "hot-swap away from LOCAL_ID must unsubscribe outgoing prompt suggestion stream"
    );

    // 3. Start in-flight busy ops on STUDIO_ID, switch back to LOCAL_ID, and deliver completions
    //    to parked STUDIO_ID over its live background wire.
    rt.update(|s, _| {
        s.storage_cleanup_running = true;
        s.db_reclaiming = true;
        s.server_updating = true;
        s.server_release_checking = true;
        s.wrapped_loading = true;
        s.workflow_defs.saving = true;
        s.thread_agent_tools_loading.insert("studio-1".to_owned());
        s.focus_environment(LOCAL_ID, None);
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);

    let send_studio = |rt: &mut Runtime<AppState>, ev: ClientEvent| {
        rt.state.other_servers.wires[STUDIO_ID]
            .1
            .send(ev)
            .expect("studio wire alive");
        settle(rt);
    };
    send_studio(
        &mut rt,
        ClientEvent::StorageCleanupFinished(Err("done".to_owned())),
    );
    send_studio(&mut rt, ClientEvent::DatabaseSpaceReclaimed(Ok(())));
    send_studio(
        &mut rt,
        ClientEvent::ServerSelfUpdateStarted {
            result: Err("err".to_owned()),
        },
    );
    send_studio(
        &mut rt,
        ClientEvent::ServerReleaseChecked {
            spec: "latest".to_owned(),
            result: Ok(None),
        },
    );
    send_studio(
        &mut rt,
        ClientEvent::WrappedHistoryLoaded(Err("offline".to_owned())),
    );
    send_studio(
        &mut rt,
        ClientEvent::WorkflowDefinitionSaved {
            name: "triage.ts".to_owned(),
            result: Err("err".to_owned()),
        },
    );
    send_studio(
        &mut rt,
        ClientEvent::AgentToolsLoaded {
            thread_id: "studio-1".to_owned(),
            result: Ok(Box::new(crate::protocol::AgentToolsList::default())),
        },
    );

    // Focus back to STUDIO_ID: every busy flag must have cleared cleanly.
    rt.update(|s, _| {
        s.focus_environment(STUDIO_ID, None);
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert!(!rt.state.storage_cleanup_running);
    assert!(!rt.state.db_reclaiming);
    assert!(!rt.state.server_updating);
    assert!(!rt.state.server_release_checking);
    assert!(!rt.state.wrapped_loading);
    assert!(!rt.state.workflow_defs.saving);
    assert!(!rt.state.thread_agent_tools_loading.contains("studio-1"));
}

#[test]
fn unified_prs_and_issues_merge_dedup_filter_by_server_and_route_rpcs() {
    use crate::protocol::{
        IssueEntry, IssueListResult, IssueState, PullRequestActor, PullRequestDetail,
        PullRequestEntry, PullRequestListResult,
    };

    let (mut rt, local_sent) = two_live_environments();

    let make_pr = |project_id: &str,
                   project_title: &str,
                   repo: &str,
                   number: u64,
                   title: &str,
                   author: &str| PullRequestEntry {
        project_id: project_id.to_owned(),
        project_title: project_title.to_owned(),
        host: "github.com".to_owned(),
        repository: repo.to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/{repo}/pull/{number}"),
        state: "open".to_owned(),
        author: Some(Box::new(PullRequestActor {
            login: author.to_owned(),
            name: None,
        })),
        head_branch: format!("feat/{number}"),
        base_branch: "main".to_owned(),
        checks_state: Some("passing".to_owned()),
        mergeability: "clean".to_owned(),
        created_at: format!("2026-12-28T0{}:00:00Z", number % 10),
        updated_at: format!("2026-12-28T0{}:00:00Z", number % 10),
        ..Default::default()
    };

    let make_issue = |project_id: &str,
                      project_title: &str,
                      scope: &str,
                      key: &str,
                      title: &str| IssueEntry {
        project_id: project_id.to_owned(),
        project_title: project_title.to_owned(),
        tracker: "github".to_owned(),
        scope: scope.to_owned(),
        key: key.to_owned(),
        display_key: format!("#{key}"),
        title: title.to_owned(),
        url: format!("https://github.com/{scope}/issues/{key}"),
        state: IssueState {
            category: "open".to_owned(),
            name: "Open".to_owned(),
        },
        ..Default::default()
    };

    // Add a duplicate-titled project "r3" on STUDIO to verify `Title · Server` disambiguation.
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::ShellLoaded(ShellSnapshot {
            projects: vec![
                project("p-studio", "studio-bench"),
                project("p-studio-r3", "r3"),
            ],
            threads: vec![
                thread("studio-1", "p-studio", "Benchmark metal kernels", 11),
                thread("studio-2", "p-studio", "Build release artifacts", 9),
            ],
            ..Default::default()
        }))
        .expect("studio shell wire alive");
    settle(&mut rt);

    // Feed PRs and Issues to LOCAL (focused) and STUDIO (pooled live), including a shared PR #200
    // for the same repository (`acme/r3`) checked out on both servers.
    let local_pr = make_pr("p-r3", "r3", "acme/r3", 100, "Local unique PR", "demo");
    let shared_pr_local = make_pr("p-r3", "r3", "acme/r3", 200, "Shared PR", "demo");
    let shared_pr_studio = make_pr("p-studio-r3", "r3", "acme/r3", 200, "Shared PR", "demo");
    let studio_pr = make_pr(
        "p-studio",
        "studio-bench",
        "acme/studio",
        300,
        "Studio unique PR",
        "demo",
    );

    let local_issue = make_issue("p-r3", "r3", "acme/r3", "11", "Local unique issue");
    let studio_issue = make_issue("p-studio", "studio-bench", "acme/studio", "22", "Studio unique issue");

    rt.update(|s, _| {
        s.apply_event(ClientEvent::PullRequestsLoaded {
            result: PullRequestListResult {
                entries: vec![local_pr.clone(), shared_pr_local.clone()],
                viewers: std::collections::HashMap::from([(
                    "github.com".to_owned(),
                    "demo".to_owned(),
                )]),
                ..Default::default()
            },
            merge: false,
            refresh_epoch: 0,
            next_page: None,
        });
        s.apply_event(ClientEvent::IssuesLoaded {
            result: IssueListResult {
                entries: vec![local_issue.clone()],
            },
            merge: false,
            refresh_epoch: 0,
        });
    });
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PullRequestsLoaded {
            result: PullRequestListResult {
                entries: vec![shared_pr_studio.clone(), studio_pr.clone()],
                viewers: std::collections::HashMap::from([(
                    "github.com".to_owned(),
                    "demo".to_owned(),
                )]),
                ..Default::default()
            },
            merge: false,
            refresh_epoch: 0,
            next_page: None,
        })
        .expect("studio pr wire alive");
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::IssuesLoaded {
            result: IssueListResult {
                entries: vec![studio_issue.clone()],
            },
            merge: false,
            refresh_epoch: 0,
        })
        .expect("studio issue wire alive");
    settle(&mut rt);

    // Switch to Pull requests & issues: no top hub-env-bar, all 3 deduplicated PRs visible.
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);

    assert!(!shows(&rt, "hub-env-bar"));
    assert!(shows(&rt, "pr-row/acme/r3-100"));
    assert!(shows(&rt, "pr-row/acme/r3-200"));
    assert!(shows(&rt, "pr-row/acme/studio-300"));
    assert_eq!(rt.state.active_pr_filter_count(), 0);

    // Open Filters popover: Server filter shows All servers + both live machines, and duplicate
    // project names ("r3") are disambiguated with ` · <Server>`.
    click(&mut rt, "pr-proj-dropdown-btn");
    assert!(shows(&rt, "pr-proj-dropdown-menu"));
    assert!(shows(&rt, "pr-env-filter-all"));
    assert!(shows(&rt, &format!("pr-env-filter/{LOCAL_ID}")));
    assert!(shows(&rt, &format!("pr-env-filter/{STUDIO_ID}")));
    assert!(
        shows_text(&rt, "r3 · Dev MacBook Pro") && shows_text(&rt, "r3 · Build Mac Studio"),
        "duplicate project titles across servers must be disambiguated with server name"
    );

    // Filter to Build Mac Studio only: hides LOCAL's #100, keeps STUDIO's #200 and #300.
    click(&mut rt, &format!("pr-env-filter/{STUDIO_ID}"));
    assert_eq!(rt.state.pr_filter_env_id.as_deref(), Some(STUDIO_ID));
    assert_eq!(rt.state.active_pr_filter_count(), 1);
    assert!(!shows(&rt, "pr-row/acme/r3-100"));
    assert!(shows(&rt, "pr-row/acme/r3-200"));
    assert!(shows(&rt, "pr-row/acme/studio-300"));
    assert!(shows_text(&rt, "Build Mac Studio"));

    // Close Filters popover, then click Clear in the Filtered strip to restore All servers.
    click(&mut rt, "pr-proj-dropdown-close");
    click(&mut rt, "pr-filter-clear");
    assert_eq!(rt.state.pr_filter_env_id, None);
    assert!(shows(&rt, "pr-row/acme/r3-100"));
    assert!(shows(&rt, "pr-row/acme/studio-300"));

    // Selecting STUDIO's unique PR #300 routes detail + comment RPCs straight to STUDIO's bridge
    // WITHOUT changing the focused environment (still LOCAL_ID).
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    click(&mut rt, "pr-row/acme/studio-300");
    rt.update(|s, tx| {
        s.poll_pr_page(10.0, tx);
        s.poll_pr_page(20.0, tx);
    });
    settle(&mut rt);

    assert_eq!(
        rt.state.environment.environment_id, LOCAL_ID,
        "inspecting a pooled PR must not hijack focused environment"
    );
    assert_eq!(
        rt.state
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.as_deref()),
        Some(STUDIO_ID)
    );
    let studio_cmds = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    let local_cmds = commands(&local_sent);
    assert!(
        studio_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequestDetail { number: 300, .. }
        )),
        "LoadPullRequestDetail for pooled PR #300 must route to STUDIO wire: studio={studio_cmds:?} local={local_cmds:?}"
    );
    assert!(
        !local_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequestDetail { number: 300, .. }
        )),
        "LOCAL bridge must not receive detail RPC for STUDIO PR #300"
    );

    // Deliver detail from STUDIO wire, then comment: CommentPullRequest routes to STUDIO only.
    let studio_detail = PullRequestDetail {
        project_id: "p-studio".to_owned(),
        repository: "acme/studio".to_owned(),
        number: 300,
        title: "Studio unique PR".to_owned(),
        state: "open".to_owned(),
        url: "https://github.com/acme/studio/pull/300".to_owned(),
        ..Default::default()
    };
    rt.state.other_servers.wires[STUDIO_ID]
        .1
        .send(ClientEvent::PullRequestDetailLoaded {
            key: studio_pr.key(),
            detail: Box::new(studio_detail),
        })
        .expect("studio detail wire alive");
    settle(&mut rt);

    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    rt.update(|s, _| {
        s.pr_comment.text = "LGTM from unified view".to_owned();
        s.send_pr_comment();
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(
        commands(&rt.state.other_servers.wires[STUDIO_ID].0)
            .iter()
            .any(|c| matches!(c, ClientCommand::CommentOnPullRequest { number: 300, .. })),
        "PR comment on pooled PR must route to STUDIO wire"
    );
    assert!(
        !commands(&local_sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::CommentOnPullRequest { .. })),
        "LOCAL bridge must not receive comment for STUDIO PR"
    );

    // Switch to Issues subtab: both LOCAL #11 and STUDIO #22 appear; clicking STUDIO #22 routes
    // LoadIssueDetail to STUDIO without changing focused env, while starting a thread focuses STUDIO.
    rt.update(|s, _| s.set_pr_issues_subtab(1));
    settle(&mut rt);
    assert!(shows(&rt, "issue-row/acme/r3-11"));
    assert!(shows(&rt, "issue-row/acme/studio-22"));

    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    click(&mut rt, "issue-row/acme/studio-22");
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert!(
        commands(&rt.state.other_servers.wires[STUDIO_ID].0)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadIssueDetail { issue_key, .. } if issue_key == "22")),
        "LoadIssueDetail for pooled issue #22 must route to STUDIO wire"
    );
    assert!(
        !commands(&local_sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadIssueDetail { .. })),
        "LOCAL bridge must not receive LoadIssueDetail for STUDIO issue"
    );

    // Starting a thread on STUDIO's issue cleanly focuses STUDIO.
    rt.update(|s, tx| {
        s.start_issue_thread_in_env(Some(STUDIO_ID.to_owned()), &studio_issue, tx);
    });
    settle(&mut rt);
    assert_eq!(
        rt.state.environment.environment_id, STUDIO_ID,
        "starting a thread from a pooled issue should focus its owning environment"
    );
}

#[test]
fn multi_env_deduplicates_shared_repos_and_scopes_pr_change_events() {
    use crate::protocol::{PullRequestRefresh, RepositoryIdentity};

    let (mut rt, local_sent) = two_live_environments();

    let repo_id = |key: &str| {
        Some(Box::new(RepositoryIdentity {
            canonical_key: key.to_owned(),
            provider: Some("github".to_owned()),
        }))
    };

    // Give LOCAL two repos (acme/shared + acme/local) and STUDIO two repos (acme/shared +
    // acme/studio). In "All servers" mode, LOCAL owns acme/shared so STUDIO only queries
    // acme/studio for PRs and excludes p-studio-shared for issues.
    rt.update(|s, _| {
        s.projects = vec![
            ProjectShell {
                id: "p-local-shared".to_owned(),
                title: "shared".to_owned(),
                workspace_root: "/work/shared".to_owned(),
                repository_identity: repo_id("github.com/acme/shared"),
                ..Default::default()
            },
            ProjectShell {
                id: "p-local-only".to_owned(),
                title: "local-only".to_owned(),
                workspace_root: "/work/local-only".to_owned(),
                repository_identity: repo_id("github.com/acme/local"),
                ..Default::default()
            },
        ]
        .into();
        if let Some(studio) = s.other_servers.get_mut_pub(STUDIO_ID) {
            studio.projects = vec![
                ProjectShell {
                    id: "p-studio-shared".to_owned(),
                    title: "shared".to_owned(),
                    workspace_root: "/studio/shared".to_owned(),
                    repository_identity: repo_id("github.com/ACME/SHARED"),
                    ..Default::default()
                },
                ProjectShell {
                    id: "p-studio-only".to_owned(),
                    title: "studio-only".to_owned(),
                    workspace_root: "/studio/only".to_owned(),
                    repository_identity: repo_id("github.com/acme/studio"),
                    ..Default::default()
                },
            ];
        }
        s.active_tab = WorkspaceTab::PullRequests;
        s.pr_issues_subtab = 0;
        s.pr_filter_env_id = None;
    });
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);

    rt.update(|s, _| s.refresh_prs_and_issues());
    let local_cmds = commands(&local_sent);
    let studio_cmds = commands(&rt.state.other_servers.wires[STUDIO_ID].0);

    // Every PR list batch uses limit 99 (so server delta cache stays enabled).
    let local_pr_loads: Vec<_> = local_cmds
        .iter()
        .filter_map(|c| match c {
            ClientCommand::LoadPullRequests {
                state,
                project_ids,
                limit,
                ..
            } => Some((state.as_str(), project_ids.clone(), *limit)),
            _ => None,
        })
        .collect();
    let studio_pr_loads: Vec<_> = studio_cmds
        .iter()
        .filter_map(|c| match c {
            ClientCommand::LoadPullRequests {
                state,
                project_ids,
                limit,
                ..
            } => Some((state.as_str(), project_ids.clone(), *limit)),
            _ => None,
        })
        .collect();
    assert_eq!(local_pr_loads.len(), 3);
    assert!(local_pr_loads.iter().all(|(_, ids, lim)| {
        *lim == 99 && ids == &vec!["p-local-shared".to_owned(), "p-local-only".to_owned()]
    }));
    assert_eq!(studio_pr_loads.len(), 3);
    assert!(
        studio_pr_loads
            .iter()
            .all(|(_, ids, lim)| *lim == 99 && ids == &vec!["p-studio-only".to_owned()]),
        "STUDIO must skip shared repo already owned by LOCAL: {studio_pr_loads:?}"
    );
    // First PR-page refresh pre-warms unloaded issues once (with cross-env dedup), and a second
    // PR-subtab refresh sends 0 LoadIssues even when the repo has 0 issues.
    assert!(local_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadIssues { exclude_project_ids, .. } if exclude_project_ids.is_empty()
    )));
    assert!(studio_cmds.iter().any(|c| matches!(
        c,
        ClientCommand::LoadIssues { exclude_project_ids, .. }
            if exclude_project_ids == &vec!["p-studio-shared".to_owned()]
    )));
    rt.update(|s, _| s.refresh_prs_and_issues());
    assert!(
        !commands(&local_sent).iter().any(|c| matches!(c, ClientCommand::LoadIssues { .. })),
        "subsequent PR-subtab refreshes must not re-query empty issues on LOCAL"
    );
    assert!(
        !commands(&rt.state.other_servers.wires[STUDIO_ID].0)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadIssues { .. })),
        "subsequent PR-subtab refreshes must not re-query empty issues on STUDIO"
    );

    // Issues refresh excludes p-studio-shared on STUDIO.
    rt.update(|s, _| s.refresh_issues());
    let local_issues = commands(&local_sent);
    let studio_issues = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    assert!(local_issues.iter().any(|c| matches!(
        c,
        ClientCommand::LoadIssues { exclude_project_ids, .. } if exclude_project_ids.is_empty()
    )));
    assert!(studio_issues.iter().any(|c| matches!(
        c,
        ClientCommand::LoadIssues { exclude_project_ids, .. }
            if exclude_project_ids == &vec!["p-studio-shared".to_owned()]
    )));

    // When STUDIO only has the shared repo (100% covered by LOCAL), STUDIO gets 0 PR & 0 Issue RPCs
    // in All-servers mode, and gets queried when explicitly selected via set_pr_filter_env.
    rt.update(|s, _| {
        if let Some(studio) = s.other_servers.get_mut_pub(STUDIO_ID) {
            studio.projects.retain(|p| p.id == "p-studio-shared");
        }
    });
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    rt.update(|s, _| {
        s.refresh_prs_and_issues();
        s.refresh_issues();
    });
    assert!(
        commands(&rt.state.other_servers.wires[STUDIO_ID].0).is_empty(),
        "fully-covered pooled server must receive 0 PR/issue RPCs in All-servers mode"
    );
    commands(&local_sent);
    rt.update(|s, _| s.set_pr_filter_env(Some(STUDIO_ID.to_owned())));
    let studio_scoped = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    assert!(
        studio_scoped.iter().any(|c| matches!(
            c,
            ClientCommand::LoadPullRequests { project_ids, .. }
                if project_ids == &vec!["p-studio-shared".to_owned()]
        )),
        "filtering specifically to STUDIO must query its shared repo: {studio_scoped:?}"
    );

    // Off-tab PullRequestsChanged on STUDIO refreshes ONLY STUDIO with state == "open" (0 calls to
    // LOCAL, 0 merged/closed calls).
    rt.update(|s, _| {
        s.pr_filter_env_id = None;
        if let Some(studio) = s.other_servers.get_mut_pub(STUDIO_ID) {
            studio.projects.push(ProjectShell {
                id: "p-studio-only".to_owned(),
                title: "studio-only".to_owned(),
                workspace_root: "/studio/only".to_owned(),
                repository_identity: repo_id("github.com/acme/studio"),
                ..Default::default()
            });
        }
        s.active_tab = WorkspaceTab::Chat;
        let ev = PullRequestRefresh::from_wire(&serde_json::json!({
            "revision": 7,
            "reason": "mutation",
            "scope": { "reference": { "projectId": "p-studio-only", "repository": "acme/studio", "number": 300 } }
        }))
        .unwrap();
        s.pull_requests_changed_in_env(Some(STUDIO_ID), &ev);
    });
    forget(&local_sent);
    forget(&rt.state.other_servers.wires[STUDIO_ID].0);
    let future = std::time::Instant::now() + std::time::Duration::from_secs(130);
    rt.update(|s, tx| {
        s.poll_pull_requests(future, tx);
    });
    assert!(
        commands(&local_sent).is_empty(),
        "PullRequestsChanged on STUDIO must never refresh LOCAL"
    );
    let studio_off_tab = commands(&rt.state.other_servers.wires[STUDIO_ID].0);
    assert_eq!(
        studio_off_tab
            .iter()
            .filter(|c| matches!(c, ClientCommand::LoadPullRequests { state, .. } if state == "open"))
            .count(),
        1
    );
    assert!(
        !studio_off_tab
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequests { state, .. } if state != "open")),
        "off-tab list refresh must only fetch open PRs: {studio_off_tab:?}"
    );
}

#[test]
fn hub_home_pill_only_shows_on_mismatch_and_menu_sets_home() {
    // 1. Single live server: main window omits `Home: ...`, and the top-right server menu omits
    //    `Set home` and `Hub home`.
    let (mut single, _sent) = live();
    single.environment = env_descriptor(LOCAL_ID, "Dev MacBook Pro", "darwin");
    single.persisted.primary_master_env_id = Some(LOCAL_ID.to_owned());
    single.switch_tab(WorkspaceTab::Master);
    let mut single_rt = runtime(single);
    assert!(
        !shows(&single_rt, "master-home-env-pill"),
        "single-machine Hub header must not duplicate the top-right machine name"
    );
    click(&mut single_rt, "nav-server");
    assert!(shows(&single_rt, "nav-server-menu"));
    assert!(!shows(&single_rt, &format!("nav-server-set-home/{LOCAL_ID}")));
    assert!(!shows_text(&single_rt, "Hub home"));

    // 2. Two live servers with matching home & focus: hidden in main window, switchable via the
    //    top-right server menu without changing focused server.
    let (mut rt, _local_sent) = two_live_environments();
    rt.update(|s, _| {
        s.persisted.primary_master_env_id = Some(LOCAL_ID.to_owned());
        s.switch_tab(WorkspaceTab::Master);
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(rt.state.home_master_env_id(), LOCAL_ID);
    assert!(
        !shows(&rt, "master-home-env-pill"),
        "main window hides Home pill when Hub home matches the top-right focused server"
    );

    click(&mut rt, "nav-server");
    assert!(shows(&rt, "nav-server-menu"));
    assert!(shows_text(&rt, "Hub home"));
    assert!(!shows(&rt, &format!("nav-server-set-home/{LOCAL_ID}")));
    assert!(shows(&rt, &format!("nav-server-set-home/{STUDIO_ID}")));

    click(&mut rt, &format!("nav-server-set-home/{STUDIO_ID}"));
    assert!(!shows(&rt, "nav-server-menu"));
    assert_eq!(
        rt.state.home_master_env_id(),
        STUDIO_ID,
        "clicking Set home in server menu must update Hub home"
    );
    assert_eq!(
        rt.state.environment.environment_id, LOCAL_ID,
        "clicking Set home on another server must not steal focus from the current server"
    );
    assert!(
        shows(&rt, "master-home-env-pill"),
        "main window must show Home pill once Hub home differs from the top-right focused server"
    );
    assert!(shows_text(&rt, "Home: Build Mac Studio"));

    // Clicking the mismatch pill cycles Hub home back to the focused server and hides itself.
    click(&mut rt, "master-home-env-pill");
    assert_eq!(rt.state.home_master_env_id(), LOCAL_ID);
    assert!(
        !shows(&rt, "master-home-env-pill"),
        "Home pill disappears once Hub home matches the focused server again"
    );

    // 3. Focusing the other server causes a mismatch; Set home on the focused server row in the
    //    top-right menu resolves it.
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, None));
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.home_master_env_id(), LOCAL_ID);
    assert!(shows(&rt, "master-home-env-pill"));
    assert!(shows_text(&rt, "Home: Dev MacBook Pro"));

    click(&mut rt, "nav-server");
    assert!(shows(&rt, &format!("nav-server-set-home/{STUDIO_ID}")));
    assert!(!shows(&rt, &format!("nav-server-set-home/{LOCAL_ID}")));
    click(&mut rt, &format!("nav-server-set-home/{STUDIO_ID}"));
    assert_eq!(rt.state.home_master_env_id(), STUDIO_ID);
    assert!(!shows(&rt, "master-home-env-pill"));

    // 4. Offline/missing pinned Hub home: pill surfaces the mismatch and clicking it recovers to
    //    the live focused server.
    rt.update(|s, _| {
        s.persisted.primary_master_env_id = Some("env-offline-home".to_owned());
    });
    settle(&mut rt);
    assert!(shows(&rt, "master-home-env-pill"));
    click(&mut rt, "master-home-env-pill");
    assert_eq!(rt.state.home_master_env_id(), STUDIO_ID);
    assert!(!shows(&rt, "master-home-env-pill"));
}

#[test]
fn multi_environment_nav_history_tracks_cross_server_hops_dropdown_switches_and_offline_targets() {
    let (mut rt, _local_sent) = two_live_environments();

    // Seed Studio's prior selected_thread = Some("studio-1") while focused on Local ("local-1"),
    // then clear nav_history so the first cross-server jump tests initial seeding.
    rt.update(|s, _| {
        s.other_servers.get_mut_pub(STUDIO_ID).unwrap().live.selected_thread =
            Some("studio-1".to_owned());
        s.nav_history.clear();
        s.nav_index = 0;
    });

    // 1. First jump from local-1 -> studio-2 must seed local-1 (NOT incoming Studio's old studio-1).
    rt.update(|s, _| {
        assert!(s.focus_environment(STUDIO_ID, Some("studio-2".to_owned())));
    });
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-2"));
    assert_eq!(
        rt.state.nav_history,
        vec![
            NavEntry::Thread("local-1".to_owned()),
            NavEntry::Thread("studio-2".to_owned()),
        ],
        "first cross-server jump must record outgoing thread, never incoming server's old thread"
    );
    rt.update(|s, tx| assert!(s.navigate_back_in_window(tx)));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, LOCAL_ID);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("local-1"));
    rt.update(|s, tx| assert!(s.navigate_forward_in_window(tx)));
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, STUDIO_ID);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-2"));

    // 2. Re-opening another server's ALREADY-selected thread must still record history and never
    //    skip the thread we just left.
    rt.update(|s, _| {
        assert!(s.focus_environment(LOCAL_ID, Some("local-1".to_owned())));
        s.select_thread("local-2".to_owned());
        // studio-2 is STILL Studio's `live.selected_thread`.
        assert!(s.focus_environment(STUDIO_ID, Some("studio-2".to_owned())));
    });
    settle(&mut rt);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-2"));
    rt.update(|s, tx| assert!(s.navigate_back_in_window(tx)));
    settle(&mut rt);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("local-2"),
        "Back from another server's already-selected thread must return to local-2, not skip it"
    );
    rt.update(|s, tx| assert!(s.navigate_forward_in_window(tx)));
    settle(&mut rt);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("studio-2"));

    // 3. Switching servers from the server dropdown while on PRs or Hub must NOT inject a phantom
    //    thread entry into nav_history.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::PullRequests);
        let history_before = s.nav_history.clone();
        let idx_before = s.nav_index;
        assert!(s.focus_environment(LOCAL_ID, None));
        assert_eq!(s.active_tab, WorkspaceTab::PullRequests);
        assert_eq!(
            s.nav_history, history_before,
            "switching server on PullRequests must not push a phantom thread"
        );
        assert_eq!(s.nav_index, idx_before);

        s.switch_tab(WorkspaceTab::Usage);
        assert!(s.navigate_thread_back());
        assert_eq!(s.active_tab, WorkspaceTab::PullRequests);

        s.switch_tab(WorkspaceTab::Master);
        let hub_history_before = s.nav_history.clone();
        let hub_idx_before = s.nav_index;
        assert!(s.focus_environment(STUDIO_ID, None));
        assert_eq!(s.active_tab, WorkspaceTab::Master);
        assert_eq!(
            s.nav_history, hub_history_before,
            "switching server on Hub must not push a phantom thread"
        );
        assert_eq!(s.nav_index, hub_idx_before);
    });

    // 4. Switching servers via dropdown while on Chat records the transition consistently even
    //    when the incoming server already has a selected_thread.
    rt.update(|s, _| {
        assert!(s.focus_environment(LOCAL_ID, Some("local-2".to_owned())));
        s.nav_history.clear();
        s.nav_index = 0;
        assert!(s.focus_environment(STUDIO_ID, None));
        assert_eq!(s.active_tab, WorkspaceTab::Chat);
        assert_eq!(s.selected_thread.as_deref(), Some("studio-2"));
        assert_eq!(
            s.nav_history,
            vec![
                NavEntry::Thread("local-2".to_owned()),
                NavEntry::Thread("studio-2".to_owned()),
            ]
        );
        assert!(s.navigate_thread_back());
        assert_eq!(s.environment.environment_id, LOCAL_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("local-2"));
    });

    // 5. Switching the draft hero's target environment must not pollute history with the target
    //    server's prior thread; Back must discard the empty draft and return to the origin thread.
    rt.update(|s, _| {
        s.nav_history.clear();
        s.nav_index = 0;
        s.start_new_draft_thread();
        let draft_local = s.selected_thread.clone().expect("local draft created");
        assert!(s.draft_threads.contains(&draft_local));
        s.switch_draft_environment(STUDIO_ID);
        assert_eq!(s.environment.environment_id, STUDIO_ID);
        let draft_studio = s.selected_thread.clone().expect("studio draft created");
        assert!(s.draft_threads.contains(&draft_studio));
        assert_eq!(
            s.nav_history,
            vec![
                NavEntry::Thread("local-2".to_owned()),
                NavEntry::Thread(draft_studio.clone()),
            ]
        );
        assert!(s.navigate_thread_back());
        assert_eq!(s.environment.environment_id, LOCAL_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("local-2"));
    });

    // 6. Offline and deleted remote threads are skipped cleanly without corrupting nav_index.
    rt.update(|s, _| {
        s.select_thread("local-1".to_owned());
        s.nav_history.clear();
        s.nav_index = 0;
        assert!(s.focus_environment(STUDIO_ID, Some("studio-2".to_owned())));
        assert!(s.focus_environment(LOCAL_ID, Some("local-2".to_owned())));
        assert_eq!(
            s.nav_history,
            vec![
                NavEntry::Thread("local-1".to_owned()),
                NavEntry::Thread("studio-2".to_owned()),
                NavEntry::Thread("local-2".to_owned()),
            ]
        );

        // Take Studio offline -> Back skips studio-2 and lands directly on local-1.
        s.other_servers.get_mut_pub(STUDIO_ID).unwrap().reach = Reach::Offline;
        assert!(s.navigate_thread_back());
        assert_eq!(s.environment.environment_id, LOCAL_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("local-1"));
        assert_eq!(s.nav_index, 0);

        // Bring Studio back live -> Forward from local-1 visits studio-2 again.
        s.other_servers.get_mut_pub(STUDIO_ID).unwrap().reach = Reach::Live;
        assert!(s.navigate_thread_forward());
        assert_eq!(s.environment.environment_id, STUDIO_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("studio-2"));
        assert!(s.navigate_thread_forward());
        assert_eq!(s.environment.environment_id, LOCAL_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("local-2"));

        // Soft-deleted remote thread is also skipped even when server is live.
        if let Some(t) = s
            .other_servers
            .get_mut_pub(STUDIO_ID)
            .unwrap()
            .threads
            .iter_mut()
            .find(|t| t.id == "studio-2")
        {
            t.deleted_at = Some("2026-12-30T00:00:00Z".into());
        }
        assert!(s.navigate_thread_back());
        assert_eq!(s.environment.environment_id, LOCAL_ID);
        assert_eq!(s.selected_thread.as_deref(), Some("local-1"));
    });
}

fn ssh_saved(user: &str, host: &str, env_id: &str, token: &str) -> SavedSshTarget {
    SavedSshTarget {
        host: host.to_owned(),
        user: Some(user.to_owned()),
        ssh_port: Some(22),
        remote_port: 3773,
        label: Some("Studio over SSH".to_owned()),
        environment_id: Some(env_id.to_owned()),
        bearer_token: token.to_owned(),
    }
}

#[test]
fn forgetting_an_ssh_server_removes_every_copy_of_its_route_and_token() {
    use crate::app::env_catalog::make_ssh_route;
    use crate::ssh::SshTunnelTarget;

    const BOX: &str = "env-box";
    let dir = TempDraftDir::new();
    let path = dir.0.join("state.json");
    let creds = rune::credentials::Credentials::memory();

    let (mut rt, _sent) = two_live_environments();
    rt.update(|s, _| {
        s.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.0.join("drafts"));
        // One server is only reached over SSH, and another over the same host and T3 Connect.
        s.persisted.saved_ssh_targets = vec![
            ssh_saved("dev", "box", BOX, "SSH-TOKEN-SAVED"),
            ssh_saved("dev", "other", "env-other", "SSH-TOKEN-OTHER"),
        ];
        s.persisted.environment_catalog.push(CatalogEnvironment {
            environment_id: BOX.to_owned(),
            label: "Box".to_owned(),
            enabled: true,
            routes: vec![make_ssh_route(ssh_saved("dev", "box", BOX, "SSH-TOKEN-CATALOG"))],
            ..Default::default()
        });
        let studio = s.persisted.environment_catalog.iter_mut().find(|e| e.environment_id == STUDIO_ID);
        studio.unwrap().routes.push(make_ssh_route(ssh_saved("dev", "box", STUDIO_ID, "SSH-TOKEN-STUDIO")));
        s.persisted.hidden_servers.push(BOX.to_owned());
    });
    settle(&mut rt);
    assert!(rt.state.other_servers.get(BOX).is_some(), "r3 follows it");
    crate::storage::save_state_with_store(&path, &rt.state.persisted, &creds).unwrap();
    let vault = crate::storage::vault_contents(&creds);
    for token in ["SSH-TOKEN-SAVED", "SSH-TOKEN-CATALOG", "SSH-TOKEN-STUDIO", "SSH-TOKEN-OTHER"] {
        assert!(vault.contains(token), "{token} is kept until then");
    }

    let target = SshTunnelTarget::parse("dev@box", "22", "3773").unwrap();
    let box_key = format!("{BOX}@ssh:dev@box:22:3773");
    rt.update(|s, _| {
        let mut drafts = crate::saved_drafts::ServerDrafts::default();
        drafts.composers.insert(
            "t".to_owned(),
            crate::saved_drafts::SavedDraft { markdown: "words".to_owned(), ..Default::default() },
        );
        s.draft_keeper.files.save(&box_key, drafts);
        s.remove_saved_ssh_target(&target);
    });
    settle(&mut rt);

    let s = &rt.state;
    let is_left = |r: &CatalogRoute| r.ssh_target.as_ref().is_some_and(|t| t.is_target(&target));
    assert!(!s.persisted.environment_catalog.iter().flat_map(|e| &e.routes).any(is_left));
    assert!(!s.persisted.environment_catalog.iter().any(|e| e.environment_id == BOX));
    assert!(s.other_servers.get(BOX).is_none());
    assert!(!s.server_choices().iter().any(|choice| choice.id == BOX), "r3 doesn't connect to it again");
    assert!(!s.persisted.hidden_servers.iter().any(|id| id == BOX));
    assert!(s.draft_keeper.files.of(&box_key).is_empty());
    let studio = s.persisted.environment_catalog.iter().find(|e| e.environment_id == STUDIO_ID);
    assert_eq!(studio.expect("it has other routes").routes.len(), 2);
    assert!(s.other_servers.get(STUDIO_ID).is_some());

    crate::storage::save_state_with_store(&path, &s.persisted, &creds).unwrap();
    let kept = crate::storage::vault_contents(&creds) + &std::fs::read_to_string(&path).unwrap();
    for token in ["SSH-TOKEN-SAVED", "SSH-TOKEN-CATALOG", "SSH-TOKEN-STUDIO"] {
        assert!(!kept.contains(token), "{token} is gone");
    }
    assert!(kept.contains("SSH-TOKEN-OTHER"), "another host's stays");
}

#[test]
fn removing_a_server_removes_its_drafts_from_every_way_to_it() {
    use crate::app::env_catalog::make_ssh_route;

    let dir = TempDraftDir::new();
    let (mut rt, _sent) = two_live_environments();
    let gone = [
        STUDIO_ID.to_owned(),
        format!("{STUDIO_ID}@connect:acct-1"),
        format!("{STUDIO_ID}@connect:acct-2"),
        format!("{STUDIO_ID}@ssh:dev@studio.lan:22:3773"),
        format!("{STUDIO_ID}@ssh:old@studio.lan:2222:4000"),
        format!("{STUDIO_ID}@direct:https://studio.example"),
    ];
    let kept = [
        LOCAL_ID.to_owned(),
        format!("{STUDIO_ID}-2@ssh:dev@studio.lan:22:3773"),
        // No saved way leads there. It is another server that says it has the same ID.
        format!("{STUDIO_ID}@direct:https://elsewhere.example"),
    ];
    rt.update(|s, _| {
        s.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.0.clone());
        for key in gone.iter().chain(&kept) {
            let mut drafts = crate::saved_drafts::ServerDrafts::default();
            drafts.composers.insert(
                "t".to_owned(),
                crate::saved_drafts::SavedDraft { markdown: key.clone(), ..Default::default() },
            );
            s.draft_keeper.files.save(key, drafts);
        }
        let studio = s.persisted.environment_catalog.iter_mut().find(|e| e.environment_id == STUDIO_ID);
        studio.unwrap().routes.extend([
            make_direct_route("https://studio.example", "tok".to_owned(), true, false),
            make_ssh_route(ssh_saved("dev", "studio.lan", STUDIO_ID, "tok")),
        ]);
        s.remove_catalog_environment_now(STUDIO_ID);
    });
    for key in &gone {
        assert!(rt.state.draft_keeper.files.of(key).is_empty(), "{key} is gone");
    }
    for key in &kept {
        assert!(!rt.state.draft_keeper.files.of(key).is_empty(), "{key} stays");
    }
}

#[test]
fn a_server_added_over_ssh_keeps_its_drafts_apart_from_local_ones() {
    let (mut rt, _sent) = two_live_environments();
    let (bridge, _asked, answers) = crate::client::ServerBridge::recording_and_answering();
    rt.state.pending_additive_bridge = Some(bridge);
    let tunnel = crate::ssh::ActiveSshTunnelInfo {
        destination: "dev@box".to_owned(),
        ssh_port: Some(22),
        local_port: 51000,
        remote_port: 3773,
        forwards: Vec::new(),
    };
    answers.send(ClientEvent::SshTunnelUpdated(Some(tunnel))).unwrap();
    answers
        .send(ClientEvent::Connected {
            base_url: "http://127.0.0.1:51000".to_owned(),
            bearer_token: "tok".to_owned(),
            descriptor: Box::new(env_descriptor("env-box", "Box", "linux")),
            ws_live: true,
            paired_over_https: false,
            via_t3_connect: false,
        })
        .unwrap();
    settle(&mut rt);
    assert_eq!(rt.state.environment.environment_id, "env-box");
    assert_eq!(rt.state.draft_server_key().as_deref(), Some("env-box@ssh:dev@box:22:3773"));
    assert_eq!(rt.state.persisted.saved_ssh_targets.len(), 1, "it is saved as what it is");
}

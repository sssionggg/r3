#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use url::Url;

use crate::client::{AuthMode, ConnectConfig, ConnectRouteTarget};
use crate::local_server::DiscoveredLocalServer;
use crate::protocol::ServerDirectEndpoint;
use crate::ssh::SshTunnelTarget;
use crate::storage::{
    CatalogEnvironment, CatalogRoute, PersistedConnectHostSession, PersistedState, RouteAuth,
    RouteKind, SavedSshTarget,
};
use crate::t3_connect::{DpopKeyPair, PersistedCloudAccount};

pub const RELAY_ROUTE_ID: &str = "relay";

pub fn normalize_origin(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let formatted_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_ascii_lowercase()
    };
    let origin = match parsed.port() {
        Some(port) => format!("{}://{formatted_host}:{port}", parsed.scheme()),
        None => format!("{}://{formatted_host}", parsed.scheme()),
    };
    Some(origin)
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if trimmed == "localhost" || trimmed.ends_with(".localhost") || trimmed == "0.0.0.0" {
        return true;
    }
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback() || v4 == Ipv4Addr::UNSPECIFIED,
        Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6 == Ipv6Addr::UNSPECIFIED,
        Err(_) => false,
    }
}

pub fn is_tailnet_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if trimmed.ends_with(".ts.net") {
        return true;
    }
    matches!(
        trimmed.parse::<IpAddr>(),
        Ok(IpAddr::V6(v6))
            if v6.segments()[0] == 0xfd7a
                && v6.segments()[1] == 0x115c
                && v6.segments()[2] == 0xa1e0
    )
}

pub fn is_shared_address_space_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']);
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let [a, b, ..] = v4.octets();
            // 100.64.0.0/10 (RFC 6598 CGNAT / Tailscale / VPN)
            a == 100 && (64..=127).contains(&b)
        }
        _ => false,
    }
}

pub fn is_private_network_host(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if trimmed.ends_with(".local") || trimmed.ends_with(".lan") {
        return true;
    }
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_private() || v4.is_link_local(),
        Ok(IpAddr::V6(v6)) => {
            let seg0 = v6.segments()[0];
            // fc00::/7 ULA or fe80::/10 link-local
            (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

pub fn classify_host(host: &str, tailscale_network: bool) -> RouteKind {
    if is_loopback_host(host) {
        return RouteKind::Loopback;
    }
    if tailscale_network || is_tailnet_host(host) {
        return RouteKind::Tailnet;
    }
    if is_shared_address_space_host(host) {
        return RouteKind::Vpn;
    }
    if is_private_network_host(host) {
        return RouteKind::Lan;
    }
    RouteKind::Public
}

pub fn classify_url(url: &str, tailscale_network: bool) -> RouteKind {
    Url::parse(url.trim())
        .ok()
        .and_then(|parsed| parsed.host_str().map(|h| classify_host(h, tailscale_network)))
        .unwrap_or(RouteKind::Public)
}

pub fn route_label(route: &CatalogRoute) -> String {
    match route.kind {
        RouteKind::Loopback => "This device".to_owned(),
        RouteKind::Lan => "LAN".to_owned(),
        RouteKind::Tailnet => {
            if route
                .base_url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
            {
                "Tailscale HTTPS".to_owned()
            } else {
                "Tailscale".to_owned()
            }
        }
        RouteKind::Vpn => "VPN".to_owned(),
        RouteKind::Public => route
            .base_url
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| "Remote link".to_owned()),
        RouteKind::Ssh => match route.ssh_target.as_ref() {
            Some(ssh) => match ssh.user.as_deref().filter(|u| !u.is_empty()) {
                Some(user) => format!("SSH {user}@{}", ssh.host),
                None => format!("SSH {}", ssh.host),
            },
            None => "SSH".to_owned(),
        },
        RouteKind::Relay => "T3 Connect".to_owned(),
    }
}

pub fn route_address_display(route: &CatalogRoute) -> Option<String> {
    match route.kind {
        RouteKind::Ssh => route.ssh_target.as_ref().map(|ssh| match ssh.user.as_deref() {
            Some(user) if !user.is_empty() => format!("{user}@{}", ssh.host),
            _ => ssh.host.clone(),
        }),
        RouteKind::Relay => None,
        _ => route.base_url.clone(),
    }
}

pub fn direct_route_id(base_url: &str) -> String {
    let norm = normalize_origin(base_url).unwrap_or_else(|| base_url.trim_end_matches('/').to_owned());
    format!("direct:{norm}")
}

pub fn ssh_route_id(ssh: &SavedSshTarget) -> String {
    let user = ssh.user.as_deref().unwrap_or("");
    let ssh_port = ssh.ssh_port.unwrap_or(22);
    format!("ssh:{user}@{}:{ssh_port}:{}", ssh.host, ssh.remote_port)
}

pub fn learned_route_id(env_id: &str, origin: &str, shared_from: Option<&str>) -> String {
    match shared_from {
        Some(cred_id) => format!("learned:{env_id}:{origin}@{cred_id}"),
        None => format!("learned:{env_id}:{origin}"),
    }
}

pub fn make_direct_route(
    base_url: &str,
    bearer_token: String,
    paired_over_https: bool,
    managed_local: bool,
) -> CatalogRoute {
    let normalized = normalize_origin(base_url).unwrap_or_else(|| base_url.trim_end_matches('/').to_owned());
    let kind = classify_url(&normalized, false);
    let auth = if bearer_token.trim().is_empty() {
        RouteAuth::None
    } else {
        RouteAuth::Bearer {
            token: bearer_token,
            paired_over_https: paired_over_https || normalized.starts_with("https://"),
            shared_from_route_id: None,
        }
    };
    CatalogRoute {
        id: direct_route_id(&normalized),
        kind,
        base_url: Some(normalized),
        ssh_target: None,
        auth,
        learned: false,
        tailscale_network: false,
        managed_local,
    }
}

pub fn make_relay_route() -> CatalogRoute {
    CatalogRoute {
        id: RELAY_ROUTE_ID.to_owned(),
        kind: RouteKind::Relay,
        base_url: None,
        ssh_target: None,
        auth: RouteAuth::T3Connect,
        learned: false,
        tailscale_network: false,
        managed_local: false,
    }
}

pub fn make_ssh_route(ssh: SavedSshTarget) -> CatalogRoute {
    CatalogRoute {
        id: ssh_route_id(&ssh),
        kind: RouteKind::Ssh,
        base_url: None,
        auth: if ssh.bearer_token.trim().is_empty() {
            RouteAuth::None
        } else {
            RouteAuth::Bearer {
                token: ssh.bearer_token.clone(),
                paired_over_https: false,
                shared_from_route_id: None,
            }
        },
        ssh_target: Some(ssh),
        learned: false,
        tailscale_network: false,
        managed_local: false,
    }
}

/// Inserts `route` in priority rank order (Loopback < LAN < Tailnet/VPN < Public < SSH < Relay).
pub fn insert_route_sorted(
    routes: &mut Vec<CatalogRoute>,
    route: CatalogRoute,
    ahead_of_same_kind: bool,
) {
    let rank = route.kind.rank();
    let idx = routes.iter().position(|existing| {
        let er = existing.kind.rank();
        er > rank || (ahead_of_same_kind && er == rank)
    });
    match idx {
        Some(i) => routes.insert(i, route),
        None => routes.push(route),
    }
}

/// Updates an existing route with the same `id` or same address, or inserts it in priority order.
/// Preserves existing `learned:` route identity and borrowed-credential provenance so reconnecting
/// over a learned route never turns a borrowed token into a standalone HTTP-paired credential.
pub fn upsert_route(routes: &mut Vec<CatalogRoute>, mut route: CatalogRoute) {
    let existing_pos = routes
        .iter()
        .position(|existing| existing.id == route.id)
        .or_else(|| {
            let addr = route.base_url.as_deref()?;
            let norm =
                normalize_origin(addr).unwrap_or_else(|| addr.trim_end_matches('/').to_owned());
            routes.iter().position(|existing| {
                existing
                    .base_url
                    .as_deref()
                    .and_then(normalize_origin)
                    .is_some_and(|u| u == norm)
            })
        });
    if let Some(pos) = existing_pos {
        let existing = &routes[pos];
        if existing.learned && !route.learned {
            // Keep learned route identity and borrowed credential provenance intact.
            let preserve_borrowed = matches!(
                existing.auth,
                RouteAuth::T3Connect
                    | RouteAuth::Bearer {
                        shared_from_route_id: Some(_),
                        ..
                    }
            );
            route.id = existing.id.clone();
            route.learned = true;
            route.tailscale_network = existing.tailscale_network;
            if preserve_borrowed {
                route.auth = existing.auth.clone();
            }
        }
        // Never weaken HTTPS pairing provenance on an existing bearer route.
        if let (
            RouteAuth::Bearer {
                paired_over_https: true,
                shared_from_route_id: existing_shared,
                ..
            },
            RouteAuth::Bearer {
                paired_over_https: next_https,
                shared_from_route_id: next_shared,
                ..
            },
        ) = (&existing.auth, &mut route.auth)
        {
            *next_https = true;
            if next_shared.is_none() && existing_shared.is_some() {
                *next_shared = existing_shared.clone();
            }
        }
        routes[pos] = route;
        return;
    }
    insert_route_sorted(routes, route, true);
}

/// Finds an existing route ID in `env` matching the active connection URL/transport, preserving
/// `learned:` route IDs when reconnecting over a learned LAN/Tailscale route.
pub fn find_matching_route_id(
    env: &CatalogEnvironment,
    base_url: &str,
    via_t3_connect: bool,
) -> Option<String> {
    if let Some(norm) = normalize_origin(base_url)
        && let Some(existing) = env.routes.iter().find(|r| {
            r.base_url
                .as_deref()
                .and_then(normalize_origin)
                .is_some_and(|u| u == norm)
        })
    {
        return Some(existing.id.clone());
    }
    if via_t3_connect
        && let Some(relay) = env.routes.iter().find(|r| r.kind == RouteKind::Relay)
    {
        return Some(relay.id.clone());
    }
    None
}

pub fn can_remove_route(env: &CatalogEnvironment, route_id: &str) -> bool {
    let non_learned_count = env.routes.iter().filter(|r| !r.learned).count();
    let Some(target) = env.routes.iter().find(|r| r.id == route_id) else {
        return false;
    };
    if target.learned {
        return false;
    }
    non_learned_count > 1
}

/// Removes a manual route and any learned routes whose credentials depend on it.
pub fn remove_route_and_dependents(env: &mut CatalogEnvironment, route_id: &str) -> bool {
    if !can_remove_route(env, route_id) {
        return false;
    }
    let removing_relay = env
        .routes
        .iter()
        .any(|r| r.id == route_id && r.kind == RouteKind::Relay);
    env.routes.retain(|r| {
        if r.id == route_id {
            return false;
        }
        if r.learned {
            if removing_relay && matches!(r.auth, RouteAuth::T3Connect) {
                return false;
            }
            if matches!(
                &r.auth,
                RouteAuth::Bearer {
                    shared_from_route_id: Some(src),
                    ..
                } if src == route_id
            ) {
                return false;
            }
        }
        true
    });
    true
}

/// Removes all T3 Connect Relay and T3-Connect-authorized routes on cloud sign-out (matching
/// upstream `routesAfterSignOut`), dropping non-local environments left with zero routes.
pub fn prune_t3_connect_routes(catalog: &mut Vec<CatalogEnvironment>) {
    for env in catalog.iter_mut() {
        env.routes
            .retain(|r| r.kind != RouteKind::Relay && !matches!(r.auth, RouteAuth::T3Connect));
    }
    catalog.retain(|env| !env.routes.is_empty() || env.is_local);
}

/// Scrubs bearer & SSH tokens from matching catalog routes when a host reports `SessionRevoked`.
pub fn clear_catalog_tokens_for_env(
    catalog: &mut [CatalogEnvironment],
    env_id: &str,
    revoked_url: Option<&str>,
) {
    let norm_revoked = revoked_url.and_then(normalize_origin);
    for env in catalog.iter_mut() {
        let env_matches = !env_id.is_empty() && env.environment_id == env_id;
        for route in &mut env.routes {
            let url_matches = norm_revoked.as_ref().is_some_and(|u| {
                route
                    .base_url
                    .as_deref()
                    .and_then(normalize_origin)
                    .as_ref()
                    == Some(u)
            });
            if env_matches || url_matches {
                if let RouteAuth::Bearer { token, .. } = &mut route.auth {
                    token.clear();
                }
                if let Some(ssh) = route.ssh_target.as_mut() {
                    ssh.bearer_token.clear();
                }
            }
        }
    }
}

pub fn move_route(env: &mut CatalogEnvironment, route_id: &str, delta: isize) -> bool {
    let Some(pos) = env.routes.iter().position(|r| r.id == route_id) else {
        return false;
    };
    let next = pos as isize + delta;
    if next < 0 || (next as usize) >= env.routes.len() {
        return false;
    }
    env.routes.swap(pos, next as usize);
    true
}

/// Only tokens originally paired over plain HTTP on LAN or a public address may be
/// shared with another HTTP route. A server's tailnet label grants no exception.
fn token_allows_plain_http(routes: &[CatalogRoute], cred_route_id: &str) -> bool {
    let Some(cred_route) = routes.iter().find(|r| r.id == cred_route_id) else {
        return false;
    };
    let is_http = cred_route
        .base_url
        .as_deref()
        .is_some_and(|u| u.starts_with("http://"));
    let paired_https = matches!(
        cred_route.auth,
        RouteAuth::Bearer {
            paired_over_https: true,
            ..
        }
    );
    is_http
        && !paired_https
        && matches!(cred_route.kind, RouteKind::Lan | RouteKind::Public)
}

/// Reject insecure direct routes before dialing, including stale or imported catalog entries.
pub fn sends_token_in_clear(routes: &[CatalogRoute], route: &CatalogRoute) -> bool {
    match &route.auth {
        RouteAuth::None => false,
        // Relay has no direct base URL. Its endpoints are checked separately at connection time.
        RouteAuth::T3Connect => route
            .base_url
            .as_deref()
            .is_some_and(|u| !u.starts_with("https://")),
        RouteAuth::Bearer {
            paired_over_https,
            shared_from_route_id,
            ..
        } => {
            if route.base_url.as_deref().is_none_or(|u| u.starts_with("https://")) {
                return false;
            }
            if *paired_over_https {
                return true;
            }
            if let Some(source_id) = shared_from_route_id.as_deref()
                && source_id != route.id
            {
                return !token_allows_plain_http(routes, source_id);
            }
            false
        }
    }
}

/// Resolves the effective bearer token for a route (including learned routes borrowing another route's token).
pub fn resolve_route_bearer_token<'a>(
    routes: &'a [CatalogRoute],
    route: &'a CatalogRoute,
) -> Option<(&'a str, bool)> {
    match &route.auth {
        RouteAuth::Bearer {
            token,
            paired_over_https,
            shared_from_route_id,
        } => {
            if !token.is_empty() {
                return Some((token.as_str(), *paired_over_https));
            }
            if let Some(src_id) = shared_from_route_id.as_deref()
                && let Some(src) = routes.iter().find(|r| r.id == src_id)
                && let RouteAuth::Bearer {
                    token: src_tok,
                    paired_over_https: src_https,
                    ..
                } = &src.auth
                && !src_tok.is_empty()
            {
                return Some((src_tok.as_str(), *src_https));
            }
            None
        }
        _ => None,
    }
}

/// Filters routes to those safe to dial (none violates HTTPS downgrade / clear-text token rules).
pub fn usable_routes(env: &CatalogEnvironment) -> Vec<&CatalogRoute> {
    env.routes
        .iter()
        .filter(|r| !sends_token_in_clear(&env.routes, r))
        .collect()
}

/// Merges `ServerConfig.directEndpoints` reported by a connected host into `env.routes` as learned
/// LAN / Tailscale routes, matching `t3code/packages/client-runtime/src/connection/routes.ts`.
/// Returns `true` if `env.routes` changed.
pub fn merge_learned_routes(
    env: &mut CatalogEnvironment,
    active_route_id: Option<&str>,
    reported: &[ServerDirectEndpoint],
) -> bool {
    let active_route = active_route_id
        .and_then(|id| env.routes.iter().find(|r| r.id == id))
        .or_else(|| env.routes.first())
        .cloned();
    let Some(active_route) = active_route else {
        return false;
    };
    if matches!(active_route.kind, RouteKind::Ssh | RouteKind::Loopback) {
        return false;
    }

    let uses_t3_connect = matches!(active_route.auth, RouteAuth::T3Connect)
        || active_route.kind == RouteKind::Relay;
    let shared_cred_id = if uses_t3_connect {
        None
    } else {
        match &active_route.auth {
            RouteAuth::Bearer {
                shared_from_route_id: Some(src),
                ..
            } => Some(src.clone()),
            RouteAuth::Bearer { .. } => Some(active_route.id.clone()),
            _ => None,
        }
    };

    let require_https = uses_t3_connect
        || shared_cred_id
            .as_deref()
            .is_some_and(|id| !token_allows_plain_http(&env.routes, id));
    let mut reported_origins: Vec<(String, bool)> = Vec::new();
    let mut seen_origins: HashSet<String> = HashSet::new();
    let mut tailscale_origins: HashSet<String> = HashSet::new();
    for ep in reported {
        let Some(origin) = normalize_origin(&ep.http_base_url) else {
            continue;
        };
        if require_https && !origin.starts_with("https://") {
            continue;
        }
        let Ok(parsed) = Url::parse(&origin) else {
            continue;
        };
        if parsed.host_str().is_none_or(is_loopback_host) {
            continue;
        }
        let is_tailnet = ep.kind.eq_ignore_ascii_case("tailnet");
        if is_tailnet {
            tailscale_origins.insert(origin.clone());
        }
        if seen_origins.insert(origin.clone()) {
            reported_origins.push((origin, is_tailnet));
        }
    }

    let before_sig: Vec<(String, Option<String>, RouteKind, bool)> = env
        .routes
        .iter()
        .map(|r| (r.id.clone(), r.base_url.clone(), r.kind, r.tailscale_network))
        .collect();

    let mut known_origins: HashSet<String> = env
        .routes
        .iter()
        .filter(|r| !r.learned)
        .filter_map(|r| r.base_url.as_deref().and_then(normalize_origin))
        .collect();

    let mut kept: Vec<CatalogRoute> = Vec::with_capacity(env.routes.len() + reported_origins.len());
    let original_routes = env.routes.clone();

    for mut route in env.routes.drain(..) {
        if !route.learned {
            // Allow display-only refinement of a manual 100.64.0.0/10 (`Vpn`) route to `Tailnet`
            // when the server confirms it; never touch `tailscale_network` or relax TLS checks.
            if route.kind == RouteKind::Vpn
                && let Some(o) = route.base_url.as_deref().and_then(normalize_origin)
                && tailscale_origins.contains(&o)
            {
                route.kind = RouteKind::Tailnet;
            }
            kept.push(route);
            continue;
        }
        let Some(o) = route.base_url.as_deref().and_then(normalize_origin) else {
            continue;
        };
        if !seen_origins.contains(&o) || known_origins.contains(&o) {
            continue;
        }
        let is_ts = tailscale_origins.contains(&o);
        route.tailscale_network = is_ts;
        route.kind = classify_url(&o, is_ts);
        if sends_token_in_clear(&original_routes, &route) {
            continue;
        }
        known_origins.insert(o);
        kept.push(route);
    }

    for (origin, is_tailnet) in reported_origins {
        if known_origins.contains(&origin) {
            continue;
        }
        let id = learned_route_id(&env.environment_id, &origin, shared_cred_id.as_deref());
        let kind = classify_url(&origin, is_tailnet);
        let auth = if uses_t3_connect {
            RouteAuth::T3Connect
        } else if let Some(cred_id) = shared_cred_id.as_deref() {
            RouteAuth::Bearer {
                token: String::new(),
                paired_over_https: origin.starts_with("https://"),
                shared_from_route_id: Some(cred_id.to_owned()),
            }
        } else {
            RouteAuth::None
        };
        let route = CatalogRoute {
            id,
            kind,
            base_url: Some(origin.clone()),
            ssh_target: None,
            auth,
            learned: true,
            tailscale_network: is_tailnet,
            managed_local: false,
        };
        if !sends_token_in_clear(&kept, &route) {
            known_origins.insert(origin);
            insert_route_sorted(&mut kept, route, false);
        }
    }

    env.routes = kept;
    let after_sig: Vec<(String, Option<String>, RouteKind, bool)> = env
        .routes
        .iter()
        .map(|r| (r.id.clone(), r.base_url.clone(), r.kind, r.tailscale_network))
        .collect();
    before_sig != after_sig
}

/// Updates a local environment's loopback route if a discovered local server with the same
/// `environment_id` moved to a new port (common across restarts of `t3 serve` or Electron).
pub fn rebind_loopback_route_port(
    env: &mut CatalogEnvironment,
    discovered: &[DiscoveredLocalServer],
) -> bool {
    let Some(live) = discovered
        .iter()
        .find(|s| s.environment_id == env.environment_id)
    else {
        return false;
    };
    let Some(new_origin) = normalize_origin(&live.origin) else {
        return false;
    };
    let mut changed = false;
    if env.label.is_empty() && !live.label.is_empty() {
        env.label = live.label.clone();
        changed = true;
    }
    if let Some(route) = env
        .routes
        .iter_mut()
        .find(|r| r.kind == RouteKind::Loopback && !r.learned)
    {
        if route.base_url.as_deref() != Some(new_origin.as_str()) {
            route.base_url = Some(new_origin.clone());
            route.id = direct_route_id(&new_origin);
            changed = true;
        }
    } else if env.is_local {
        let route = make_direct_route(&new_origin, String::new(), false, false);
        insert_route_sorted(&mut env.routes, route, true);
        changed = true;
    }
    changed
}

/// Converts a `CatalogEnvironment`'s usable routes into worker-ready `ConnectRouteTarget`s.
pub fn build_connect_route_targets(
    env: &CatalogEnvironment,
    account: Option<&PersistedCloudAccount>,
    dpop_key: Option<&Arc<DpopKeyPair>>,
    cached_sessions: &HashMap<String, PersistedConnectHostSession>,
) -> Vec<ConnectRouteTarget> {
    let mut out = Vec::new();
    for route in usable_routes(env) {
        match route.kind {
            RouteKind::Relay => {
                if let (Some(acct), Some(key)) = (account, dpop_key) {
                    out.push(ConnectRouteTarget::T3Connect {
                        route_id: route.id.clone(),
                        environment_id: env.environment_id.clone(),
                        label: env.label.clone(),
                        account: Box::new(acct.clone()),
                        dpop_key: Arc::clone(key),
                        cached_session: cached_sessions
                            .get(&env.environment_id)
                            .cloned()
                            .map(Box::new),
                        direct_base_url: None,
                    });
                }
            }
            RouteKind::Ssh => {
                if let Some(ssh) = route.ssh_target.as_ref() {
                    let cred = resolve_route_bearer_token(&env.routes, route)
                        .map(|(t, _)| t.to_owned())
                        .unwrap_or_else(|| ssh.bearer_token.clone());
                    out.push(ConnectRouteTarget::Ssh {
                        route_id: route.id.clone(),
                        target: SshTunnelTarget {
                            host: ssh.host.clone(),
                            user: ssh.user.clone(),
                            ssh_port: ssh.ssh_port,
                            remote_port: ssh.remote_port,
                        },
                        auth_mode: AuthMode::BearerToken,
                        credential: cred,
                        expected_environment_id: Some(env.environment_id.clone()),
                    });
                }
            }
            _ => {
                let Some(base_url) = route.base_url.as_ref() else {
                    continue;
                };
                match &route.auth {
                    RouteAuth::T3Connect => {
                        if let (Some(acct), Some(key)) = (account, dpop_key) {
                            out.push(ConnectRouteTarget::T3Connect {
                                route_id: route.id.clone(),
                                environment_id: env.environment_id.clone(),
                                label: env.label.clone(),
                                account: Box::new(acct.clone()),
                                dpop_key: Arc::clone(key),
                                cached_session: cached_sessions
                                    .get(&env.environment_id)
                                    .cloned()
                                    .map(Box::new),
                                direct_base_url: Some(base_url.clone()),
                            });
                        }
                    }
                    RouteAuth::None => {
                        out.push(ConnectRouteTarget::Direct {
                            route_id: route.id.clone(),
                            cfg: ConnectConfig {
                                base_url: base_url.clone(),
                                credential: String::new(),
                                auth_mode: AuthMode::BearerToken,
                                expected_environment_id: Some(env.environment_id.clone()),
                                require_https: false,
                            },
                            is_nearby: route.kind.is_nearby(),
                        });
                    }
                    RouteAuth::Bearer { .. } => {
                        let (tok, paired_https) = resolve_route_bearer_token(&env.routes, route)
                            .map(|(t, h)| (t.to_owned(), h))
                            .unwrap_or_default();
                        out.push(ConnectRouteTarget::Direct {
                            route_id: route.id.clone(),
                            cfg: ConnectConfig {
                                base_url: base_url.clone(),
                                credential: tok,
                                auth_mode: AuthMode::BearerToken,
                                expected_environment_id: Some(env.environment_id.clone()),
                                require_https: paired_https,
                            },
                            is_nearby: route.kind.is_nearby(),
                        });
                    }
                }
            }
        }
    }
    out
}

/// Returns candidate routes strictly higher priority than `active_route_id` that can be probed in
/// the background (e.g. a learned LAN route while connected via T3 Connect).
pub fn higher_priority_probe_targets(
    env: &CatalogEnvironment,
    active_route_id: Option<&str>,
    account: Option<&PersistedCloudAccount>,
    dpop_key: Option<&Arc<DpopKeyPair>>,
    cached_sessions: &HashMap<String, PersistedConnectHostSession>,
) -> Vec<ConnectRouteTarget> {
    let Some(active_id) = active_route_id else {
        return Vec::new();
    };
    let all = build_connect_route_targets(env, account, dpop_key, cached_sessions);
    let Some(active_idx) = all.iter().position(|r| r.route_id() == active_id) else {
        return Vec::new();
    };
    all.into_iter()
        .take(active_idx)
        .filter(|target| {
            matches!(
                target,
                ConnectRouteTarget::Direct { .. }
                    | ConnectRouteTarget::T3Connect {
                        direct_base_url: Some(_),
                        ..
                    }
            )
        })
        .collect()
}

/// One-time versioned migration from legacy single-route persistence (`saved_environments`,
/// `opened_connect_servers`, `saved_ssh_targets`, `last_connect_environment_id`) into
/// `persisted.environment_catalog`. Gated by `catalog_migration_version` so deleted environments
/// or routes never resurrect on restart.
pub fn migrate_legacy_to_catalog(persisted: &mut PersistedState) {
    if persisted.catalog_migration_version >= 1 {
        return;
    }
    // 1. Direct / loopback saved environments.
    for saved in &persisted.saved_environments {
        if saved.id.is_empty() || saved.base_url.is_empty() {
            continue;
        }
        let route = make_direct_route(
            &saved.base_url,
            saved.bearer_token.clone(),
            saved.paired_over_https,
            saved.managed_local,
        );
        let is_local = route.kind == RouteKind::Loopback || saved.managed_local;
        if let Some(existing) = persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == saved.id)
        {
            if existing.label.is_empty() {
                existing.label = saved.label.clone();
            }
            if is_local {
                existing.is_local = true;
            }
            upsert_route(&mut existing.routes, route);
        } else {
            persisted.environment_catalog.push(CatalogEnvironment {
                environment_id: saved.id.clone(),
                label: saved.label.clone(),
                machine_kind: None,
                is_local,
                enabled: if is_local {
                    persisted.local_environment_enabled
                } else {
                    true
                },
                pinned: false,
                routes: vec![route],
            });
        }
    }

    // 2. Saved SSH targets with a known environment_id.
    for ssh in &persisted.saved_ssh_targets {
        let Some(env_id) = ssh.environment_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let route = make_ssh_route(ssh.clone());
        let label = ssh
            .label
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ssh.host.clone());
        if let Some(existing) = persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            upsert_route(&mut existing.routes, route);
        } else {
            persisted.environment_catalog.push(CatalogEnvironment {
                environment_id: env_id.to_owned(),
                label,
                machine_kind: None,
                is_local: false,
                enabled: true,
                pinned: false,
                routes: vec![route],
            });
        }
    }

    // 3. Previously opened T3 Connect environments + last_connect_environment_id.
    let mut connect_envs: Vec<(String, String)> = persisted
        .opened_connect_servers
        .iter()
        .map(|(id, label)| (id.clone(), label.clone()))
        .collect();
    if let Some(last_id) = persisted
        .last_connect_environment_id
        .as_deref()
        .filter(|s| !s.is_empty())
        && !connect_envs.iter().any(|(id, _)| id == last_id)
    {
        let label = persisted
            .last_connect_environment_label
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| last_id.to_owned());
        connect_envs.push((last_id.to_owned(), label));
    }
    for (env_id, label) in connect_envs {
        let relay = make_relay_route();
        if let Some(existing) = persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            if existing.label.is_empty() {
                existing.label = label;
            }
            if !existing.routes.iter().any(|r| r.kind == RouteKind::Relay) {
                insert_route_sorted(&mut existing.routes, relay, false);
            }
        } else {
            persisted.environment_catalog.push(CatalogEnvironment {
                environment_id: env_id,
                label,
                machine_kind: None,
                is_local: false,
                enabled: true,
                pinned: false,
                routes: vec![relay],
            });
        }
    }

    // 4. Merge legacy `hidden_servers` into `excluded_sidebar_environments`.
    for hidden in &persisted.hidden_servers {
        if !persisted
            .excluded_sidebar_environments
            .iter()
            .any(|id| id == hidden)
        {
            persisted.excluded_sidebar_environments.push(hidden.clone());
        }
    }
    persisted.catalog_migration_version = 1;
}

/// Inserts or updates a catalog environment with a new route (additive — never removes other
/// environments or other routes on the same environment).
pub fn upsert_catalog_environment(
    catalog: &mut Vec<CatalogEnvironment>,
    environment_id: &str,
    label: &str,
    machine_kind: Option<&str>,
    is_local: bool,
    route: CatalogRoute,
) {
    if environment_id.is_empty() {
        return;
    }
    if let Some(existing) = catalog
        .iter_mut()
        .find(|e| e.environment_id == environment_id)
    {
        if !label.is_empty() {
            existing.label = label.to_owned();
        }
        if let Some(mk) = machine_kind
            && !mk.is_empty()
        {
            existing.machine_kind = Some(mk.to_owned());
        }
        if is_local {
            existing.is_local = true;
        }
        existing.enabled = true;
        upsert_route(&mut existing.routes, route);
    } else {
        catalog.push(CatalogEnvironment {
            environment_id: environment_id.to_owned(),
            label: if label.is_empty() {
                environment_id.to_owned()
            } else {
                label.to_owned()
            },
            machine_kind: machine_kind.map(str::to_owned),
            is_local,
            enabled: true,
            pinned: false,
            routes: vec![route],
        });
    }
}

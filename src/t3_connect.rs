#![forbid(unsafe_code)]

use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use ring::digest;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::protocol::{ACCESS_TOKEN_TYPE, TOKEN_EXCHANGE_GRANT_TYPE, redact_sensitive_text};

pub const DEFAULT_RELAY_URL: &str = "https://relay.t3.codes";
pub const DEFAULT_CLERK_PUBLISHABLE_KEY: &str = "pk_live_Y2xlcmsudDMuY29kZXMk";
pub const DEFAULT_CLERK_JWT_TEMPLATE: &str = "t3-relay";
pub const RELAY_JWT_SUBJECT_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:jwt";
pub const RELAY_CLIENT_ID: &str = "t3-web";
pub const RELAY_SCOPE_CONNECT: &str = "environment:connect";
pub const RELAY_SCOPE_STATUS: &str = "environment:status";

const BASE64URL_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const PAIRING_CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// NIST P-256 curve order `n` (big-endian).
const P256_ORDER_N: [u8; 32] = [
    0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    0xBC, 0xE6, 0xFA, 0xAD, 0xA7, 0x17, 0x9E, 0x84, 0xF3, 0xB9, 0xCA, 0xC2, 0xFC, 0x63, 0x25, 0x51,
];
/// Floor(`n / 2`) for NIST P-256 (big-endian).
const P256_HALF_ORDER: [u8; 32] = [
    0x7F, 0xFF, 0xFF, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    0xDE, 0x73, 0x7D, 0x56, 0xD3, 0x8B, 0xCF, 0x42, 0x79, 0xDC, 0xE5, 0x61, 0x7E, 0x31, 0x92, 0xA8,
];

/// Normalizes a 64-byte IEEE P1363 ES256 signature `(r || s)` to canonical low-S (`s <= n/2`).
/// `@noble/curves` `p256.verify` in `packages/shared/src/dpop.ts` enforces low-S by default.
fn normalize_p256_low_s(sig: &mut [u8]) {
    if sig.len() != 64 {
        return;
    }
    let s = &mut sig[32..64];
    if *s > P256_HALF_ORDER[..] {
        let mut borrow = 0u16;
        for i in (0..32).rev() {
            let lhs = P256_ORDER_N[i] as u16;
            let rhs = s[i] as u16 + borrow;
            if lhs >= rhs {
                s[i] = (lhs - rhs) as u8;
                borrow = 0;
            } else {
                s[i] = (lhs + 256 - rhs) as u8;
                borrow = 1;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct T3ConnectConfig {
    pub relay_url: String,
    pub clerk_frontend_api: String,
    pub clerk_jwt_template: String,
}

impl Default for T3ConnectConfig {
    fn default() -> Self {
        let relay_url = std::env::var("T3CODE_RELAY_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| s.starts_with("https://"))
            .unwrap_or_else(|| DEFAULT_RELAY_URL.to_owned());

        let publishable_key = std::env::var("T3CODE_CLERK_PUBLISHABLE_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLERK_PUBLISHABLE_KEY.to_owned());

        let clerk_frontend_api = clerk_frontend_api_from_publishable_key(&publishable_key)
            .unwrap_or_else(|| "https://clerk.t3.codes".to_owned());

        let clerk_jwt_template = std::env::var("T3CODE_CLERK_JWT_TEMPLATE")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_CLERK_JWT_TEMPLATE.to_owned());

        Self {
            relay_url,
            clerk_frontend_api,
            clerk_jwt_template,
        }
    }
}

pub fn clerk_frontend_api_from_publishable_key(key: &str) -> Option<String> {
    let encoded = key.split('_').skip(2).collect::<Vec<_>>().join("_");
    if encoded.is_empty() {
        return None;
    }
    let bytes = B64_STD
        .decode(encoded.as_bytes())
        .or_else(|_| B64_URL.decode(encoded.as_bytes()))
        .ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    let host = decoded.trim_end_matches('$').trim();
    if host.is_empty() || host.contains('/') {
        return None;
    }
    Some(format!("https://{host}"))
}

/// Normalizes an HTTP(S) URL for DPoP `htu` claims (strips query string and fragment).
/// Mirrors `normalizeDpopHtu` in `packages/shared/src/dpopCommon.ts`.
pub fn normalize_dpop_htu(raw: &str) -> Result<String, String> {
    let mut parsed = Url::parse(raw.trim()).map_err(|e| format!("Invalid DPoP URL: {e}"))?;
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed.to_string())
}

/// Mirrors `connectDeviceVerificationCode` in `packages/contracts/src/auth.ts`.
pub fn connect_device_verification_code(proof_key_thumbprint: &str) -> String {
    let mut chars = Vec::with_capacity(8);
    for ch in proof_key_thumbprint.bytes().take(8) {
        let idx = BASE64URL_ALPHABET
            .iter()
            .position(|&b| b == ch)
            .unwrap_or(0);
        chars.push(PAIRING_CODE_ALPHABET[idx % PAIRING_CODE_ALPHABET.len()] as char);
    }
    let s: String = chars.into_iter().collect();
    if s.len() >= 4 {
        format!("{}-{}", &s[..4], &s[4..])
    } else {
        s
    }
}

/// Persistent ES256 (P-256) keypair for RFC 9449 DPoP proofs.
pub struct DpopKeyPair {
    pkcs8_der: Vec<u8>,
    key_pair: EcdsaKeyPair,
    x_b64: String,
    y_b64: String,
    thumbprint: String,
}

impl Drop for DpopKeyPair {
    fn drop(&mut self) {
        self.pkcs8_der.fill(0);
        std::hint::black_box(&self.pkcs8_der);
    }
}

impl std::fmt::Debug for DpopKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DpopKeyPair")
            .field("thumbprint", &self.thumbprint)
            .finish()
    }
}

impl DpopKeyPair {
    pub fn generate() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| "Failed to generate ES256 DPoP keypair".to_owned())?;
        Self::from_pkcs8_bytes(doc.as_ref().to_vec())
    }

    pub fn from_pkcs8_b64(encoded: &str) -> Result<Self, String> {
        let bytes = B64_STD
            .decode(encoded.trim().as_bytes())
            .map_err(|e| format!("Invalid stored DPoP key: {e}"))?;
        Self::from_pkcs8_bytes(bytes)
    }

    pub fn to_pkcs8_b64(&self) -> String {
        B64_STD.encode(&self.pkcs8_der)
    }

    fn from_pkcs8_bytes(pkcs8_der: Vec<u8>) -> Result<Self, String> {
        let rng = SystemRandom::new();
        let key_pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_der, &rng)
                .map_err(|_| "Failed to load ES256 PKCS#8 DPoP keypair".to_owned())?;
        let pub_bytes = key_pair.public_key().as_ref();
        if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
            return Err("Unexpected P-256 public key format".to_owned());
        }
        let x_b64 = B64_URL.encode(&pub_bytes[1..33]);
        let y_b64 = B64_URL.encode(&pub_bytes[33..65]);
        // RFC 7638 canonical JWK member order: crv, kty, x, y.
        let thumb_input = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x_b64}","y":"{y_b64}"}}"#);
        let thumb_hash = digest::digest(&digest::SHA256, thumb_input.as_bytes());
        let thumbprint = B64_URL.encode(thumb_hash.as_ref());

        Ok(Self {
            pkcs8_der,
            key_pair,
            x_b64,
            y_b64,
            thumbprint,
        })
    }

    pub fn thumbprint(&self) -> &str {
        &self.thumbprint
    }

    pub fn verification_code(&self) -> String {
        connect_device_verification_code(&self.thumbprint)
    }

    /// Creates an RFC 9449 ES256 DPoP proof JWT matching `packages/shared/src/dpop.ts`.
    pub fn create_proof(
        &self,
        method: &str,
        url: &str,
        access_token: Option<&str>,
    ) -> Result<String, String> {
        let htu = normalize_dpop_htu(url)?;
        let header = json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": {
                "kty": "EC",
                "crv": "P-256",
                "x": self.x_b64,
                "y": self.y_b64,
            }
        });
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("System clock error: {e}"))?
            .as_secs() as i64;
        let jti = Uuid::new_v4().to_string();
        let mut payload = serde_json::Map::new();
        payload.insert("htm".to_owned(), json!(method.to_ascii_uppercase()));
        payload.insert("htu".to_owned(), json!(htu));
        payload.insert("jti".to_owned(), json!(jti));
        payload.insert("iat".to_owned(), json!(now_secs));
        if let Some(tok) = access_token {
            let ath_hash = digest::digest(&digest::SHA256, tok.as_bytes());
            payload.insert("ath".to_owned(), json!(B64_URL.encode(ath_hash.as_ref())));
        }

        let header_seg = B64_URL.encode(
            serde_json::to_vec(&header).map_err(|e| format!("DPoP header encode error: {e}"))?,
        );
        let payload_seg = B64_URL.encode(
            serde_json::to_vec(&Value::Object(payload))
                .map_err(|e| format!("DPoP payload encode error: {e}"))?,
        );
        let signing_input = format!("{header_seg}.{payload_seg}");

        let rng = SystemRandom::new();
        let sig = self
            .key_pair
            .sign(&rng, signing_input.as_bytes())
            .map_err(|_| "ES256 DPoP signing failed".to_owned())?;
        let mut sig_bytes = sig.as_ref().to_vec();
        normalize_p256_low_s(&mut sig_bytes);
        let sig_seg = B64_URL.encode(&sig_bytes);
        Ok(format!("{signing_input}.{sig_seg}"))
    }
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PersistedCloudAccount {
    pub client_token: String,
    pub session_id: String,
    pub email: String,
    pub account_id: String,
}

impl std::fmt::Debug for PersistedCloudAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersistedCloudAccount")
            .field("client_token", &if self.client_token.is_empty() { "<empty>" } else { "[REDACTED]" })
            .field("session_id", &self.session_id)
            .field("email", &self.email)
            .field("account_id", &self.account_id)
            .finish()
    }
}

impl PersistedCloudAccount {
    pub fn is_signed_in(&self) -> bool {
        !self.client_token.is_empty() && !self.session_id.is_empty()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ClerkAuthStep {
    Idle,
    AwaitingEmailCode {
        sign_in_id: String,
        client_token: String,
        email: String,
        email_address_id: String,
    },
    AwaitingPassword {
        sign_in_id: String,
        client_token: String,
        email: String,
    },
    AwaitingSecondFactor {
        sign_in_id: String,
        client_token: String,
        email: String,
        strategy: String,
    },
}

impl std::fmt::Debug for ClerkAuthStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Idle => f.write_str("ClerkAuthStep::Idle"),
            Self::AwaitingEmailCode { sign_in_id, email, email_address_id, .. } => f
                .debug_struct("AwaitingEmailCode")
                .field("sign_in_id", sign_in_id)
                .field("client_token", &"[REDACTED]")
                .field("email", email)
                .field("email_address_id", email_address_id)
                .finish(),
            Self::AwaitingPassword { sign_in_id, email, .. } => f
                .debug_struct("AwaitingPassword")
                .field("sign_in_id", sign_in_id)
                .field("client_token", &"[REDACTED]")
                .field("email", email)
                .finish(),
            Self::AwaitingSecondFactor { sign_in_id, email, strategy, .. } => f
                .debug_struct("AwaitingSecondFactor")
                .field("sign_in_id", sign_in_id)
                .field("client_token", &"[REDACTED]")
                .field("email", email)
                .field("strategy", strategy)
                .finish(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelayManagedEndpoint {
    pub http_base_url: String,
    pub ws_base_url: String,
    #[serde(default)]
    pub provider_kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RelayEnvironmentRecord {
    pub environment_id: String,
    pub label: String,
    pub endpoint: RelayManagedEndpoint,
    #[serde(default)]
    pub linked_at: String,
    /// Client-side live status filled via `/v1/environments/:id/status`.
    #[serde(skip)]
    pub live_status: Option<String>,
}

/// Host-reported T3 Connect link state from `GET /api/connect/link-state`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct HostCloudLinkState {
    pub linked: bool,
    pub link_revoked: Option<bool>,
    pub tunnel_hostname: Option<String>,
    pub linkable_here: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayEnvironmentLinkChallengeResponse {
    pub challenge: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayEnvironmentLinkResponse {
    pub cloud_user_id: String,
    pub environment_id: String,
    pub endpoint: RelayManagedEndpoint,
    #[serde(default)]
    pub endpoint_runtime: Value,
    pub relay_issuer: String,
    pub environment_credential: String,
    pub cloud_mint_public_key: String,
}

impl std::fmt::Debug for RelayEnvironmentLinkResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayEnvironmentLinkResponse")
            .field("cloud_user_id", &self.cloud_user_id)
            .field("environment_id", &self.environment_id)
            .field("endpoint", &self.endpoint)
            .field("relay_issuer", &self.relay_issuer)
            .field("environment_credential", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayConnectBootstrap {
    pub environment_id: String,
    pub endpoint: RelayManagedEndpoint,
    pub credential: String,
}

impl std::fmt::Debug for RelayConnectBootstrap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayConnectBootstrap")
            .field("environment_id", &self.environment_id)
            .field("endpoint", &self.endpoint)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Deserialize)]
struct RelayDpopTokenResponse {
    access_token: String,
    expires_in: u64,
}

/// The longest r3 relies on one token, whatever the server that issued it says.
const MAX_TOKEN_TTL_SECS: u64 = 86_400;

/// How long a token is good for, from the seconds its server gave. That number can be anything.
pub(crate) fn token_ttl(expires_in: u64) -> Duration {
    Duration::from_secs(expires_in.clamp(60, MAX_TOKEN_TTL_SECS))
}

/// Expiration deadline for a server-issued OAuth/DPoP token, tracked against both monotonic
/// uptime (`Instant`) and wall-clock time (`SystemTime`).
///
/// On macOS, `Instant` (`mach_absolute_time` / `CLOCK_UPTIME_RAW`) pauses while the machine
/// sleeps, whereas JWT `exp` claims expire in wall-clock time. Taking the earlier of both
/// clocks ensures a waking laptop immediately treats elapsed tokens as expired, while monotonic
/// time still bounds token lifetime if the wall clock steps backward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenDeadline {
    pub monotonic: Instant,
    pub wall: SystemTime,
}

impl TokenDeadline {
    pub fn after(ttl: Duration) -> Self {
        let bounded = ttl.min(Duration::from_secs(MAX_TOKEN_TTL_SECS));
        let now_mono = Instant::now();
        let now_wall = SystemTime::now();
        Self {
            monotonic: now_mono.checked_add(bounded).unwrap_or(now_mono),
            wall: now_wall.checked_add(bounded).unwrap_or(now_wall),
        }
    }

    pub fn remaining(&self) -> Duration {
        self.remaining_at(Instant::now(), SystemTime::now())
    }

    pub fn remaining_at(&self, now_mono: Instant, now_wall: SystemTime) -> Duration {
        let mono_rem = self.monotonic.saturating_duration_since(now_mono);
        let wall_rem = self.wall.duration_since(now_wall).unwrap_or(Duration::ZERO);
        mono_rem.min(wall_rem)
    }

    pub fn is_valid_with_leeway(&self, leeway: Duration) -> bool {
        self.remaining() > leeway
    }

    pub fn is_expired(&self) -> bool {
        self.remaining().is_zero()
    }
}

#[derive(Clone)]
pub struct CachedRelayDpopToken {
    pub access_token: String,
    pub expires_at: TokenDeadline,
    pub scope: String,
    pub relay_url: String,
    pub dpop_thumbprint: String,
    pub account_id: String,
}

impl std::fmt::Debug for CachedRelayDpopToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedRelayDpopToken")
            .field("access_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .field("relay_url", &self.relay_url)
            .field("dpop_thumbprint", &self.dpop_thumbprint)
            .field("account_id", &self.account_id)
            .finish()
    }
}

pub fn make_relay_http_agent(read_timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(read_timeout_secs))
        .timeout_write(Duration::from_secs(10))
        .build()
}

pub fn make_fresh_relay_http_agent(read_timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .max_idle_connections(0)
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(read_timeout_secs))
        .timeout_write(Duration::from_secs(10))
        .build()
}

fn is_stale_keepalive_error(err: &ureq::Error) -> bool {
    let ureq::Error::Transport(t) = err else {
        return false;
    };
    t.kind() == ureq::ErrorKind::Io
        && std::error::Error::source(t)
            .and_then(|s| s.downcast_ref::<io::Error>())
            .is_none_or(|io_err| {
                matches!(
                    io_err.kind(),
                    io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionAborted
                )
            })
}

/// Runs an idempotent Clerk/Relay HTTP request against `agent`, transparently redialing once on a
/// fresh non-pooling agent when `ureq` 2.x hits a dead pooled keep-alive socket (for example after
/// system sleep or idle timeouts, since `ureq` 2.x never auto-retries `POST` on closed sockets).
/// The closure constructs fresh request headers (including single-use DPoP proofs) per attempt.
fn call_with_fresh_keepalive_retry(
    agent: &ureq::Agent,
    read_timeout_secs: u64,
    send: impl Fn(&ureq::Agent) -> Result<Result<ureq::Response, ureq::Error>, String>,
) -> Result<Result<ureq::Response, ureq::Error>, String> {
    match send(agent)? {
        Ok(resp) => Ok(Ok(resp)),
        Err(err) if is_stale_keepalive_error(&err) => {
            let fresh = make_fresh_relay_http_agent(read_timeout_secs);
            send(&fresh)
        }
        Err(err) => Ok(Err(err)),
    }
}

const PERMANENT_ERROR_NEEDLES: &[&str] = &[
    "http 400", "http 401", "http 403", "http 404", "security block", "mismatch",
    "sign in to t3 connect", "unauthorized", "forbidden", "invalid_grant", "session_not_found",
    "client_not_found", "revoked", "unlinked", "environment not found",
];

const TRANSIENT_ERROR_NEEDLES: &[&str] = &[
    "network error", "network is unreachable", "no route to host", "host is down",
    "failed to lookup address", "nodename nor servname", "temporary failure in name resolution",
    "dns", "connection refused", "connection reset", "connection aborted", "connect failed",
    "broken pipe", "unexpected eof", "timed out", "timeout", "transport", "offline",
    "http 408", "http 429", "http 500", "http 502", "http 503", "http 504",
    "http 520", "http 521", "http 522", "http 523", "http 524", "http 525", "http 526", "http 530",
    "managed_endpoint_allocation_not_ready",
    "tunnel unreachable", "could not reach", "io error", "tls",
];

/// Classifies whether an auth/connect failure is a genuine permanent authorization or
/// configuration error (revoked session, unlinked host, forbidden, identity mismatch) — as
/// opposed to a transient offline/network/DNS/tunnel glitch.
pub fn is_permanent_connect_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    // Matches upstream `client-runtime/src/connection/errors.ts`: relay returns HTTP 403 with
    // `managed_endpoint_allocation_not_ready` while a host is still swapping in a new tunnel.
    if lower.contains("managed_endpoint_allocation_not_ready") {
        return false;
    }
    PERMANENT_ERROR_NEEDLES.iter().any(|n| lower.contains(n))
}

/// Classifies whether a T3 Connect or direct-host error is a transient offline/network/tunnel
/// glitch worth retrying automatically (rather than revoking credentials or disconnecting).
pub fn is_transient_connect_error(msg: &str) -> bool {
    if is_permanent_connect_auth_error(msg) {
        return false;
    }
    let lower = msg.to_ascii_lowercase();
    TRANSIENT_ERROR_NEEDLES.iter().any(|n| lower.contains(n))
}

const MAX_CONNECT_JSON_BYTES: u64 = 2 * 1024 * 1024;

/// Distinct failure modes for [`read_http_body_bounded`] so callers can retry transport/TLS
/// errors (including `rustls`'s `io::ErrorKind::InvalidData`) without retrying oversize bodies.
#[derive(Debug)]
pub(crate) enum BoundedBodyError {
    TooLarge(u64),
    Io(io::Error),
}

impl std::fmt::Display for BoundedBodyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge(limit) => write!(f, "JSON response exceeded {limit} bytes"),
            Self::Io(err) => err.fmt(f),
        }
    }
}

/// Bound the decoded body, including gzip expansion, before parsing any HTTP JSON.
/// The extra byte distinguishes an exact fit from a truncated, possibly valid JSON prefix.
pub(crate) fn read_http_body_bounded(
    resp: ureq::Response,
    max_bytes: u64,
) -> Result<Vec<u8>, BoundedBodyError> {
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(BoundedBodyError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(BoundedBodyError::TooLarge(max_bytes));
    }
    Ok(bytes)
}

pub(crate) fn read_json_bounded<T: serde::de::DeserializeOwned>(
    resp: ureq::Response,
    max_bytes: u64,
) -> Result<T, String> {
    let bytes = read_http_body_bounded(resp, max_bytes).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn clerk_error_message(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            if let Ok(v) = read_json_bounded::<Value>(resp, MAX_CONNECT_JSON_BYTES)
                && let Some(msg) = v
                    .pointer("/errors/0/long_message")
                    .or_else(|| v.pointer("/errors/0/message"))
                    .and_then(Value::as_str)
            {
                return redact_sensitive_text(msg);
            }
            redact_sensitive_text(&format!("Clerk auth failed (HTTP {code})"))
        }
        ureq::Error::Transport(t) => {
            redact_sensitive_text(&format!("Network error contacting Clerk: {t}"))
        }
    }
}

/// Preserves the HTTP status code on background Clerk session-token failures so transient 429/5xx
/// responses are retried and genuine 401/403/404 responses surface the real Clerk reason.
fn clerk_session_error_message(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            if let Ok(v) = read_json_bounded::<Value>(resp, MAX_CONNECT_JSON_BYTES)
                && let Some(msg) = v
                    .pointer("/errors/0/long_message")
                    .or_else(|| v.pointer("/errors/0/message"))
                    .or_else(|| v.pointer("/errors/0/code"))
                    .and_then(Value::as_str)
            {
                return redact_sensitive_text(&format!("Clerk auth failed (HTTP {code}: {msg})"));
            }
            redact_sensitive_text(&format!("Clerk auth failed (HTTP {code})"))
        }
        ureq::Error::Transport(t) => {
            redact_sensitive_text(&format!("Network error contacting Clerk: {t}"))
        }
    }
}

fn relay_error_message(action: &str, err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            if let Ok(v) = read_json_bounded::<Value>(resp, MAX_CONNECT_JSON_BYTES) {
                let reason = v
                    .get("reason")
                    .or_else(|| v.get("message"))
                    .or_else(|| v.get("code"))
                    .and_then(Value::as_str);
                if let Some(r) = reason {
                    return redact_sensitive_text(&format!("{action} failed (HTTP {code}: {r})"));
                }
            }
            redact_sensitive_text(&format!("{action} failed (HTTP {code})"))
        }
        ureq::Error::Transport(t) => {
            redact_sensitive_text(&format!("Network error during {action}: {t}"))
        }
    }
}

fn extract_clerk_auth_header(resp: &ureq::Response, fallback: &str) -> String {
    resp.header("authorization")
        .or_else(|| resp.header("Authorization"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| fallback.to_owned())
}

fn extract_completed_account(
    json: &Value,
    client_token: String,
    fallback_email: &str,
) -> Option<PersistedCloudAccount> {
    let client = json.get("client").unwrap_or(json);
    let session_id = json
        .pointer("/response/created_session_id")
        .or_else(|| client.get("last_active_session_id"))
        .or_else(|| client.pointer("/sessions/0/id"))
        .and_then(Value::as_str)?
        .to_owned();
    if session_id.is_empty() || client_token.is_empty() {
        return None;
    }

    let sessions = client.get("sessions").and_then(Value::as_array);
    let active_session = sessions.and_then(|arr| {
        arr.iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(session_id.as_str()))
            .or_else(|| arr.first())
    });

    let account_id = active_session
        .and_then(|s| s.pointer("/user/id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let email = active_session
        .and_then(|s| {
            s.pointer("/user/email_addresses/0/email_address")
                .or_else(|| s.pointer("/public_user_data/identifier"))
        })
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_email)
        .to_owned();

    Some(PersistedCloudAccount {
        client_token,
        session_id,
        email,
        account_id,
    })
}

fn clerk_post_form(
    agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    path: &str,
    client_token: Option<&str>,
    form: &[(&str, &str)],
) -> Result<(String, ureq::Response), String> {
    let url = format!("{}{path}?_is_native=true", cfg.clerk_frontend_api);
    let mut req = agent.post(&url);
    if let Some(tok) = client_token {
        req = req.set("Authorization", tok);
    }
    let resp = req.send_form(form).map_err(clerk_error_message)?;
    let next_token = extract_clerk_auth_header(&resp, client_token.unwrap_or(""));
    Ok((next_token, resp))
}

fn relay_post_bearer_json(
    agent: &ureq::Agent,
    relay_url: &str,
    path: &str,
    clerk_jwt: &str,
    payload: Value,
    action: &str,
) -> Result<ureq::Response, String> {
    let url = format!("{}{path}", relay_url.trim_end_matches('/'));
    agent
        .post(&url)
        .set("Authorization", &format!("Bearer {clerk_jwt}"))
        .send_json(payload)
        .map_err(|e| relay_error_message(action, e))
}

#[allow(clippy::too_many_arguments)]
fn relay_post_dpop(
    agent: &ureq::Agent,
    relay_url: &str,
    path: &str,
    relay_dpop_token: &str,
    dpop_key: &DpopKeyPair,
    payload: Option<Value>,
    read_timeout_secs: u64,
    action: &str,
) -> Result<ureq::Response, String> {
    let url = format!("{}{path}", relay_url.trim_end_matches('/'));
    call_with_fresh_keepalive_retry(agent, read_timeout_secs, |active_agent| {
        let proof = dpop_key.create_proof("POST", &url, Some(relay_dpop_token))?;
        let req = active_agent
            .post(&url)
            .set("Authorization", &format!("DPoP {relay_dpop_token}"))
            .set("DPoP", &proof);
        Ok(match payload.as_ref() {
            Some(body) => req.send_json(body.clone()),
            None => req.call(),
        })
    })?
    .map_err(|e| relay_error_message(action, e))
}

/// Starts a Clerk native sign-in (`_is_native=true`) for an email address.
/// Automatically prepares `email_code` OTP if `use_password` is false and email_code is supported.
pub fn clerk_start_email_sign_in(
    cfg: &T3ConnectConfig,
    email: &str,
    use_password: bool,
) -> Result<ClerkAuthStep, String> {
    let email = email.trim();
    if email.is_empty() {
        return Err("Enter your T3 Connect email address.".to_owned());
    }
    let agent = make_relay_http_agent(15);
    let (client_token, resp) =
        clerk_post_form(&agent, cfg, "/v1/client/sign_ins", None, &[("identifier", email)])?;
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid Clerk sign-in response: {e}"))?;

    let sign_in_id = body
        .pointer("/response/id")
        .and_then(Value::as_str)
        .ok_or_else(|| "Clerk did not return a sign-in ID.".to_owned())?
        .to_owned();

    let factors = body
        .pointer("/response/supported_first_factors")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if use_password {
        let has_pw = factors
            .iter()
            .any(|f| f.get("strategy").and_then(Value::as_str) == Some("password"));
        if !has_pw {
            return Err(
                "This account does not have a password set. Switch to Email Code instead."
                    .to_owned(),
            );
        }
        return Ok(ClerkAuthStep::AwaitingPassword {
            sign_in_id,
            client_token,
            email: email.to_owned(),
        });
    }

    let email_addr_id = factors
        .iter()
        .find(|f| f.get("strategy").and_then(Value::as_str) == Some("email_code"))
        .and_then(|f| f.get("email_address_id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "Email verification code is not available for this account. Try Password or use Direct / Local (`t3 pair`)."
                .to_owned()
        })?
        .to_owned();

    let updated_token =
        clerk_prepare_email_code(cfg, &sign_in_id, &client_token, &email_addr_id)?;
    Ok(ClerkAuthStep::AwaitingEmailCode {
        sign_in_id,
        client_token: updated_token,
        email: email.to_owned(),
        email_address_id: email_addr_id,
    })
}

pub fn clerk_prepare_email_code(
    cfg: &T3ConnectConfig,
    sign_in_id: &str,
    client_token: &str,
    email_address_id: &str,
) -> Result<String, String> {
    let agent = make_relay_http_agent(15);
    let path = format!("/v1/client/sign_ins/{sign_in_id}/prepare_first_factor");
    let form = [("strategy", "email_code"), ("email_address_id", email_address_id)];
    clerk_post_form(&agent, cfg, &path, Some(client_token), &form).map(|(tok, _)| tok)
}

pub enum ClerkFactorOutcome {
    Complete(PersistedCloudAccount),
    NeedsSecondFactor(ClerkAuthStep),
}

pub fn clerk_attempt_first_factor(
    cfg: &T3ConnectConfig,
    sign_in_id: &str,
    client_token: &str,
    email: &str,
    strategy: &str,
    secret: &str,
) -> Result<ClerkFactorOutcome, String> {
    let agent = make_relay_http_agent(15);
    let path = format!("/v1/client/sign_ins/{sign_in_id}/attempt_first_factor");
    let field_name = if strategy == "password" { "password" } else { "code" };
    let form = [("strategy", strategy), (field_name, secret.trim())];
    let (next_token, resp) = clerk_post_form(&agent, cfg, &path, Some(client_token), &form)?;
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid Clerk verification response: {e}"))?;

    let status = body
        .pointer("/response/status")
        .and_then(Value::as_str)
        .unwrap_or("");
    match status {
        "complete" => {
            let acct = extract_completed_account(&body, next_token, email)
                .ok_or_else(|| "Clerk sign-in completed but no session was returned.".to_owned())?;
            Ok(ClerkFactorOutcome::Complete(acct))
        }
        "needs_second_factor" => {
            let second_strategy = body
                .pointer("/response/supported_second_factors/0/strategy")
                .and_then(Value::as_str)
                .unwrap_or("totp")
                .to_owned();
            let mut updated_token = next_token;
            if second_strategy == "email_code" || second_strategy == "phone_code" {
                let prep_path = format!("/v1/client/sign_ins/{sign_in_id}/prepare_second_factor");
                let prep_form = [("strategy", second_strategy.as_str())];
                if let Ok((tok, _)) =
                    clerk_post_form(&agent, cfg, &prep_path, Some(&updated_token), &prep_form)
                {
                    updated_token = tok;
                }
            }
            Ok(ClerkFactorOutcome::NeedsSecondFactor(
                ClerkAuthStep::AwaitingSecondFactor {
                    sign_in_id: sign_in_id.to_owned(),
                    client_token: updated_token,
                    email: email.to_owned(),
                    strategy: second_strategy,
                },
            ))
        }
        other => Err(format!("Unexpected Clerk sign-in status: {other}")),
    }
}

pub fn clerk_attempt_second_factor(
    cfg: &T3ConnectConfig,
    sign_in_id: &str,
    client_token: &str,
    email: &str,
    strategy: &str,
    code: &str,
) -> Result<PersistedCloudAccount, String> {
    let agent = make_relay_http_agent(15);
    let path = format!("/v1/client/sign_ins/{sign_in_id}/attempt_second_factor");
    let form = [("strategy", strategy), ("code", code.trim())];
    let (next_token, resp) = clerk_post_form(&agent, cfg, &path, Some(client_token), &form)?;
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid Clerk 2FA response: {e}"))?;

    extract_completed_account(&body, next_token, email)
        .ok_or_else(|| "Clerk 2FA did not complete session creation.".to_owned())
}

/// Mints a short-lived Clerk session JWT for the `t3-relay` template.
/// Returns `(jwt, updated_client_token)`.
pub fn clerk_mint_relay_jwt(
    agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &PersistedCloudAccount,
) -> Result<(String, Option<String>), String> {
    if !account.is_signed_in() {
        return Err("Sign in to T3 Connect first.".to_owned());
    }
    let url = format!(
        "{}/v1/client/sessions/{}/tokens/{}?_is_native=true",
        cfg.clerk_frontend_api, account.session_id, cfg.clerk_jwt_template
    );
    let resp = call_with_fresh_keepalive_retry(agent, 12, |active_agent| {
        Ok(active_agent
            .post(&url)
            .set("Authorization", &account.client_token)
            .call())
    })?
    .map_err(clerk_session_error_message)?;

    let header_token = extract_clerk_auth_header(&resp, &account.client_token);
    let rotated = (header_token != account.client_token).then_some(header_token);
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid Clerk session token response: {e}"))?;
    let jwt = body
        .get("jwt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Clerk did not return a relay JWT.".to_owned())?
        .to_owned();
    Ok((jwt, rotated))
}

pub fn clerk_sign_out(cfg: &T3ConnectConfig, account: &PersistedCloudAccount) -> Result<(), String> {
    if !account.is_signed_in() {
        return Ok(());
    }
    let agent = make_relay_http_agent(5);
    let url = format!(
        "{}/v1/client/sessions/{}/end?_is_native=true",
        cfg.clerk_frontend_api, account.session_id
    );
    match agent
        .post(&url)
        .set("Authorization", &account.client_token)
        .call()
    {
        Ok(_) => Ok(()),
        // Already expired or revoked remotely.
        Err(ureq::Error::Status(401 | 404, _)) => Ok(()),
        Err(err) => Err(crate::protocol::redact_sensitive_text(&format!(
            "Clerk sign-out failed: {err}"
        ))),
    }
}

/// Lists all T3 Connect environments linked to the signed-in user.
pub fn relay_list_environments(
    agent: &ureq::Agent,
    relay_url: &str,
    clerk_jwt: &str,
) -> Result<Vec<RelayEnvironmentRecord>, String> {
    let url = format!("{}/v1/environments", relay_url.trim_end_matches('/'));
    let resp = call_with_fresh_keepalive_retry(agent, 12, |active_agent| {
        Ok(active_agent
            .get(&url)
            .set("Authorization", &format!("Bearer {clerk_jwt}"))
            .call())
    })?
    .map_err(|e| relay_error_message("list T3 Connect environments", e))?;
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid relay environments payload: {e}"))?;
    let envs = body
        .get("environments")
        .cloned()
        .unwrap_or_else(|| json!([]));
    serde_json::from_value(envs)
        .map_err(|e| format!("Could not decode relay environments: {e}"))
}

/// Exchanges a Clerk `t3-relay` JWT for a DPoP-bound relay access token.
pub fn relay_exchange_dpop_token(
    agent: &ureq::Agent,
    relay_url: &str,
    clerk_jwt: &str,
    scope: &str,
    dpop_key: &DpopKeyPair,
) -> Result<CachedRelayDpopToken, String> {
    let issuer = relay_url.trim_end_matches('/');
    let url = format!("{issuer}/v1/client/dpop-token");
    let resp = call_with_fresh_keepalive_retry(agent, 12, |active_agent| {
        let proof = dpop_key.create_proof("POST", &url, None)?;
        Ok(active_agent
            .post(&url)
            .set("DPoP", &proof)
            .send_form(&[
                ("grant_type", TOKEN_EXCHANGE_GRANT_TYPE),
                ("subject_token", clerk_jwt),
                ("subject_token_type", RELAY_JWT_SUBJECT_TOKEN_TYPE),
                ("requested_token_type", ACCESS_TOKEN_TYPE),
                ("resource", issuer),
                ("scope", scope),
                ("client_id", RELAY_CLIENT_ID),
            ]))
    })?
    .map_err(|e| relay_error_message("relay DPoP token exchange", e))?;

    let parsed: RelayDpopTokenResponse = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid relay DPoP token response: {e}"))?;

    Ok(CachedRelayDpopToken {
        access_token: parsed.access_token,
        expires_at: TokenDeadline::after(token_ttl(parsed.expires_in)),
        scope: scope.to_owned(),
        relay_url: issuer.to_owned(),
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
        account_id: String::new(),
    })
}

/// Checks online/offline health of a single linked environment via the relay.
pub fn relay_check_environment_status(
    agent: &ureq::Agent,
    relay_url: &str,
    relay_dpop_token: &str,
    environment_id: &str,
    dpop_key: &DpopKeyPair,
) -> Option<String> {
    let resp = relay_post_dpop(
        agent,
        relay_url,
        &format!("/v1/environments/{environment_id}/status"),
        relay_dpop_token,
        dpop_key,
        None,
        3,
        "T3 Connect environment status",
    )
    .ok()?;
    let body: Value = read_json_bounded(resp, MAX_CONNECT_JSON_BYTES).ok()?;
    body.get("status").and_then(Value::as_str).map(str::to_owned)
}

/// Mints a one-time DPoP-bound bootstrap credential for connecting directly to a linked environment.
pub fn relay_connect_environment(
    agent: &ureq::Agent,
    relay_url: &str,
    relay_dpop_token: &str,
    environment_id: &str,
    dpop_key: &Arc<DpopKeyPair>,
) -> Result<RelayConnectBootstrap, String> {
    let resp = relay_post_dpop(
        agent,
        relay_url,
        &format!("/v1/environments/{environment_id}/connect"),
        relay_dpop_token,
        dpop_key,
        Some(json!({
            "clientKeyThumbprint": dpop_key.thumbprint(),
            "clientProofKeyThumbprint": dpop_key.thumbprint(),
        })),
        12,
        "T3 Connect environment bootstrap",
    )?;
    read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid relay connect response: {e}"))
}

/// Requests a one-time challenge from the T3 Connect relay to link a host environment.
pub fn relay_create_environment_link_challenge(
    agent: &ureq::Agent,
    relay_url: &str,
    clerk_jwt: &str,
    managed_tunnels_enabled: bool,
    publish_activity: bool,
) -> Result<RelayEnvironmentLinkChallengeResponse, String> {
    let resp = relay_post_bearer_json(
        agent,
        relay_url,
        "/v1/client/environment-link-challenges",
        clerk_jwt,
        json!({
            "notificationsEnabled": publish_activity,
            "liveActivitiesEnabled": publish_activity,
            "managedTunnelsEnabled": managed_tunnels_enabled,
        }),
        "create T3 Connect link challenge",
    )?;
    read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid relay link challenge response: {e}"))
}

/// Submits a host-signed link proof to register the host under the signed-in T3 Connect account.
pub fn relay_link_environment(
    agent: &ureq::Agent,
    relay_url: &str,
    clerk_jwt: &str,
    proof: &str,
    managed_tunnels_enabled: bool,
    publish_activity: bool,
) -> Result<RelayEnvironmentLinkResponse, String> {
    let resp = relay_post_bearer_json(
        agent,
        relay_url,
        "/v1/client/environment-links",
        clerk_jwt,
        json!({
            "proof": proof,
            "notificationsEnabled": publish_activity,
            "liveActivitiesEnabled": publish_activity,
            "managedTunnelsEnabled": managed_tunnels_enabled,
        }),
        "link host to T3 Connect",
    )?;
    read_json_bounded(resp, MAX_CONNECT_JSON_BYTES)
        .map_err(|e| format!("Invalid relay link response: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    #[test]
    fn derives_clerk_frontend_api_from_publishable_key() {
        assert_eq!(
            clerk_frontend_api_from_publishable_key(DEFAULT_CLERK_PUBLISHABLE_KEY).as_deref(),
            Some("https://clerk.t3.codes")
        );
        assert!(clerk_frontend_api_from_publishable_key("pk_live_not!valid").is_none());
    }

    #[test]
    fn token_lifetimes_from_a_server_are_bounded() {
        assert_eq!(token_ttl(0), Duration::from_secs(60));
        assert_eq!(token_ttl(3600), Duration::from_secs(3600));
        assert_eq!(token_ttl(u64::MAX), Duration::from_secs(86_400));

        let now_mono = Instant::now();
        let now_wall = SystemTime::now();
        for ttl in [token_ttl(u64::MAX), Duration::from_millis(u64::MAX), Duration::MAX] {
            let at = TokenDeadline::after(ttl);
            assert!(at.monotonic > now_mono, "a long lifetime is still one");
            assert!(at.monotonic <= Instant::now() + Duration::from_secs(86_400));
            assert!(at.wall > now_wall, "wall-clock deadline advances with TTL");
            assert!(at.wall <= SystemTime::now() + Duration::from_secs(86_400));
        }

        // Simulating macOS sleep: monotonic `Instant` barely moved while wall clock jumped past TTL.
        let base_mono = Instant::now();
        let base_wall = SystemTime::now();
        let deadline = TokenDeadline {
            monotonic: base_mono + Duration::from_secs(1800),
            wall: base_wall + Duration::from_secs(1800),
        };
        assert_eq!(
            deadline.remaining_at(
                base_mono + Duration::from_secs(5),
                base_wall + Duration::from_secs(3600),
            ),
            Duration::ZERO,
            "wall-clock sleep past TTL must immediately expire the token"
        );
        // Simulating backward wall-clock jump (NTP step): monotonic clock still bounds TTL.
        assert_eq!(
            deadline.remaining_at(
                base_mono + Duration::from_secs(1800),
                base_wall - Duration::from_secs(3600),
            ),
            Duration::ZERO,
            "backward wall-clock step must never extend token lifetime past monotonic TTL"
        );
    }

    #[test]
    fn normalizes_dpop_htu_and_computes_verification_code() {
        assert_eq!(
            normalize_dpop_htu("https://relay.t3.codes/v1/environments/env-1/connect?a=1#frag")
                .unwrap(),
            "https://relay.t3.codes/v1/environments/env-1/connect"
        );
        let code = connect_device_verification_code("ABCDEFGH12345");
        assert_eq!(code.len(), 9);
        assert_eq!(&code[4..5], "-");
        // Verify exact match with TypeScript connectDeviceVerificationCode("ABCDEFGH")
        // A=0->'2', B=1->'3', C=2->'4', D=3->'5', E=4->'6', F=5->'7', G=6->'8', H=7->'9'
        assert_eq!(code, "2345-6789");
    }

    #[test]
    fn generates_persists_and_verifies_es256_dpop_proof_with_ath() {
        let kp = DpopKeyPair::generate().expect("generate P-256 keypair");
        let b64 = kp.to_pkcs8_b64();
        let reloaded = DpopKeyPair::from_pkcs8_b64(&b64).expect("reload PKCS#8 keypair");
        assert_eq!(kp.thumbprint(), reloaded.thumbprint());
        assert_eq!(kp.verification_code(), reloaded.verification_code());

        let proof = reloaded
            .create_proof(
                "POST",
                "https://relay.t3.codes/v1/environments/env-1/connect?debug=1",
                Some("tok-access-123"),
            )
            .expect("sign DPoP proof");

        let parts: Vec<&str> = proof.split('.').collect();
        assert_eq!(parts.len(), 3);

        let header: Value =
            serde_json::from_slice(&B64_URL.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        assert_eq!(header["jwk"]["kty"], "EC");
        assert_eq!(header["jwk"]["crv"], "P-256");

        let payload: Value =
            serde_json::from_slice(&B64_URL.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(payload["htm"], "POST");
        assert_eq!(
            payload["htu"],
            "https://relay.t3.codes/v1/environments/env-1/connect"
        );
        let expected_ath =
            B64_URL.encode(digest::digest(&digest::SHA256, b"tok-access-123").as_ref());
        assert_eq!(payload["ath"], expected_ath);

        // Independently verify the 64-byte raw IEEE P1363 ES256 signature from header.jwk!
        let x = B64_URL.decode(header["jwk"]["x"].as_str().unwrap()).unwrap();
        let y = B64_URL.decode(header["jwk"]["y"].as_str().unwrap()).unwrap();
        assert_eq!(x.len(), 32);
        assert_eq!(y.len(), 32);
        let mut uncompressed = vec![0x04];
        uncompressed.extend_from_slice(&x);
        uncompressed.extend_from_slice(&y);
        let sig = B64_URL.decode(parts[2]).unwrap();
        assert_eq!(sig.len(), 64);

        let pub_key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &uncompressed);
        let signing_input = format!("{}.{}", parts[0], parts[1]);
        pub_key
            .verify(signing_input.as_bytes(), &sig)
            .expect("ES256 DPoP signature must verify against header.jwk");
        assert!(
            sig[32..64] <= P256_HALF_ORDER[..],
            "ES256 signature must be canonical low-S for @noble/curves compatibility"
        );

        // Stress-test 40 freshly signed proofs to verify every single one is low-S and valid.
        for i in 0..40 {
            let p = reloaded
                .create_proof(
                    "GET",
                    &format!("https://host.connect.t3.codes/ws?seq={i}"),
                    Some("ws-ticket-abc"),
                )
                .expect("sign proof");
            let segs: Vec<&str> = p.split('.').collect();
            let raw_sig = B64_URL.decode(segs[2]).unwrap();
            assert_eq!(raw_sig.len(), 64);
            assert!(raw_sig[32..64] <= P256_HALF_ORDER[..]);
            pub_key
                .verify(format!("{}.{}", segs[0], segs[1]).as_bytes(), &raw_sig)
                .expect("every normalized low-S signature must verify");
        }
    }

    #[test]
    fn redacts_dpop_and_clerk_secrets_in_any_order() {
        let raw = "Authorization: DPoP eyJhbGciOiJFUzI1NiJ9.abc.def GET /ws?wsTicket=tk123&dpop=eyJ.sig&rotating_token_nonce=n999 Bearer b-secret";
        let clean = redact_sensitive_text(raw);
        assert!(!clean.contains("eyJhbGciOiJFUzI1NiJ9"));
        assert!(!clean.contains("tk123"));
        assert!(!clean.contains("eyJ.sig"));
        assert!(!clean.contains("n999"));
        assert!(!clean.contains("b-secret"));
        assert!(clean.contains("DPoP [REDACTED]"));
        assert!(clean.contains("wsTicket=[REDACTED]"));
        assert!(clean.contains("dpop=[REDACTED]"));
        assert!(clean.contains("rotating_token_nonce=[REDACTED]"));
        assert!(clean.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn transient_connect_error_classification_retries_only_transient_glitches() {
        assert!(is_transient_connect_error(
            "Network error contacting T3 Connect host: connection reset"
        ));
        assert!(is_transient_connect_error("HTTP 502: Bad Gateway"));
        assert!(is_transient_connect_error(
            "Host tunnel unreachable (HTTP 530). Reconnecting…"
        ));
        assert!(is_transient_connect_error(
            "HTTP 503: tunnel temporarily unavailable"
        ));
        assert!(is_transient_connect_error("Timed out connecting to host"));
        assert!(is_transient_connect_error("HTTP 408: Request Timeout"));
        assert!(is_transient_connect_error(
            "T3 Connect environment bootstrap failed (HTTP 403: managed_endpoint_allocation_not_ready)"
        ));
        assert!(!is_permanent_connect_auth_error(
            "T3 Connect environment bootstrap failed (HTTP 403: managed_endpoint_allocation_not_ready)"
        ));
        assert!(is_transient_connect_error(
            "Clerk auth failed (HTTP 429: Too many requests)"
        ));
        assert!(is_permanent_connect_auth_error(
            "Clerk auth failed (HTTP 401: Unable to authenticate)"
        ));
        assert!(!is_transient_connect_error(
            "HTTP 401: Unauthorized session token"
        ));
        assert!(!is_transient_connect_error(
            "HTTP 403: Device not authorized"
        ));
        assert!(!is_transient_connect_error(
            "Environment identity mismatch"
        ));
    }

    #[test]
    fn stale_keepalive_post_recovers_on_fresh_socket_with_new_dpop_proof() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let seen_jtis: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_jtis_srv = Arc::clone(&seen_jtis);

        let srv = thread::spawn(move || {
            let read_req = |stream: &mut std::net::TcpStream| -> Option<(String, Option<String>)> {
                let mut reader = BufReader::new(stream.try_clone().ok()?);
                let mut line = String::new();
                if reader.read_line(&mut line).ok()? == 0 {
                    return None;
                }
                let mut content_len = 0usize;
                let mut dpop_jti = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).ok()? == 0 || h == "\r\n" || h == "\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        } else if k.trim().eq_ignore_ascii_case("dpop") {
                            let parts: Vec<&str> = v.trim().split('.').collect();
                            if parts.len() == 3
                                && let Ok(bytes) = B64_URL.decode(parts[1])
                                && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
                            {
                                dpop_jti = val.get("jti").and_then(Value::as_str).map(str::to_owned);
                            }
                        }
                    }
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut body);
                }
                Some((line, dpop_jti))
            };

            // Conn 1: serve a keep-alive GET /v1/environments, then abruptly close before
            // replying to the reused keep-alive POST /v1/environments/env-1/connect.
            let (mut s1, _) = listener.accept().expect("accept conn 1");
            let _ = read_req(&mut s1);
            let body1 = br#"{"environments":[]}"#;
            let resp1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
                body1.len()
            );
            s1.write_all(resp1.as_bytes()).unwrap();
            s1.write_all(body1).unwrap();
            s1.flush().unwrap();
            if let Some((_, Some(jti))) = read_req(&mut s1) {
                seen_jtis_srv.lock().unwrap().push(jti);
            }
            drop(s1);

            // Conn 2: fresh redial from `call_with_fresh_keepalive_retry` must succeed with a new jti.
            let (mut s2, _) = listener.accept().expect("accept conn 2");
            if let Some((_, Some(jti))) = read_req(&mut s2) {
                seen_jtis_srv.lock().unwrap().push(jti);
            }
            let body2 = serde_json::to_vec(&json!({
                "environmentId": "env-1",
                "endpoint": {
                    "httpBaseUrl": "https://host.t3coderelay.com",
                    "wsBaseUrl": "wss://host.t3coderelay.com/ws",
                    "providerKind": "cloudflare_tunnel"
                },
                "credential": "boot-cred-1"
            }))
            .unwrap();
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body2.len()
            );
            s2.write_all(resp2.as_bytes()).unwrap();
            s2.write_all(&body2).unwrap();
            s2.flush().unwrap();
        });

        let base = format!("http://127.0.0.1:{port}");
        let agent = make_relay_http_agent(5);
        let key = Arc::new(DpopKeyPair::generate().expect("dpop key"));

        // Seed `agent`'s keep-alive pool with conn 1.
        let envs = relay_list_environments(&agent, &base, "clerk-jwt").expect("list envs");
        assert!(envs.is_empty());

        // POST on the stale keep-alive socket must transparently retry on a fresh socket.
        let boot = relay_connect_environment(&agent, &base, "relay-tok", "env-1", &key)
            .expect("stale keep-alive POST should recover cleanly");
        assert_eq!(boot.credential, "boot-cred-1");
        srv.join().expect("server thread finished");

        let jtis = seen_jtis.lock().unwrap();
        assert_eq!(jtis.len(), 2, "expected initial attempt + fresh retry");
        assert_ne!(jtis[0], jtis[1], "retry must sign a fresh single-use DPoP jti");
    }
}

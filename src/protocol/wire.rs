#![forbid(unsafe_code)]

use std::collections::HashMap;

use serde_json::{Map, Value};

/// Record separator marking non-final chunks of a split WebSocket text frame
/// (matches `packages/shared/src/socketFrameParts.ts`).
pub const SOCKET_FRAME_PART_PREFIX: char = '\u{001e}';
pub const SOCKET_FRAME_PARTS_QUERY_PARAM: &str = "frameParts";
pub const SOCKET_ACK_WINDOW_QUERY_PARAM: &str = "ackWindow";
pub const DEFAULT_SOCKET_ACK_WINDOW: usize = 4;
pub const MAX_SOCKET_ACK_WINDOW: usize = 4;
pub const MAX_ASSEMBLED_WS_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Byte-windowed streams stay 1-for-1 on RPC `Ack` frames across client and server.
pub fn is_byte_windowed_stream(tag: &str) -> bool {
    matches!(tag, "terminal.attach" | "terminal.observe")
}

/// Resolves the negotiated Ack window from server capabilities (1..=4).
pub fn resolve_ack_window(advertised: Option<u32>) -> usize {
    match advertised {
        Some(n) if n >= 1 => (n as usize).clamp(1, MAX_SOCKET_ACK_WINDOW),
        _ => 1,
    }
}

/// Reassembles `\u{001e}`-prefixed split WebSocket text frames into complete JSON messages.
#[derive(Default)]
pub struct SocketFrameAssembler {
    buf: String,
    overflowed: bool,
}

impl SocketFrameAssembler {
    pub fn reset(&mut self) {
        self.buf = String::new();
        self.overflowed = false;
    }

    /// Feeds one incoming WebSocket text frame.
    /// Returns `Some(complete_message)` when a complete message is ready to parse,
    /// or `None` when the frame was a held-back prefix chunk (or overflowed).
    pub fn push_frame<'f>(&mut self, frame: &'f str) -> Option<std::borrow::Cow<'f, str>> {
        if let Some(part) = frame.strip_prefix(SOCKET_FRAME_PART_PREFIX) {
            if !self.overflowed {
                if self.buf.len().saturating_add(part.len()) > MAX_ASSEMBLED_WS_FRAME_BYTES {
                    self.buf = String::new();
                    self.overflowed = true;
                } else {
                    self.buf.push_str(part);
                }
            }
            return None;
        }
        if self.overflowed {
            self.overflowed = false;
            self.buf = String::new();
            return None;
        }
        if self.buf.is_empty() {
            return Some(std::borrow::Cow::Borrowed(frame));
        }
        if self.buf.len().saturating_add(frame.len()) > MAX_ASSEMBLED_WS_FRAME_BYTES {
            self.buf = String::new();
            return None;
        }
        self.buf.push_str(frame);
        let full = std::mem::take(&mut self.buf);
        Some(std::borrow::Cow::Owned(full))
    }
}

struct Fnv1aUtf16 {
    hash: u64,
}

impl Fnv1aUtf16 {
    const fn new() -> Self {
        Self { hash: 0xcbf2_9ce4_8422_2325 }
    }

    #[inline]
    fn write_unit(&mut self, unit: u16) {
        for byte in unit.to_le_bytes() {
            self.hash ^= u64::from(byte);
            self.hash = self.hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    #[inline]
    fn write_ascii_byte(&mut self, byte: u8) {
        self.write_unit(u16::from(byte));
    }

    #[inline]
    fn write_ascii(&mut self, s: &str) {
        for &b in s.as_bytes() {
            self.write_ascii_byte(b);
        }
    }

    #[inline]
    fn write_str_utf16(&mut self, s: &str) {
        for unit in s.encode_utf16() {
            self.write_unit(unit);
        }
    }

    fn write_json_str(&mut self, s: &str) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.write_ascii_byte(b'"');
        for ch in s.chars() {
            match ch {
                '"' => self.write_ascii("\\\""),
                '\\' => self.write_ascii("\\\\"),
                '\x08' => self.write_ascii("\\b"),
                '\x0c' => self.write_ascii("\\f"),
                '\n' => self.write_ascii("\\n"),
                '\r' => self.write_ascii("\\r"),
                '\t' => self.write_ascii("\\t"),
                c if (c as u32) < 0x20 => {
                    let b = c as u8;
                    self.write_ascii("\\u00");
                    self.write_ascii_byte(HEX[(b >> 4) as usize]);
                    self.write_ascii_byte(HEX[(b & 0x0f) as usize]);
                }
                c => {
                    let mut buf = [0u16; 2];
                    for &mut unit in c.encode_utf16(&mut buf) {
                        self.write_unit(unit);
                    }
                }
            }
        }
        self.write_ascii_byte(b'"');
    }

    fn finish_hex(self) -> String {
        format!("{:016x}", self.hash)
    }
}

impl std::fmt::Write for Fnv1aUtf16 {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.write_str_utf16(s);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum DigestFilter {
    None,
    RootServerConfig,
    Provider { drop_catalog_lists: bool },
    SkipCheckedAt,
}

fn hash_canonical_json(value: &Value, filter: DigestFilter, out: &mut Fnv1aUtf16) {
    use std::fmt::Write as _;
    match value {
        Value::Null => out.write_ascii("null"),
        Value::Bool(b) => out.write_ascii(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let _ = write!(out, "{n}");
        }
        Value::String(s) => out.write_json_str(s),
        Value::Array(items) => {
            out.write_ascii_byte(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.write_ascii_byte(b',');
                }
                hash_canonical_json(item, DigestFilter::None, out);
            }
            out.write_ascii_byte(b']');
        }
        Value::Object(map) => {
            out.write_ascii_byte(b'{');
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|key| match filter {
                    DigestFilter::None => true,
                    DigestFilter::RootServerConfig => !matches!(
                        key.as_str(),
                        "environmentThemes"
                            | "usageLimitSources"
                            | "hostPressure"
                            | "lastEventLoopStall"
                            | "serverTime"
                    ),
                    DigestFilter::Provider { drop_catalog_lists } => {
                        !matches!(key.as_str(), "checkedAt" | "loadedCatalogDigest")
                            && !(drop_catalog_lists
                                && matches!(key.as_str(), "slashCommands" | "skills"))
                    }
                    DigestFilter::SkipCheckedAt => key.as_str() != "checkedAt",
                })
                .collect();
            // Match JavaScript `Object.keys().sort()` UTF-16 code-unit order.
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.write_ascii_byte(b',');
                }
                out.write_json_str(key);
                out.write_ascii_byte(b':');
                let Some(val) = map.get(*key) else {
                    out.write_ascii("null");
                    continue;
                };
                match (filter, key.as_str(), val) {
                    (DigestFilter::RootServerConfig, "providers", Value::Array(providers)) => {
                        out.write_ascii_byte(b'[');
                        for (pi, provider) in providers.iter().enumerate() {
                            if pi > 0 {
                                out.write_ascii_byte(b',');
                            }
                            let provider_filter = if let Some(pobj) = provider.as_object() {
                                let drop_catalog_lists =
                                    pobj.get("catalogDigest").is_some_and(|v| !v.is_null());
                                DigestFilter::Provider { drop_catalog_lists }
                            } else {
                                DigestFilter::None
                            };
                            hash_canonical_json(provider, provider_filter, out);
                        }
                        out.write_ascii_byte(b']');
                    }
                    (
                        DigestFilter::Provider { .. },
                        "usageLimits" | "versionAdvisory",
                        Value::Object(_),
                    ) => {
                        hash_canonical_json(val, DigestFilter::SkipCheckedAt, out);
                    }
                    _ => hash_canonical_json(val, DigestFilter::None, out),
                }
            }
            out.write_ascii_byte(b'}');
        }
    }
}

/// Deterministic 64-bit FNV-1a hex digest of canonical JSON encoded as UTF-16LE code units.
/// Bit-for-bit identical to `packages/contracts/src/canonicalDigest.ts`.
pub fn canonical_json_digest(value: &Value) -> String {
    let mut hasher = Fnv1aUtf16::new();
    hash_canonical_json(value, DigestFilter::None, &mut hasher);
    hasher.finish_hex()
}

/// Deterministic digest of a `ServerConfig` snapshot, matching
/// `serverConfigSnapshotDigest` in `packages/contracts/src/server.ts`.
pub fn server_config_snapshot_digest(config: &Value) -> Option<String> {
    if !config.is_object() {
        return None;
    }
    let mut hasher = Fnv1aUtf16::new();
    hash_canonical_json(config, DigestFilter::RootServerConfig, &mut hasher);
    Some(hasher.finish_hex())
}

/// Strips transient / stream-only fields from a `ServerConfig` JSON value before caching on disk.
pub fn strip_transient_server_config_fields(config: &Value) -> Value {
    let Some(obj) = config.as_object() else {
        return config.clone();
    };
    let mut out = obj.clone();
    out.remove("environmentThemes");
    out.remove("usageLimitSources");
    out.remove("hostPressure");
    out.remove("lastEventLoopStall");
    out.remove("serverTime");
    Value::Object(out)
}

fn expand_models_capabilities(models: &mut [Value], profiles: &Map<String, Value>) {
    for model in models {
        let Some(mobj) = model.as_object_mut() else {
            continue;
        };
        let Some(Value::Object(caps)) = mobj.get_mut("capabilities") else {
            continue;
        };
        let Some(profile_id) = caps
            .remove("optionProfileId")
            .and_then(|v| v.as_str().map(str::to_owned))
        else {
            continue;
        };
        if let Some(descriptors) = profiles.get(&profile_id) {
            caps.insert("optionDescriptors".to_owned(), descriptors.clone());
        }
    }
}

/// Restores inline `capabilities.optionDescriptors` from a `modelCapabilityProfiles` table.
pub fn expand_provider_model_capabilities_json(
    providers: &mut [Value],
    profiles: &Map<String, Value>,
) {
    if profiles.is_empty() {
        return;
    }
    for provider in providers {
        let Some(pobj) = provider.as_object_mut() else {
            continue;
        };
        if let Some(Value::Array(models)) = pobj.get_mut("models") {
            expand_models_capabilities(models, profiles);
        }
        if let Some(Value::Array(snaps)) = pobj.get_mut("workspaceSnapshots") {
            for snap in snaps {
                if let Some(Value::Array(models)) =
                    snap.as_object_mut().and_then(|s| s.get_mut("models"))
                {
                    expand_models_capabilities(models, profiles);
                }
            }
        }
    }
}

/// Expands a `compactSnapshot` `ServerConfig` payload into a canonical `ServerConfig` JSON value.
pub fn expand_compact_server_config(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return raw.clone();
    };
    let mut out = obj.clone();
    let profiles = out
        .remove("modelCapabilityProfiles")
        .and_then(|v| v.as_object().cloned());
    out.remove("keybindingsOverridesOnly");
    if let (Some(profiles), Some(Value::Array(providers))) = (profiles, out.get_mut("providers")) {
        expand_provider_model_capabilities_json(providers, &profiles);
    }
    Value::Object(out)
}

/// Rebuilds the full provider array from `providerStatusDeltas` against `previous`.
/// Returns `None` if a delta omits `models`/`slashCommands`/`skills` with no matching baseline
/// (caller should fall back to a full non-delta config subscription).
pub fn apply_server_provider_deltas_json(
    previous: &[Value],
    deltas: &[Value],
    profiles: Option<&Map<String, Value>>,
) -> Option<Vec<Value>> {
    let by_id: HashMap<&str, &Map<String, Value>> = previous
        .iter()
        .filter_map(|p| {
            let obj = p.as_object()?;
            let id = obj.get("instanceId")?.as_str()?;
            Some((id, obj))
        })
        .collect();

    let mut rebuilt = Vec::with_capacity(deltas.len());
    for delta in deltas {
        let Some(dobj) = delta.as_object() else {
            continue;
        };
        let instance_id = dobj.get("instanceId").and_then(Value::as_str)?;
        let base = by_id.get(instance_id).copied();
        let mut merged = dobj.clone();
        for key in ["models", "slashCommands", "skills"] {
            if !merged.contains_key(key) {
                let fallback = base.and_then(|b| b.get(key)).cloned()?;
                merged.insert(key.to_owned(), fallback);
            }
        }
        rebuilt.push(Value::Object(merged));
    }
    if let Some(profiles) = profiles {
        expand_provider_model_capabilities_json(&mut rebuilt, profiles);
    }
    Some(rebuilt)
}

/// Applies `ServerProviderCheckStamp` updates to `providers` in place.
/// Returns `false` if any stamp names a provider not present in `providers`.
pub fn apply_server_provider_check_stamps_json(providers: &mut [Value], stamps: &[Value]) -> bool {
    if stamps.is_empty() {
        return true;
    }
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(providers.len());
    for (idx, p) in providers.iter().enumerate() {
        if let Some(id) = p.get("instanceId").and_then(Value::as_str) {
            index_by_id.insert(id.to_owned(), idx);
        }
    }
    for stamp in stamps {
        let Some(sobj) = stamp.as_object() else {
            continue;
        };
        let Some(instance_id) = sobj.get("instanceId").and_then(Value::as_str) else {
            continue;
        };
        let Some(&idx) = index_by_id.get(instance_id) else {
            return false;
        };
        let Some(pobj) = providers[idx].as_object_mut() else {
            continue;
        };
        if let Some(checked_at) = sobj.get("checkedAt") {
            pobj.insert("checkedAt".to_owned(), checked_at.clone());
        }
        if let Some(ul_checked) = sobj.get("usageLimitsCheckedAt")
            && let Some(Value::Object(ul)) = pobj.get_mut("usageLimits")
        {
            ul.insert("checkedAt".to_owned(), ul_checked.clone());
        }
        if let Some(va_checked) = sobj.get("versionAdvisoryCheckedAt")
            && let Some(Value::Object(va)) = pobj.get_mut("versionAdvisory")
        {
            va.insert("checkedAt".to_owned(), va_checked.clone());
        }
    }
    true
}

/// Rebuilds an initial `ServerConfig` JSON from a cached copy plus a `snapshotUnchanged` reply.
/// Returns `None` if `providerCheckStamps` references a provider missing from `cached`.
pub fn expand_snapshot_unchanged_config_json(cached: &Value, event: &Value) -> Option<Value> {
    let mut out = strip_transient_server_config_fields(cached);
    let obj = out.as_object_mut()?;
    if let Some(stamps) = event.get("providerCheckStamps").and_then(Value::as_array)
        && !stamps.is_empty()
    {
        let providers = obj.get_mut("providers").and_then(Value::as_array_mut)?;
        if !apply_server_provider_check_stamps_json(providers, stamps) {
            return None;
        }
    }
    if let Some(server_time) = event.get("serverTime")
        && !server_time.is_null()
    {
        obj.insert("serverTime".to_owned(), server_time.clone());
    }
    if let Some(stall) = event.get("lastEventLoopStall")
        && !stall.is_null()
    {
        obj.insert("lastEventLoopStall".to_owned(), stall.clone());
    }
    Some(out)
}

/// Merges `discoveryUpdated` payload fields into a cached `ServerConfig` JSON object.
pub fn apply_discovery_update_json(config: &mut Value, payload: &Value) {
    let (Some(cobj), Some(pobj)) = (config.as_object_mut(), payload.as_object()) else {
        return;
    };
    for key in [
        "availableEditors",
        "shellRevealInFileManager",
        "shellRevealInFileManagerKind",
        "remoteOpenTargets",
        "directEndpoints",
        "refusedUpdates",
    ] {
        if let Some(val) = pobj.get(key) {
            cobj.insert(key.to_owned(), val.clone());
        }
    }
}

fn resolve_interned_slot(slot: &mut Value, ids: &[String]) {
    if let Some(idx) = slot.as_u64()
        && let Some(resolved) = ids.get(idx as usize)
    {
        *slot = Value::String(resolved.clone());
    }
}

fn expand_model_selection_ids(selection: &mut Value, ids: &[String]) {
    let Some(obj) = selection.as_object_mut() else {
        return;
    };
    if let Some(v) = obj.get_mut("instanceId") {
        resolve_interned_slot(v, ids);
    }
    if let Some(v) = obj.get_mut("model") {
        resolve_interned_slot(v, ids);
    }
}

fn expand_project_ids(project: &mut Value, ids: &[String]) {
    let Some(obj) = project.as_object_mut() else {
        return;
    };
    for key in ["id", "workspaceRoot"] {
        if let Some(v) = obj.get_mut(key) {
            resolve_interned_slot(v, ids);
        }
    }
    if let Some(sel) = obj.get_mut("defaultModelSelection") {
        expand_model_selection_ids(sel, ids);
    }
}

fn expand_thread_ids(thread: &mut Value, ids: &[String]) {
    let Some(obj) = thread.as_object_mut() else {
        return;
    };
    for key in [
        "id",
        "projectId",
        "providerInstanceId",
        "branch",
        "worktreePath",
        "activeProviderThreadId",
        "latestRunId",
        "activeRunId",
    ] {
        if let Some(v) = obj.get_mut(key) {
            resolve_interned_slot(v, ids);
        }
    }
    if let Some(sel) = obj.get_mut("modelSelection") {
        expand_model_selection_ids(sel, ids);
    }
    if let Some(Value::Object(lineage)) = obj.get_mut("lineage") {
        for key in ["parentThreadId", "rootThreadId"] {
            if let Some(v) = lineage.get_mut(key) {
                resolve_interned_slot(v, ids);
            }
        }
    }
    if let Some(Value::Array(history)) = obj.get_mut("providerInstanceHistory") {
        for item in history {
            resolve_interned_slot(item, ids);
        }
    }
}

fn expand_counts_ids(counts: &mut Value, ids: &[String]) {
    let Some(entries) = counts.as_array_mut() else {
        return;
    };
    for entry in entries {
        if let Some(v) = entry.as_object_mut().and_then(|o| o.get_mut("projectId")) {
            resolve_interned_slot(v, ids);
        }
    }
}

fn expand_snapshot_ids(container: &mut Value, ids: &[String]) {
    let Some(obj) = container.as_object_mut() else {
        return;
    };
    if let Some(Value::Array(projects)) = obj.get_mut("projects") {
        for p in projects {
            expand_project_ids(p, ids);
        }
    }
    if let Some(Value::Array(threads)) = obj.get_mut("threads") {
        for t in threads {
            expand_thread_ids(t, ids);
        }
    }
    if let Some(Value::Array(archived)) = obj.get_mut("archivedThreads") {
        for t in archived {
            expand_thread_ids(t, ids);
        }
    }
    if let Some(Value::Object(older)) = obj.get_mut("olderSettled")
        && let Some(counts) = older.get_mut("counts")
    {
        expand_counts_ids(counts, ids);
    }
    if let Some(counts) = obj.get_mut("counts") {
        expand_counts_ids(counts, ids);
    }
}

fn expand_compact_project_row(row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    if !obj.contains_key("updatedAt")
        && let Some(created) = obj.get("createdAt").cloned()
    {
        obj.insert("updatedAt".to_owned(), created);
    }
}

fn expand_compact_thread_row(row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    if !obj.contains_key("runtimeMode") {
        obj.insert("runtimeMode".to_owned(), Value::String("full-access".to_owned()));
    }
    if !obj.contains_key("interactionMode") {
        obj.insert("interactionMode".to_owned(), Value::String("default".to_owned()));
    }
    if !obj.contains_key("status") {
        obj.insert("status".to_owned(), Value::String("idle".to_owned()));
    }
    if !obj.contains_key("providerInstanceId")
        && let Some(inst) = obj
            .get("modelSelection")
            .and_then(|s| s.get("instanceId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    {
        obj.insert("providerInstanceId".to_owned(), Value::String(inst));
    }
    if !obj.contains_key("visibleItemCount")
        && let Some(count) = obj.get("itemCount").and_then(Value::as_u64)
    {
        obj.insert("visibleItemCount".to_owned(), Value::Number(count.into()));
    }
    if !obj.contains_key("updatedAt") {
        let baseline = obj
            .get("settledAt")
            .and_then(Value::as_str)
            .or_else(|| obj.get("createdAt").and_then(Value::as_str))
            .map(str::to_owned);
        if let Some(ts) = baseline {
            obj.insert("updatedAt".to_owned(), Value::String(ts));
        }
    }
    if let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_owned)
        && let Some(Value::Object(lineage)) = obj.get_mut("lineage")
        && !lineage.contains_key("rootThreadId")
    {
        lineage.insert("rootThreadId".to_owned(), Value::String(id));
    }
}

fn expand_compact_snapshot_container(container: &mut Value) {
    let Some(obj) = container.as_object_mut() else {
        return;
    };
    if let Some(Value::Array(projects)) = obj.get_mut("projects") {
        for p in projects {
            expand_compact_project_row(p);
        }
    }
    if let Some(Value::Array(threads)) = obj.get_mut("threads") {
        for t in threads {
            expand_compact_thread_row(t);
        }
    }
    if let Some(Value::Array(archived)) = obj.get_mut("archivedThreads") {
        for t in archived {
            expand_compact_thread_row(t);
        }
    }
}

/// Resolves only `compactIds` (`ids` table) in-place, skipping `compactShell` JSON-DOM default
/// insertions when the caller immediately deserializes and runs `ShellSnapshot::normalize_compact`.
pub fn expand_shell_wire_ids_only(val: &mut Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    let ids: Option<Vec<String>> = obj.remove("ids").and_then(|v| {
        v.as_array().map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
    });
    if let Some(ref table) = ids {
        if let Some(snapshot) = obj.get_mut("snapshot") {
            expand_snapshot_ids(snapshot, table);
        }
        if let Some(thread) = obj.get_mut("thread") {
            expand_thread_ids(thread, table);
        }
        if let Some(project) = obj.get_mut("project") {
            expand_project_ids(project, table);
        }
        expand_snapshot_ids(val, table);
    }
}

/// Expands `compactIds` (`ids` table) and `compactShell` omitted defaults in-place for both
/// HTTP shell snapshots and WebSocket shell stream items (`snapshot`, `thread.updated`,
/// `project.updated`). Safe to call on already-expanded payloads.
pub fn expand_shell_wire_value(val: &mut Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    let ids: Option<Vec<String>> = obj.remove("ids").and_then(|v| {
        v.as_array().map(|arr| {
            arr.iter()
                .map(|entry| entry.as_str().unwrap_or_default().to_owned())
                .collect()
        })
    });
    let compact = obj
        .remove("compactShell")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_owned);

    match kind.as_deref() {
        Some("snapshot") => {
            if let Some(snap) = obj.get_mut("snapshot") {
                if let Some(ref table) = ids {
                    expand_snapshot_ids(snap, table);
                }
                if compact {
                    expand_compact_snapshot_container(snap);
                }
            }
        }
        Some("thread.updated") => {
            if let Some(thread) = obj.get_mut("thread") {
                if let Some(ref table) = ids {
                    expand_thread_ids(thread, table);
                }
                if compact {
                    expand_compact_thread_row(thread);
                }
            }
        }
        Some("project.updated") => {
            if let Some(project) = obj.get_mut("project") {
                if let Some(ref table) = ids {
                    expand_project_ids(project, table);
                }
                if compact {
                    expand_compact_project_row(project);
                }
            }
        }
        _ => {
            // Top-level HTTP snapshot container (`projects`, `threads`, `archivedThreads`).
            if let Some(ref table) = ids {
                expand_snapshot_ids(val, table);
            }
            if compact {
                expand_compact_snapshot_container(val);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_digest_matches_t3code_golden_vectors() {
        assert_eq!(
            canonical_json_digest(&json!({ "b": 1, "a": "hello" })),
            "4bf04e870d062aa7"
        );
        assert_eq!(
            canonical_json_digest(&json!({
                "providers": [{ "instanceId": "codex", "models": [{ "slug": "gpt-5" }] }],
                "cwd": "/tmp/🚀"
            })),
            "c798fe893392514e"
        );
        assert_eq!(
            canonical_json_digest(&json!({ "z": null, "a": [true, false, 0, -42, "a\"b\\c"] })),
            "bd0bf80346fb4347"
        );
    }

    #[test]
    fn server_config_snapshot_digest_ignores_transient_and_check_stamps() {
        let a = json!({
            "cwd": "/repo",
            "serverTime": "2026-12-20T00:00:00.000Z",
            "hostPressure": { "memory": "severe" },
            "providers": [{
                "instanceId": "codex",
                "checkedAt": "2026-12-20T00:00:00.000Z",
                "catalogDigest": "cat-1",
                "slashCommands": [{ "name": "plan" }],
                "skills": [{ "name": "rust" }],
                "usageLimits": { "checkedAt": "2026-12-20T00:00:00.000Z", "windows": [] },
                "models": [{ "slug": "gpt-5" }]
            }],
            "settings": { "theme": "dark" }
        });
        let b = json!({
            "cwd": "/repo",
            "serverTime": "2026-12-20T01:23:45.678Z",
            "providers": [{
                "instanceId": "codex",
                "checkedAt": "2026-12-20T01:23:45.678Z",
                "catalogDigest": "cat-1",
                "usageLimits": { "checkedAt": "2026-12-20T01:23:45.678Z", "windows": [] },
                "models": [{ "slug": "gpt-5" }]
            }],
            "settings": { "theme": "dark" }
        });
        assert_eq!(
            server_config_snapshot_digest(&a),
            server_config_snapshot_digest(&b)
        );
    }

    #[test]
    fn compact_server_config_and_deltas_expand_cleanly() {
        let compact = json!({
            "cwd": "/repo",
            "modelCapabilityProfiles": {
                "p0": [{ "id": "effort", "label": "Effort", "type": "enum", "options": [] }]
            },
            "providers": [{
                "instanceId": "codex",
                "models": [{
                    "slug": "gpt-5",
                    "name": "GPT-5",
                    "capabilities": { "optionProfileId": "p0" }
                }],
                "slashCommands": [{ "name": "fork" }],
                "skills": []
            }]
        });
        let expanded = expand_compact_server_config(&compact);
        assert!(expanded.get("modelCapabilityProfiles").is_none());
        let desc = &expanded["providers"][0]["models"][0]["capabilities"]["optionDescriptors"];
        assert_eq!(desc[0]["id"], "effort");

        let prev = expanded["providers"].as_array().unwrap();
        let deltas = vec![json!({
            "instanceId": "codex",
            "status": "ready"
        })];
        let rebuilt = apply_server_provider_deltas_json(prev, &deltas, None).unwrap();
        assert_eq!(rebuilt[0]["models"][0]["slug"], "gpt-5");
        assert_eq!(rebuilt[0]["slashCommands"][0]["name"], "fork");
        assert_eq!(rebuilt[0]["status"], "ready");

        // Missing baseline must return None so caller falls back to full subscription.
        let orphan = vec![json!({ "instanceId": "unknown-provider", "status": "ready" })];
        assert!(apply_server_provider_deltas_json(prev, &orphan, None).is_none());
    }

    #[test]
    fn snapshot_unchanged_rebuilds_from_cached_config() {
        let cached = json!({
            "cwd": "/repo",
            "providers": [{
                "instanceId": "codex",
                "checkedAt": "2026-12-20T00:00:00Z",
                "usageLimits": { "checkedAt": "2026-12-20T00:00:00Z", "windows": [] },
                "models": []
            }]
        });
        let event = json!({
            "version": 1,
            "type": "snapshotUnchanged",
            "serverTime": "2026-12-20T02:00:00Z",
            "providerCheckStamps": [{
                "instanceId": "codex",
                "checkedAt": "2026-12-20T02:00:00Z",
                "usageLimitsCheckedAt": "2026-12-20T02:00:00Z"
            }]
        });
        let rebuilt = expand_snapshot_unchanged_config_json(&cached, &event).unwrap();
        assert_eq!(rebuilt["serverTime"], "2026-12-20T02:00:00Z");
        assert_eq!(rebuilt["providers"][0]["checkedAt"], "2026-12-20T02:00:00Z");
        assert_eq!(
            rebuilt["providers"][0]["usageLimits"]["checkedAt"],
            "2026-12-20T02:00:00Z"
        );
    }

    #[test]
    fn shell_wire_expansion_resolves_interned_ids_and_defaults() {
        let mut payload = json!({
            "compactShell": true,
            "ids": ["proj-1", "/repo", "codex", "gpt-5", "thr-root"],
            "snapshotSequence": 42,
            "projects": [{
                "id": 0,
                "title": "Demo",
                "workspaceRoot": 1,
                "createdAt": "2026-12-20T00:00:00Z"
            }],
            "threads": [{
                "id": 4,
                "projectId": 0,
                "title": "Work",
                "modelSelection": { "instanceId": 2, "model": 3 },
                "createdAt": "2026-12-20T00:00:00Z",
                "lineage": { "rootThreadId": 4 }
            }]
        });
        expand_shell_wire_value(&mut payload);
        assert_eq!(payload["projects"][0]["id"], "proj-1");
        assert_eq!(payload["projects"][0]["workspaceRoot"], "/repo");
        assert_eq!(payload["projects"][0]["updatedAt"], "2026-12-20T00:00:00Z");
        assert_eq!(payload["threads"][0]["id"], "thr-root");
        assert_eq!(payload["threads"][0]["projectId"], "proj-1");
        assert_eq!(payload["threads"][0]["modelSelection"]["instanceId"], "codex");
        assert_eq!(payload["threads"][0]["modelSelection"]["model"], "gpt-5");
        assert_eq!(payload["threads"][0]["status"], "idle");
        assert_eq!(payload["threads"][0]["runtimeMode"], "full-access");
        assert_eq!(payload["threads"][0]["updatedAt"], "2026-12-20T00:00:00Z");
    }

    #[test]
    fn socket_frame_assembler_reassembles_split_frames() {
        let mut asm = SocketFrameAssembler::default();
        assert_eq!(asm.push_frame("{\"_tag\":\"Pong\"}").as_deref(), Some("{\"_tag\":\"Pong\"}"));
        assert!(asm.push_frame(&format!("{SOCKET_FRAME_PART_PREFIX}{{\"a\":")).is_none());
        assert!(asm.push_frame(&format!("{SOCKET_FRAME_PART_PREFIX}\"hello")).is_none());
        assert_eq!(asm.push_frame("\"}").as_deref(), Some("{\"a\":\"hello\"}"));
    }
}

#![forbid(unsafe_code)]

//! Host overload / resource pressure, event-loop stall (host freeze), live host resource
//! snapshots, and dismissal persistence contracts matching upstream T3 Code
//! (`packages/contracts/src/resourceTelemetry.ts`, `packages/contracts/src/server.ts`,
//! `packages/client-runtime/src/hostPressureDismissals.ts`,
//! `packages/client-runtime/src/connection/hostFreeze.ts`,
//! `packages/client-runtime/src/hostStorage.ts`).

use std::hash::{Hash, Hasher};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Most actionable first: memory and disk failures end turns, CPU/IO overload only slows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostPressureKind {
    Memory,
    Disk,
    Cpu,
    Io,
}

pub const HOST_PRESSURE_KINDS: [HostPressureKind; 4] = [
    HostPressureKind::Memory,
    HostPressureKind::Disk,
    HostPressureKind::Cpu,
    HostPressureKind::Io,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostPressureRanking {
    Memory,
    Cpu,
}

pub fn host_pressure_rank(level: &str) -> u8 {
    match level {
        "severe" => 2,
        "elevated" => 1,
        _ => 0,
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostPressureAgent {
    /// `None` for a process several threads share, such as a Codex app-server.
    #[serde(default)]
    pub thread_id: Option<String>,
    /// What launched it, such as `claude` or `codex`.
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub memory_bytes: u64,
    /// CPU cores in use, coarsely rounded; `None` until two samples exist.
    #[serde(default)]
    pub cpu_cores: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct HostPressureSevereSince {
    #[serde(default)]
    pub memory: Option<u64>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub cpu: Option<u64>,
    #[serde(default)]
    pub io: Option<u64>,
}

impl HostPressureSevereSince {
    pub fn for_kind(&self, kind: HostPressureKind) -> Option<u64> {
        match kind {
            HostPressureKind::Memory => self.memory,
            HostPressureKind::Disk => self.disk,
            HostPressureKind::Cpu => self.cpu,
            HostPressureKind::Io => self.io,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct MacOsMemoryPressure {
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub agent_bytes: Option<u64>,
}

/// Wire tri-state for `HostPressure.macOSMemory`:
/// - `Absent`: key omitted (non-macOS host or calm).
/// - `Suppressed`: explicit JSON `null` (macOS reports pressure, but T3 is below alert threshold
///   or cannot be measured, so memory warnings are suppressed).
/// - `Active`: macOS warns before critical pressure can suspend the whole app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum MacOsMemoryState {
    #[default]
    Absent,
    Suppressed,
    Active(MacOsMemoryPressure),
}

impl MacOsMemoryState {
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    pub fn is_suppressed(&self) -> bool {
        matches!(self, Self::Suppressed)
    }

    pub fn active(&self) -> Option<&MacOsMemoryPressure> {
        match self {
            Self::Active(m) => Some(m),
            _ => None,
        }
    }
}

impl Serialize for MacOsMemoryState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Absent | Self::Suppressed => serializer.serialize_none(),
            Self::Active(m) => m.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for MacOsMemoryState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<MacOsMemoryPressure>::deserialize(deserializer)? {
            Some(m) => Ok(Self::Active(m)),
            None => Ok(Self::Suppressed),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostPressure {
    #[serde(default)]
    pub memory: String,
    #[serde(default)]
    pub cpu: String,
    #[serde(default)]
    pub io: String,
    #[serde(default)]
    pub disk: String,
    #[serde(default)]
    pub disk_free_bytes: Option<u64>,
    #[serde(default)]
    pub heaviest_agents: Vec<HostPressureAgent>,
    #[serde(
        default,
        rename = "macOSMemory",
        skip_serializing_if = "MacOsMemoryState::is_absent"
    )]
    pub mac_os_memory: MacOsMemoryState,
    #[serde(default)]
    pub severe_since: Option<HostPressureSevereSince>,
}

impl HostPressure {
    pub fn level_for(&self, kind: HostPressureKind) -> &str {
        match kind {
            HostPressureKind::Memory => self.memory.as_str(),
            HostPressureKind::Disk => self.disk.as_str(),
            HostPressureKind::Cpu => self.cpu.as_str(),
            HostPressureKind::Io => self.io.as_str(),
        }
    }

    pub fn worst_level(&self) -> &str {
        let levels = [
            self.memory.as_str(),
            self.cpu.as_str(),
            self.io.as_str(),
            self.disk.as_str(),
        ];
        if levels.contains(&"severe") {
            "severe"
        } else if levels.contains(&"elevated") {
            "elevated"
        } else {
            "none"
        }
    }

    pub fn is_elevated_or_severe(&self) -> bool {
        self.worst_level() != "none"
    }

    pub fn is_calm(&self) -> bool {
        self.worst_level() == "none"
    }

    /// Most actionable first: memory and disk failures end turns, overload only slows them.
    pub fn severe_kinds(&self) -> Vec<HostPressureKind> {
        HOST_PRESSURE_KINDS
            .into_iter()
            .filter(|&kind| self.level_for(kind) == "severe")
            .collect()
    }

    /// macOS warns before critical pressure can suspend the whole app, and suppresses memory
    /// warnings when `macOSMemory` is explicitly `null`.
    pub fn warning_kinds(&self) -> Vec<HostPressureKind> {
        let mut severe = self.severe_kinds();
        if self.mac_os_memory.is_suppressed() {
            severe.retain(|&kind| kind != HostPressureKind::Memory);
            return severe;
        }
        if self.mac_os_memory.active().is_some()
            && self.memory == "elevated"
            && !severe.contains(&HostPressureKind::Memory)
        {
            severe.insert(0, HostPressureKind::Memory);
        }
        severe
    }

    /// macOS only measures agent memory. Linux ranks by the higher pressure, memory on a tie.
    pub fn ranking(&self) -> HostPressureRanking {
        if self.mac_os_memory.active().is_some() {
            return HostPressureRanking::Memory;
        }
        if host_pressure_rank(&self.cpu) > host_pressure_rank(&self.memory) {
            HostPressureRanking::Cpu
        } else {
            HostPressureRanking::Memory
        }
    }

    /// The thread's agent when it is among the heaviest during a warning.
    pub fn culprit_for_thread(&self, thread_id: &str) -> Option<&HostPressureAgent> {
        if self.mac_os_memory.active().is_none()
            && self.memory != "severe"
            && self.cpu != "severe"
        {
            return None;
        }
        self.heaviest_agents
            .iter()
            .find(|agent| agent.thread_id.as_deref() == Some(thread_id))
    }

    /// Start timestamp (server epoch ms) of the current pressure episode for `kind`.
    pub fn episode_of(&self, kind: HostPressureKind) -> Option<u64> {
        if kind == HostPressureKind::Memory
            && let Some(mac) = self.mac_os_memory.active()
        {
            return Some(mac.since);
        }
        self.severe_since
            .as_ref()
            .and_then(|since| since.for_kind(kind))
    }

    pub fn hash_for_memo<H: Hasher>(&self, h: &mut H) {
        self.memory.hash(h);
        self.cpu.hash(h);
        self.io.hash(h);
        self.disk.hash(h);
        self.disk_free_bytes.hash(h);
        self.mac_os_memory.hash(h);
        self.severe_since.hash(h);
        self.heaviest_agents.len().hash(h);
        for agent in &self.heaviest_agents {
            agent.thread_id.hash(h);
            agent.agent.hash(h);
            agent.memory_bytes.hash(h);
            agent.cpu_cores.map(f64::to_bits).hash(h);
        }
    }
}

/// A stretch where the server's event loop could not run, so it answered nothing and clients may
/// have dropped the connection.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerEventLoopStall {
    #[serde(default)]
    pub detected_at: String,
    #[serde(default)]
    pub duration_ms: u64,
    /// One-minute load average when the stall was seen. Absent on Windows, which has none.
    #[serde(default)]
    pub load_average: Option<f64>,
    #[serde(default)]
    pub cpu_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostFreezeNotice {
    pub title: String,
    pub description: String,
}

/// Says why a host stopped answering, from the recent stall it reports on connect.
pub fn host_freeze_notice(host_label: &str, stall: &ServerEventLoopStall) -> HostFreezeNotice {
    let seconds = ((stall.duration_ms as f64) / 1000.0).round().max(0.0) as u64;
    let title = format!("{host_label} froze for {seconds}s");
    let description = match stall.load_average {
        Some(load_avg) if load_avg > f64::from(stall.cpu_count) => {
            let load = load_avg.round() as i64;
            let unit = if stall.cpu_count == 1 { "core" } else { "cores" };
            format!("Its CPU is overloaded (load {load} on {} {unit}).", stall.cpu_count)
        }
        _ => format!("T3 Code on {host_label} was too busy to answer."),
    };
    HostFreezeNotice { title, description }
}

/// One mounted local storage volume reported by `server.getHostResources`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostDiskSnapshot {
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub free_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub is_t3_storage: Option<bool>,
    #[serde(default)]
    pub is_wsl_drive: Option<bool>,
}

/// Live CPU, memory, and disk snapshot from `server.getHostResources`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostResourcesSnapshot {
    #[serde(default)]
    pub sampled_at: u64,
    #[serde(default)]
    pub cpu_utilization: Option<f64>,
    #[serde(default)]
    pub cpu_count: u32,
    #[serde(default)]
    pub available_memory_bytes: u64,
    #[serde(default)]
    pub total_memory_bytes: u64,
    #[serde(default)]
    pub disk_free_bytes: Option<u64>,
    #[serde(default)]
    pub disk_total_bytes: Option<u64>,
    #[serde(default)]
    pub disks: Option<Vec<HostDiskSnapshot>>,
}

impl HostResourcesSnapshot {
    pub fn hash_for_memo<H: Hasher>(&self, h: &mut H) {
        self.sampled_at.hash(h);
        self.cpu_utilization.map(f64::to_bits).hash(h);
        self.cpu_count.hash(h);
        self.available_memory_bytes.hash(h);
        self.total_memory_bytes.hash(h);
        self.disk_free_bytes.hash(h);
        self.disk_total_bytes.hash(h);
        if let Some(disks) = self.disks.as_ref() {
            (1u8, disks.len()).hash(h);
            for d in disks {
                (
                    d.mount.as_str(),
                    d.label.as_deref(),
                    d.free_bytes,
                    d.total_bytes,
                    d.is_t3_storage,
                    d.is_wsl_drive,
                )
                    .hash(h);
            }
        } else {
            0u8.hash(h);
        }
    }
}

pub fn percent_of(fraction: f64) -> u32 {
    if !fraction.is_finite() {
        return 0;
    }
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
}

fn percent_used(used: u64, total: u64) -> u32 {
    if total > 0 {
        percent_of(used as f64 / total as f64)
    } else {
        0
    }
}

fn format_host_disk_name(disk: &HostDiskSnapshot) -> String {
    let bytes = disk.mount.as_bytes();
    let is_win_drive = (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (bytes.len() == 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\');
    if is_win_drive {
        let drive = format!("{}:", (bytes[0] as char).to_ascii_uppercase());
        return match disk.label.as_deref().filter(|s| !s.is_empty()) {
            Some(label) => format!("{label} ({drive})"),
            None => drive,
        };
    }
    disk.label
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&disk.mount)
        .to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskUsageSummary {
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub used_percent: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostDiskEntry {
    pub mount: String,
    pub display_name: String,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub used_percent: u32,
    pub is_t3_storage: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostStorageSource {
    T3,
    Disks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostStorageSummary {
    pub primary: DiskUsageSummary,
    pub primary_source: HostStorageSource,
    pub disks: Vec<HostDiskEntry>,
    pub combined: Option<DiskUsageSummary>,
}

/// Summarizes mounted disk volumes and T3 storage free/used capacity
/// (matches `packages/client-runtime/src/hostStorage.ts`).
pub fn summarize_host_storage(snapshot: &HostResourcesSnapshot) -> Option<HostStorageSummary> {
    let mut disks = Vec::new();
    let mut wsl_drive_count = 0usize;
    let mut total_all_bytes = 0u64;
    let mut free_all_bytes = 0u64;
    for entry in snapshot.disks.as_deref().unwrap_or(&[]) {
        if entry.total_bytes == 0 {
            continue;
        }
        if entry.is_wsl_drive == Some(true) {
            wsl_drive_count += 1;
        }
        let free_bytes = entry.free_bytes.min(entry.total_bytes);
        let used_bytes = entry.total_bytes - free_bytes;
        total_all_bytes = total_all_bytes.saturating_add(entry.total_bytes);
        free_all_bytes = free_all_bytes.saturating_add(free_bytes);
        disks.push(HostDiskEntry {
            mount: entry.mount.clone(),
            display_name: format_host_disk_name(entry),
            free_bytes,
            used_bytes,
            total_bytes: entry.total_bytes,
            used_percent: percent_used(used_bytes, entry.total_bytes),
            is_t3_storage: entry.is_t3_storage == Some(true),
        });
    }
    let used_all_bytes = total_all_bytes.saturating_sub(free_all_bytes);
    let mixed = wsl_drive_count > 0 && wsl_drive_count < disks.len();
    let combined = (!mixed && total_all_bytes > 0).then(|| DiskUsageSummary {
        free_bytes: free_all_bytes,
        used_bytes: used_all_bytes,
        total_bytes: total_all_bytes,
        used_percent: percent_used(used_all_bytes, total_all_bytes),
    });

    if let (Some(disk_free), Some(disk_total)) = (snapshot.disk_free_bytes, snapshot.disk_total_bytes)
        && disk_total > 0
    {
        let primary_free = disk_free.min(disk_total);
        let primary_used = disk_total - primary_free;
        return Some(HostStorageSummary {
            primary: DiskUsageSummary {
                free_bytes: primary_free,
                used_bytes: primary_used,
                total_bytes: disk_total,
                used_percent: percent_used(primary_used, disk_total),
            },
            primary_source: HostStorageSource::T3,
            disks,
            combined,
        });
    }

    if !disks.is_empty() && total_all_bytes > 0 {
        let primary = combined.clone().unwrap_or_else(|| DiskUsageSummary {
            free_bytes: disks[0].free_bytes,
            used_bytes: disks[0].used_bytes,
            total_bytes: disks[0].total_bytes,
            used_percent: disks[0].used_percent,
        });
        return Some(HostStorageSummary {
            primary,
            primary_source: HostStorageSource::Disks,
            disks,
            combined,
        });
    }

    None
}

/// Formats bytes matching `apps/web/src/lib/formatBytes.ts`.
pub fn format_bytes_iec(bytes: u64) -> String {
    if bytes < 1_024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    fn round_scaled(value: f64) -> (f64, usize) {
        let two = (value * 100.0).round() / 100.0;
        if two < 10.0 {
            return (two, 2);
        }
        let one = (value * 10.0).round() / 10.0;
        if one < 100.0 {
            return (one, 1);
        }
        (value.round(), 0)
    }
    let mut next = bytes as f64 / 1_024.0;
    let mut unit_idx = 0usize;
    let (mut rounded, mut digits) = round_scaled(next);
    while rounded >= 1_024.0 && unit_idx < UNITS.len() - 1 {
        next /= 1_024.0;
        unit_idx += 1;
        let scaled = round_scaled(next);
        rounded = scaled.0;
        digits = scaled.1;
    }
    format!("{rounded:.digits$} {}", UNITS[unit_idx])
}

/// Formats CPU core counts like JS `plural({ count }, { one: "N core", other: "N cores" })`.
pub fn format_cpu_cores(cores: f64) -> String {
    let clean = if (cores - cores.round()).abs() < 1e-6 {
        format!("{}", cores.round() as i64)
    } else {
        let s = format!("{cores:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let unit = if (cores - 1.0).abs() < 1e-6 {
        "core"
    } else {
        "cores"
    };
    format!("{clean} {unit}")
}

/// Memory or cores, whichever the server ranked agents by.
pub fn format_agent_usage(agent: &HostPressureAgent, ranking: HostPressureRanking) -> String {
    match (ranking, agent.cpu_cores) {
        (HostPressureRanking::Cpu, Some(cores)) => format_cpu_cores(cores),
        _ => format_bytes_iec(agent.memory_bytes),
    }
}

pub fn host_pressure_title(kind: HostPressureKind, machine_name: Option<&str>) -> String {
    match (kind, machine_name) {
        (HostPressureKind::Memory, None) => "Low on memory".to_owned(),
        (HostPressureKind::Memory, Some(name)) => format!("{name} is low on memory"),
        (HostPressureKind::Disk, None) => "Almost out of disk space".to_owned(),
        (HostPressureKind::Disk, Some(name)) => format!("{name} is almost out of disk space"),
        (HostPressureKind::Io, None) => "Disk I/O waits".to_owned(),
        (HostPressureKind::Io, Some(name)) => format!("Disk I/O waits on {name}"),
        (HostPressureKind::Cpu, None) => "Machine overloaded".to_owned(),
        (HostPressureKind::Cpu, Some(name)) => format!("{name} is overloaded"),
    }
}

pub fn host_pressure_summary(primary_kinds: &[HostPressureKind]) -> String {
    let count = primary_kinds.len();
    let Some(&first) = primary_kinds.first() else {
        return String::new();
    };
    if primary_kinds.iter().any(|&k| k != first) {
        return format!("{count} machines need attention");
    }
    match first {
        HostPressureKind::Memory => format!("{count} machines are low on memory"),
        HostPressureKind::Disk => format!("{count} machines are almost out of disk space"),
        HostPressureKind::Io => format!("{count} machines have disk I/O waits"),
        HostPressureKind::Cpu => format!("{count} machines are overloaded"),
    }
}

pub fn macos_memory_message(memory: &MacOsMemoryPressure) -> String {
    match memory.agent_bytes {
        None => "macOS can include local agents and their tools in T3 Code’s memory total."
            .to_owned(),
        Some(bytes) => format!(
            "Local agents and their tools use about {}. macOS can include this in T3 Code’s memory total.",
            format_bytes_iec(bytes)
        ),
    }
}

pub fn host_pressure_explanation(
    kind: HostPressureKind,
    pressure: Option<&HostPressure>,
) -> String {
    match kind {
        HostPressureKind::Memory => {
            if let Some(mac) = pressure.and_then(|p| p.mac_os_memory.active()) {
                return macos_memory_message(mac);
            }
            "Agents keep waiting while the system frees up memory, so they may stop responding. Stopping the largest agent helps the rest."
                .to_owned()
        }
        HostPressureKind::Disk => match pressure.and_then(|p| p.disk_free_bytes) {
            None => {
                "Agents fail once the disk is full. Remove worktrees you no longer need.".to_owned()
            }
            Some(free) => format!(
                "{} left where T3 Code keeps its data and worktrees. Agents fail once it is full. Remove worktrees you no longer need.",
                format_bytes_iec(free)
            ),
        },
        HostPressureKind::Cpu => "Some tasks are waiting for a free CPU.".to_owned(),
        HostPressureKind::Io => "Some tasks are waiting for disk reads or writes.".to_owned(),
    }
}

pub fn culprit_thread_note(agent: &HostPressureAgent, ranking: HostPressureRanking) -> String {
    let usage = format_agent_usage(agent, ranking);
    match ranking {
        HostPressureRanking::Memory => {
            format!("Using {usage} while this machine is low on memory. Stopping it helps the rest.")
        }
        HostPressureRanking::Cpu => {
            format!("Using {usage} while this machine is overloaded. Stopping it helps the rest.")
        }
    }
}

/// One machine's warning of one kind, hidden on this device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostPressureDismissal {
    pub environment_id: String,
    pub kind: HostPressureKind,
    /// The episode's start time (server epoch ms); `None` from a server that does not send it.
    #[serde(default)]
    pub since: Option<u64>,
    /// When it may show again, in epoch ms; `None` hides it until the episode ends.
    #[serde(default)]
    pub until: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPressureHide {
    UntilClear,
    Hour,
    Tomorrow,
}

const HOUR_MS: u64 = 60 * 60 * 1000;

/// Warning kinds not hidden. A timed hide lasts until its time; "until it clears" covers one
/// episode, so the problem returning, or a gap nobody watched, shows it again.
pub fn shown_host_pressure_kinds(
    dismissals: &[HostPressureDismissal],
    environment_id: &str,
    pressure: &HostPressure,
    now_ms: u64,
) -> Vec<HostPressureKind> {
    pressure
        .warning_kinds()
        .into_iter()
        .filter(|&kind| {
            !dismissals.iter().any(|d| {
                d.environment_id == environment_id
                    && d.kind == kind
                    && match d.until {
                        None => d.since == pressure.episode_of(kind),
                        Some(until) => now_ms < until,
                    }
            })
        })
        .collect()
}

/// Without episode times the end of a problem is unknowable, so only timed hides are offered.
pub fn can_hide_host_pressure_until_clear<'a>(
    pressures: impl IntoIterator<Item = &'a HostPressure>,
) -> bool {
    pressures
        .into_iter()
        .all(|p| p.severe_since.is_some() || p.mac_os_memory.active().is_some())
}

/// 9:00 the next local day in `tz`, preserving the calendar day across DST transitions.
pub fn tomorrow_morning_ms_in_tz(now_ms: u64, tz: &jiff::tz::TimeZone) -> u64 {
    let ts = jiff::Timestamp::from_millisecond(now_ms as i64)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let local = ts.to_zoned(tz.clone());
    if let Ok(tomorrow) = local.date().tomorrow()
        && let Ok(nine_am) = tomorrow.at(9, 0, 0, 0).to_zoned(tz.clone())
    {
        return nine_am.timestamp().as_millisecond().max(0) as u64;
    }
    now_ms.saturating_add(24 * HOUR_MS)
}

/// 9:00 the next local calendar day, the default "Tomorrow" snooze.
pub fn tomorrow_morning_ms(now_ms: u64) -> u64 {
    tomorrow_morning_ms_in_tz(now_ms, &jiff::tz::TimeZone::system())
}

/// Hides the displayed kinds on each target, dropping hides that have expired.
pub fn hide_host_pressure(
    dismissals: &[HostPressureDismissal],
    targets: &[(&str, &HostPressure, &[HostPressureKind])],
    hide: HostPressureHide,
    now_ms: u64,
) -> Vec<HostPressureDismissal> {
    hide_host_pressure_in_tz(dismissals, targets, hide, now_ms, &jiff::tz::TimeZone::system())
}

pub fn hide_host_pressure_in_tz(
    dismissals: &[HostPressureDismissal],
    targets: &[(&str, &HostPressure, &[HostPressureKind])],
    hide: HostPressureHide,
    now_ms: u64,
    tz: &jiff::tz::TimeZone,
) -> Vec<HostPressureDismissal> {
    let mut added = Vec::new();
    for &(env_id, pressure, kinds) in targets {
        for &kind in kinds {
            let since = pressure.episode_of(kind);
            let until = match hide {
                HostPressureHide::Tomorrow => Some(tomorrow_morning_ms_in_tz(now_ms, tz)),
                HostPressureHide::Hour => Some(now_ms.saturating_add(HOUR_MS)),
                HostPressureHide::UntilClear => {
                    if since.is_none() {
                        Some(now_ms.saturating_add(HOUR_MS))
                    } else {
                        None
                    }
                }
            };
            added.push(HostPressureDismissal {
                environment_id: env_id.to_owned(),
                kind,
                since,
                until,
            });
        }
    }
    let mut out: Vec<HostPressureDismissal> = dismissals
        .iter()
        .filter(|existing| {
            let replaced = added.iter().any(|next| {
                next.environment_id == existing.environment_id && next.kind == existing.kind
            });
            let active = existing.until.is_none_or(|until| now_ms < until);
            !replaced && active
        })
        .cloned()
        .collect();
    out.extend(added);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn macos_memory_tri_state_deserializes_absent_null_and_object() {
        let absent: HostPressure = serde_json::from_value(json!({
            "memory": "severe",
            "cpu": "none",
            "io": "none",
            "disk": "none",
            "diskFreeBytes": null,
            "heaviestAgents": []
        }))
        .unwrap();
        assert_eq!(absent.mac_os_memory, MacOsMemoryState::Absent);
        assert_eq!(absent.warning_kinds(), vec![HostPressureKind::Memory]);

        let suppressed: HostPressure = serde_json::from_value(json!({
            "memory": "severe",
            "cpu": "severe",
            "io": "none",
            "disk": "none",
            "diskFreeBytes": null,
            "heaviestAgents": [],
            "macOSMemory": null
        }))
        .unwrap();
        assert_eq!(suppressed.mac_os_memory, MacOsMemoryState::Suppressed);
        assert_eq!(suppressed.warning_kinds(), vec![HostPressureKind::Cpu]);

        let active: HostPressure = serde_json::from_value(json!({
            "memory": "elevated",
            "cpu": "none",
            "io": "none",
            "disk": "none",
            "diskFreeBytes": null,
            "heaviestAgents": [
                { "threadId": "thr-1", "agent": "claude", "memoryBytes": 4_294_967_296u64, "cpuCores": null }
            ],
            "macOSMemory": { "since": 12_345, "agentBytes": 5_368_709_120u64 }
        }))
        .unwrap();
        assert_eq!(
            active.mac_os_memory,
            MacOsMemoryState::Active(MacOsMemoryPressure {
                since: 12_345,
                agent_bytes: Some(5_368_709_120),
            })
        );
        assert_eq!(active.warning_kinds(), vec![HostPressureKind::Memory]);
        assert_eq!(active.ranking(), HostPressureRanking::Memory);
        assert_eq!(active.episode_of(HostPressureKind::Memory), Some(12_345));
        assert!(active.culprit_for_thread("thr-1").is_some());
        assert_eq!(
            host_pressure_explanation(HostPressureKind::Memory, Some(&active)),
            "Local agents and their tools use about 5.00 GB. macOS can include this in T3 Code’s memory total."
        );
    }

    #[test]
    fn dismissals_cover_episodes_timed_hides_and_nuuk_dst_gap() {
        let overloaded = HostPressure {
            cpu: "severe".to_owned(),
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(1_000),
                ..Default::default()
            }),
            ..Default::default()
        };
        let kinds = overloaded.warning_kinds();
        let hidden = hide_host_pressure(&[], &[("studio", &overloaded, &kinds)], HostPressureHide::UntilClear, 5_000);
        assert!(shown_host_pressure_kinds(&hidden, "studio", &overloaded, 5_000 + 48 * HOUR_MS).is_empty());

        let returned = HostPressure {
            cpu: "severe".to_owned(),
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(90_000),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            shown_host_pressure_kinds(&hidden, "studio", &returned, 100_000),
            vec![HostPressureKind::Cpu]
        );

        let hour_hidden = hide_host_pressure(&[], &[("studio", &overloaded, &kinds)], HostPressureHide::Hour, 5_000);
        assert!(shown_host_pressure_kinds(&hour_hidden, "studio", &overloaded, 5_000 + HOUR_MS - 1).is_empty());
        assert_eq!(
            shown_host_pressure_kinds(&hour_hidden, "studio", &overloaded, 5_000 + HOUR_MS),
            vec![HostPressureKind::Cpu]
        );

        // Keeps Tomorrow on the next calendar day across America/Nuuk spring DST transition.
        let nuuk = jiff::tz::TimeZone::get("America/Nuuk").unwrap();
        let late_friday = jiff::civil::date(2026, 3, 27)
            .at(23, 30, 0, 0)
            .to_zoned(nuuk.clone())
            .unwrap()
            .timestamp()
            .as_millisecond() as u64;
        let saturday_morning = jiff::civil::date(2026, 3, 28)
            .at(9, 0, 0, 0)
            .to_zoned(nuuk.clone())
            .unwrap()
            .timestamp()
            .as_millisecond() as u64;
        let tomorrow_hidden = hide_host_pressure_in_tz(
            &[],
            &[("studio", &overloaded, &kinds)],
            HostPressureHide::Tomorrow,
            late_friday,
            &nuuk,
        );
        assert!(shown_host_pressure_kinds(&tomorrow_hidden, "studio", &overloaded, saturday_morning - 1).is_empty());
        assert_eq!(
            shown_host_pressure_kinds(&tomorrow_hidden, "studio", &overloaded, saturday_morning),
            vec![HostPressureKind::Cpu]
        );

        // Keeps showing a different problem on the same machine.
        let also_full = HostPressure {
            cpu: "severe".to_owned(),
            disk: "severe".to_owned(),
            severe_since: Some(HostPressureSevereSince {
                cpu: Some(1_000),
                disk: Some(6_000),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            shown_host_pressure_kinds(&hidden, "studio", &also_full, 7_000),
            vec![HostPressureKind::Disk]
        );
    }

    #[test]
    fn host_freeze_notice_formats_cpu_overload_and_generic_busy() {
        let overloaded = ServerEventLoopStall {
            detected_at: "2026-06-01T12:04:00.000Z".to_owned(),
            duration_ms: 4_600,
            load_average: Some(18.4),
            cpu_count: 8,
        };
        let notice = host_freeze_notice("Studio", &overloaded);
        assert_eq!(notice.title, "Studio froze for 5s");
        assert_eq!(notice.description, "Its CPU is overloaded (load 18 on 8 cores).");

        let single_core = ServerEventLoopStall {
            detected_at: "2026-06-01T12:05:00.000Z".to_owned(),
            duration_ms: 2_200,
            load_average: Some(3.2),
            cpu_count: 1,
        };
        assert_eq!(
            host_freeze_notice("Tiny", &single_core).description,
            "Its CPU is overloaded (load 3 on 1 core)."
        );

        let no_load = ServerEventLoopStall {
            detected_at: "2026-06-01T12:06:00.000Z".to_owned(),
            duration_ms: 3_000,
            load_average: None,
            cpu_count: 8,
        };
        assert_eq!(
            host_freeze_notice("WindowsBox", &no_load),
            HostFreezeNotice {
                title: "WindowsBox froze for 3s".to_owned(),
                description: "T3 Code on WindowsBox was too busy to answer.".to_owned(),
            }
        );
    }

    #[test]
    fn format_bytes_iec_matches_upstream_rounding_and_carry() {
        assert_eq!(format_bytes_iec(0), "0 B");
        assert_eq!(format_bytes_iec(1023), "1023 B");
        assert_eq!(format_bytes_iec(1024), "1.00 KB");
        assert_eq!(format_bytes_iec(1_048_166), "1.00 MB"); // 1023.6 KB -> carries up to 1.00 MB
        assert_eq!(format_bytes_iec(6_000_000_000), "5.59 GB");
        assert_eq!(format_bytes_iec(15_500_000_000), "14.4 GB");
        assert_eq!(format_bytes_iec(150_000_000_000), "140 GB");
    }

    #[test]
    fn summarize_host_storage_handles_t3_primary_and_wsl_mix() {
        let snap = HostResourcesSnapshot {
            sampled_at: 100,
            cpu_utilization: Some(0.42),
            cpu_count: 10,
            available_memory_bytes: 8_000_000_000,
            total_memory_bytes: 32_000_000_000,
            disk_free_bytes: Some(100_000_000_000),
            disk_total_bytes: Some(500_000_000_000),
            disks: Some(vec![
                HostDiskSnapshot {
                    mount: "/".to_owned(),
                    label: Some("Macintosh HD".to_owned()),
                    free_bytes: 100_000_000_000,
                    total_bytes: 500_000_000_000,
                    is_t3_storage: Some(true),
                    is_wsl_drive: None,
                },
                HostDiskSnapshot {
                    mount: "C:\\".to_owned(),
                    label: Some("Windows".to_owned()),
                    free_bytes: 50_000_000_000,
                    total_bytes: 250_000_000_000,
                    is_t3_storage: None,
                    is_wsl_drive: Some(true),
                },
            ]),
        };
        let summary = summarize_host_storage(&snap).expect("storage summary");
        assert_eq!(summary.primary_source, HostStorageSource::T3);
        assert_eq!(summary.primary.used_percent, 80);
        assert_eq!(summary.disks[1].display_name, "Windows (C:)");
        assert!(summary.combined.is_none(), "mixed WSL + non-WSL disks omit combined");
    }
}

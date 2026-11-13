//! Mirror of `Sources/ThermoCore/Models.swift`.
//!
//! Encoding rules copied from Swift's synthesized `Codable`:
//! * an `Optional` property is omitted when nil and may be missing on decode;
//! * every non-optional property is **required** on decode, even when Swift gives it a default value
//!   (synthesized `init(from:)` ignores defaults), so the Rust types have no `#[serde(default)]` there;
//! * unknown keys are ignored.

use crate::accounts::AccountRules;
use crate::monitoring::{GpuProcessReading, GpuWindowReading, MemoryBreakdown, TrendPoint};
use crate::readings::{DiskSpace, DisksReply, MinutesReply, ReadingCursor, SamplesReply};
use crate::remote_process::{SignalReply, SignalRequest};
use crate::remote_update::UpdateReply;
use crate::sample_rate::SampleRate;
use crate::util::{base64_decode, has_control, in_range, is_uuid, opt_in, WINDOWS};
use crate::widget::{PowerSnapshot, ProcessWindow};
use crate::WireError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Owner kinds the snapshot validator accepts.
pub const OWNER_KINDS: [&str; 6] = [
    "application",
    "idle",
    "system",
    "interrupt",
    "unattributed",
    "other",
];

/// Swift `HostInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub id: String,
    pub name: String,
    pub model: String,
    pub os: String,
    pub cores: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_cores: Option<i64>,
    pub groups: Vec<CoreGroupInfo>,
    /// "schedulerEvents" or "noSource".
    pub trace_capability: String,
    pub gpu_core_capability: String,
    pub gpu_core_reason: String,
}

impl Default for HostInfo {
    fn default() -> Self {
        HostInfo {
            id: String::new(),
            name: String::new(),
            model: String::new(),
            os: String::new(),
            cores: 0,
            gpu_cores: None,
            groups: vec![],
            trace_capability: "noSource".into(),
            gpu_core_capability: "noSource".into(),
            gpu_core_reason: "Tento ověřený zdroj neposkytuje vytížení jednotlivých GPU jader."
                .into(),
        }
    }
}

/// Swift `CoreGroupInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreGroupInfo {
    pub name: String,
    pub ids: Vec<i64>,
}

/// Swift `OwnerIdentity`: pid, birth (process start, µs since 1970 on the Mac) and kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OwnerIdentity {
    pub pid: i64,
    pub birth: u64,
    pub kind: String,
}

impl OwnerIdentity {
    pub fn new(pid: i64, birth: u64, kind: impl Into<String>) -> Self {
        OwnerIdentity {
            pid,
            birth,
            kind: kind.into(),
        }
    }
    fn selectable(&self) -> bool {
        self.kind == "application" && (0..=i32::MAX as i64).contains(&self.pid)
    }
}

/// Swift `OwnerInfo`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerInfo {
    pub identity: OwnerIdentity,
    pub name: String,
}

impl OwnerInfo {
    /// Swift `init(identity:name:)`: at most 64 characters, control scalars removed. Swift counts
    /// grapheme clusters; this counts Unicode scalars (identical for process names in practice).
    pub fn new(identity: OwnerIdentity, name: &str) -> Self {
        let name: String = name
            .chars()
            .take(64)
            .filter(|c| !crate::util::is_control(*c))
            .collect();
        OwnerInfo { identity, name }
    }
}

/// Swift `OwnerSlice`: index into `owners` and nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerSlice {
    pub owner: i64,
    pub ns: u64,
}

/// Swift `CoreReading`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreReading {
    pub id: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolling: Option<f64>,
    pub sample_coverage: f64,
    pub shares: Vec<OwnerSlice>,
}

/// Swift `ProcessReading`. `live`/`rolling` are in cores (1.0 = one core busy).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessReading {
    pub owner: i64,
    pub live: f64,
    pub rolling: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
}

/// Swift `HistoryReading`: one 10 s column (id = start / 10 s on the continuous clock).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryReading {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
}

/// Swift `MemoryReading`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryReading {
    pub used_bytes: u64,
    pub total_bytes: u64,
}

impl MemoryReading {
    pub fn percent(&self) -> f64 {
        if self.total_bytes > 0 {
            self.used_bytes as f64 / self.total_bytes as f64 * 100.0
        } else {
            0.0
        }
    }
    pub fn validate(&self) -> Result<(), WireError> {
        if self.total_bytes > 0
            && self.total_bytes <= crate::util::PIB
            && self.used_bytes <= self.total_bytes
        {
            Ok(())
        } else {
            Err(WireError::Invalid)
        }
    }
}

/// Swift `SharedSnapshot` (major 1, minor 4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedSnapshot {
    pub major: i64,
    pub minor: i64,
    pub host: HostInfo,
    pub session: String,
    pub sequence: u64,
    pub sample_continuous: f64,
    pub sample_unix: f64,
    pub window_seconds: i64,
    #[serde(rename = "spanNS")]
    pub span_ns: u64,
    #[serde(rename = "traceCoveredNS")]
    pub trace_covered_ns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_end_continuous: Option<f64>,
    pub attribution_included: bool,
    pub trace_available: bool,
    pub owners: Vec<OwnerInfo>,
    pub cores: Vec<CoreReading>,
    pub processes: Vec<ProcessReading>,
    pub selections: Vec<OwnerIdentity>,
    pub process_limit: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_rolling: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_rolling: Option<f64>,
    pub sensor_coverage: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor_age: Option<f64>,
    pub history: Vec<HistoryReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_processes30: Option<ProcessWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryReading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_breakdown: Option<MemoryBreakdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trends: Option<Vec<TrendPoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_consumers: Option<Vec<GpuProcessReading>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_attributed_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_window_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_windows: Option<Vec<GpuWindowReading>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<DiskSpace>>,
    /// `ProcessInfo.thermalState` raw value (0 nominal … 3 critical).
    pub thermal: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_hz: Option<i64>,
}

impl Default for SharedSnapshot {
    fn default() -> Self {
        SharedSnapshot {
            major: 1,
            minor: 4,
            host: HostInfo::default(),
            session: String::new(),
            sequence: 0,
            sample_continuous: 0.0,
            sample_unix: 0.0,
            window_seconds: 5,
            span_ns: 0,
            trace_covered_ns: 0,
            trace_end_continuous: None,
            attribution_included: false,
            trace_available: false,
            owners: vec![],
            cores: vec![],
            processes: vec![],
            selections: vec![],
            process_limit: 64,
            gpu: None,
            gpu_rolling: None,
            cpu_temperature: None,
            gpu_temperature: None,
            temperature_rolling: None,
            sensor_coverage: 0.0,
            sensor_age: None,
            history: vec![],
            power: None,
            top_processes30: None,
            memory: None,
            memory_breakdown: None,
            trends: None,
            gpu_consumers: None,
            gpu_attributed_percent: None,
            gpu_window_seconds: None,
            gpu_windows: None,
            disks: None,
            thermal: 0,
            sample_hz: None,
        }
    }
}

fn check(ok: bool) -> Result<(), WireError> {
    if ok {
        Ok(())
    } else {
        Err(WireError::Invalid)
    }
}

/// Validates the core topology shared by `SharedSnapshot` and `WidgetSample`.
fn groups_cover(host: &HostInfo) -> bool {
    let ids: Vec<i64> = host
        .groups
        .iter()
        .flat_map(|g| g.ids.iter().copied())
        .collect();
    let set: HashSet<i64> = ids.iter().copied().collect();
    ids.len() as i64 == host.cores && set == (0..host.cores).collect::<HashSet<i64>>()
}

impl SharedSnapshot {
    /// Swift `SharedSnapshot.finite(_:min:max:)`.
    pub fn finite(x: f64, low: f64, high: f64) -> Option<f64> {
        (x.is_finite() && x >= low && x <= high).then_some(x)
    }

    /// Swift `validate(expectedHost:)`, rule for rule (Mac 0.15 source rules, origin/main 6373f3e).
    pub fn validate(&self, expected_host: Option<&str>) -> Result<(), WireError> {
        self.validate_rules(expected_host, crate::Rules::MAC_0_15)
    }

    /// [`validate`](Self::validate) with the given source-name rules ([`crate::Rules`]).
    pub fn validate_rules(
        &self,
        expected_host: Option<&str>,
        rules: crate::Rules,
    ) -> Result<(), WireError> {
        if self.major != 1 {
            return Err(WireError::Version);
        }
        let h = &self.host;
        check(
            is_uuid(&h.id)
                && is_uuid(&self.session)
                && expected_host.is_none_or(|e| e == h.id)
                && (1..=64).contains(&h.cores)
                && h.name.len() <= 256
                && h.model.len() <= 256
                && h.os.len() <= 256
                && h.groups.len() <= 8
                && groups_cover(h)
                && h.groups.iter().all(|g| g.name.len() <= 128)
                && h.gpu_cores.is_none_or(|g| (1..=1024).contains(&g))
                && WINDOWS.contains(&self.window_seconds)
                && self.span_ns <= self.window_seconds as u64 * 1_000_000_000
                && self.trace_covered_ns <= self.span_ns
                && self.trace_end_continuous.is_none_or(|t| {
                    t.is_finite() && t >= 0.0 && t <= self.sample_continuous + 0.25
                })
                && self.sample_continuous.is_finite()
                && self.sample_continuous >= 0.0
                && self.sample_unix.is_finite()
                && self.sample_unix > 0.0
                && self.cores.len() as i64 == h.cores
                && self.owners.len() <= 1024
                && self.processes.len() <= 128
                && self.selections.len() <= 8
                && self.history.len() <= 30
                && in_range(self.sensor_coverage, 0.0, 1.0)
                && opt_in(self.sensor_age, 0.0, 86400.0),
        )?;
        check(
            opt_in(self.gpu, 0.0, 100.0)
                && opt_in(self.gpu_rolling, 0.0, 100.0)
                && opt_in(self.cpu_temperature, -30.0, 150.0)
                && opt_in(self.gpu_temperature, -30.0, 150.0)
                && opt_in(self.temperature_rolling, -30.0, 150.0),
        )?;
        if let Some(p) = &self.power {
            p.validate_rules(rules)?;
        }
        if let Some(t) = &self.top_processes30 {
            t.validate(h.cores)?;
        }
        if let Some(m) = &self.memory {
            m.validate()?;
        }
        if let Some(m) = &self.memory_breakdown {
            m.validate_rules(rules)?;
        }
        let gpu_windows = self.gpu_windows.as_deref().unwrap_or(&[]);
        let consumers = self.gpu_consumers.as_deref().unwrap_or(&[]);
        check(
            self.trends.as_ref().map_or(0, |t| t.len()) <= 60
                && consumers.len() <= 256
                && self.disks.as_ref().map_or(0, |d| d.len()) <= 32
                && gpu_windows.len() <= 4
                && gpu_windows
                    .iter()
                    .map(|w| w.seconds)
                    .collect::<HashSet<_>>()
                    .len()
                    == gpu_windows.len()
                && consumers
                    .iter()
                    .map(|c| &c.owner)
                    .collect::<HashSet<_>>()
                    .len()
                    == consumers.len()
                && opt_in(self.gpu_attributed_percent, 0.0, 1_000_000.0)
                && self.gpu_window_seconds.is_none_or(|s| WINDOWS.contains(&s))
                && self
                    .sample_hz
                    .is_none_or(|hz| SampleRate::ALLOWED.contains(&hz))
                && self
                    .processes
                    .iter()
                    .all(|p| p.memory_bytes.is_none_or(|m| m <= crate::util::PIB)),
        )?;
        for w in gpu_windows {
            w.validate()?;
        }
        for t in self.trends.as_deref().unwrap_or(&[]) {
            t.validate()?;
        }
        for c in consumers {
            c.validate()?;
        }
        for d in self.disks.as_deref().unwrap_or(&[]) {
            d.validate()?;
        }
        let identities: HashSet<&OwnerIdentity> = self.owners.iter().map(|o| &o.identity).collect();
        check(
            identities.len() == self.owners.len()
                && self.owners.iter().all(|o| {
                    o.name.len() <= 256
                        && !has_control(&o.name)
                        && OWNER_KINDS.contains(&o.identity.kind.as_str())
                        && (-8..=i32::MAX as i64).contains(&o.identity.pid)
                })
                && self.selections.iter().all(OwnerIdentity::selectable),
        )?;
        let owner_ok = |i: i64| i >= 0 && (i as usize) < self.owners.len();
        for (index, core) in self.cores.iter().enumerate() {
            check(
                core.id == index as i64
                    && opt_in(core.live, 0.0, 100.0)
                    && opt_in(core.rolling, 0.0, 100.0)
                    && in_range(core.sample_coverage, 0.0, 1.0)
                    && core.shares.len() <= 256,
            )?;
            let mut sum: u64 = 0;
            for row in &core.shares {
                check(
                    owner_ok(row.owner) && row.ns <= self.span_ns && sum <= self.span_ns - row.ns,
                )?;
                sum += row.ns;
            }
            if self.attribution_included && self.trace_available {
                check(sum == self.span_ns)?;
            }
        }
        let cores = h.cores as f64;
        check(
            self.processes.iter().all(|p| {
                owner_ok(p.owner)
                    && opt_in(p.gpu_percent, 0.0, 1_000_000.0)
                    && in_range(p.live, 0.0, cores)
                    && in_range(p.rolling, 0.0, cores)
            }) && self.history.iter().all(|r| {
                opt_in(r.cpu, 0.0, 100.0)
                    && opt_in(r.gpu, 0.0, 100.0)
                    && opt_in(r.temperature, -30.0, 150.0)
            }),
        )
    }
}

/// Swift `CoreHistoryBin`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreHistoryBin {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<f64>,
    #[serde(rename = "coveredNS")]
    pub covered_ns: u64,
    pub owners: Vec<OwnerInfo>,
    pub shares: Vec<OwnerSlice>,
}

/// Swift `CoreHistory`: up to 30 ten-second bins of one core.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreHistory {
    pub core: i64,
    pub bins: Vec<CoreHistoryBin>,
}

impl CoreHistory {
    pub fn validate(&self, core_count: i64) -> Result<(), WireError> {
        const TEN: u64 = 10_000_000_000;
        check((0..core_count).contains(&self.core) && self.bins.len() <= 30)?;
        for bin in &self.bins {
            check(
                bin.covered_ns <= TEN
                    && bin.owners.len() <= 64
                    && bin.shares.len() <= 64
                    && opt_in(bin.load, 0.0, 100.0),
            )?;
            let mut sum: u64 = 0;
            for s in &bin.shares {
                check(
                    s.owner >= 0
                        && (s.owner as usize) < bin.owners.len()
                        && s.ns <= TEN
                        && sum <= TEN - s.ns,
                )?;
                sum += s.ns;
            }
            check(sum == 0 || sum == TEN)?;
        }
        Ok(())
    }
}

/// Request types a client may send.
pub const REQUEST_TYPES: [&str; 12] = [
    "hello",
    "login",
    "subscribe",
    "history",
    "ping",
    "bye",
    "revoke",
    "samples",
    "minutes",
    "disks",
    "update",
    "signal",
];

/// Swift `Subscription`: every client → server message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub major: i64,
    pub minor: i64,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<OwnerIdentity>,
    #[serde(rename = "cadenceMS")]
    pub cadence_ms: i64,
    pub window_seconds: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ReadingCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_minute: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    /// Only in "signal" (since 0.17): which process to quit; see [`SignalRequest`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<SignalRequest>,
}

impl Default for Subscription {
    fn default() -> Self {
        Subscription {
            major: 1,
            minor: 0,
            kind: "hello".into(),
            token: None,
            selection: None,
            cadence_ms: 250,
            window_seconds: 5,
            core: None,
            nonce: None,
            username: None,
            password: None,
            label: None,
            after: None,
            after_minute: None,
            max: None,
            signal: None,
        }
    }
}

impl Subscription {
    /// A request of `kind` with every other field at its Swift default.
    pub fn of(kind: &str) -> Self {
        Subscription {
            kind: kind.into(),
            ..Default::default()
        }
    }

    pub fn validate(&self) -> Result<(), WireError> {
        if self.major != 1 {
            return Err(WireError::Version);
        }
        let login = self.kind == "login";
        check(if login {
            self.token.is_none()
                && self.username.is_some()
                && self.password.is_some()
                && self.label.is_some()
        } else {
            self.username.is_none() && self.password.is_none() && self.label.is_none()
        })?;
        check(
            self.username.as_ref().is_none_or(|u| u.len() <= 32)
                && self.password.as_ref().is_none_or(|p| p.len() <= 256)
                && self.label.as_deref().is_none_or(AccountRules::valid_label),
        )?;
        check(
            self.after.as_ref().is_none_or(|a| is_uuid(&a.session))
                && self.after_minute.is_none_or(|m| m.is_finite() && m >= 0.0)
                && self.max.is_none_or(|m| (1..=720).contains(&m)),
        )?;
        // "update" (since 0.14): run your own update now. "signal" (since 0.17): quit one process of
        // this host's user; a target on any other request is invalid.
        if self.kind == "signal" {
            self.signal.as_ref().ok_or(WireError::Invalid)?.validate()?;
        } else {
            check(self.signal.is_none())?;
        }
        check(
            REQUEST_TYPES.contains(&self.kind.as_str())
                && [0, 250, 30000].contains(&self.cadence_ms)
                && self.window_seconds == 5
                && self.token.as_ref().is_none_or(|t| t.len() <= 128)
                && self.nonce.as_ref().is_none_or(|n| n.len() <= 64)
                && self.core.is_none_or(|c| (0..64).contains(&c))
                && self
                    .selection
                    .as_ref()
                    .is_none_or(OwnerIdentity::selectable),
        )
    }
}

/// Swift `ServerMessage`: every server → client message. Types: ready, token, denied, snapshot,
/// history, pong, samples, minutes, disks, busy, update, signal, revoked, revoke-failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMessage {
    pub major: i64,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_continuous: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<SharedSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<CoreHistory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, rename = "hostID", skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<SamplesReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes: Option<MinutesReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<DisksReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_build: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateReply>,
    /// Reply to "signal" (since 0.17).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<SignalReply>,
}

impl ServerMessage {
    pub fn new(kind: &str) -> Self {
        ServerMessage {
            major: 1,
            kind: kind.into(),
            server_continuous: None,
            nonce: None,
            snapshot: None,
            history: None,
            token: None,
            host_id: None,
            name: None,
            samples: None,
            minutes: None,
            disks: None,
            app_version: None,
            app_build: None,
            update: None,
            signal: None,
        }
    }
}

/// Swift `PeerInvite`: everything a client keeps about one paired host (config.json `peers`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerInvite {
    pub major: i64,
    #[serde(rename = "hostID")]
    pub host_id: String,
    pub name: String,
    pub hostname: String,
    pub pin: String,
    pub token: String,
    pub port: i64,
}

impl Default for PeerInvite {
    fn default() -> Self {
        PeerInvite {
            major: 1,
            host_id: String::new(),
            name: String::new(),
            hostname: String::new(),
            pin: String::new(),
            token: String::new(),
            port: 49286,
        }
    }
}

/// `AccountLogin.validHost` / `PeerInvite` hostname alphabet.
pub fn valid_host_chars(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b':' || c == b'-')
}

/// 64 lowercase hex digits (certificate pin, token hash).
pub fn is_lower_hex64(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl PeerInvite {
    pub fn validate(&self) -> Result<(), WireError> {
        let host_ok = !self.hostname.is_empty()
            && self.hostname.len() <= 253
            && valid_host_chars(&self.hostname);
        check(
            self.major == 1
                && is_uuid(&self.host_id)
                && self.name.len() <= 256
                && host_ok
                && (1024..=65535).contains(&self.port)
                && is_lower_hex64(&self.pin)
                && base64_decode(&self.token).is_some_and(|t| t.len() == 32),
        )
    }
}

/// Swift `WidgetSample` (legacy widget cache, still the base of `WidgetSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetSample {
    pub major: i64,
    pub host: HostInfo,
    /// Swift `Date` with the default strategy: seconds since 2001-01-01 (see [`REFERENCE_DATE_UNIX`]).
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    pub core_loads: Vec<Option<f64>>,
    pub cpu_history: Vec<Option<f64>>,
    pub gpu_history: Vec<Option<f64>>,
    pub temperature_history: Vec<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_processes30: Option<ProcessWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryReading>,
}

/// Unix time of Foundation's reference date (2001-01-01T00:00:00Z).
pub const REFERENCE_DATE_UNIX: f64 = 978_307_200.0;
/// `Date.distantPast` as seconds since the reference date.
pub const DISTANT_PAST: f64 = -63_114_076_800.0;

impl Default for WidgetSample {
    fn default() -> Self {
        WidgetSample {
            major: 1,
            host: HostInfo::default(),
            updated_at: DISTANT_PAST,
            cpu: None,
            gpu: None,
            temperature: None,
            core_loads: vec![],
            cpu_history: vec![],
            gpu_history: vec![],
            temperature_history: vec![],
            power: None,
            top_processes30: None,
            memory: None,
        }
    }
}

impl WidgetSample {
    pub fn updated_unix(&self) -> f64 {
        self.updated_at + REFERENCE_DATE_UNIX
    }
    pub fn validate(&self) -> Result<(), WireError> {
        if let Some(p) = &self.power {
            p.validate()?;
        }
        if let Some(t) = &self.top_processes30 {
            t.validate(self.host.cores)?;
        }
        if let Some(m) = &self.memory {
            m.validate()?;
        }
        let pct = |x: &Option<f64>| opt_in(*x, 0.0, 100.0);
        let temp = |x: &Option<f64>| opt_in(*x, -30.0, 150.0);
        check(
            self.major == 1
                && is_uuid(&self.host.id)
                && (1..=64).contains(&self.host.cores)
                && self.core_loads.len() as i64 == self.host.cores
                && groups_cover(&self.host)
                && self.host.name.len() <= 256
                && self.cpu_history.len() <= 60
                && self.gpu_history.len() <= 60
                && self.temperature_history.len() <= 60
                && self.updated_unix().is_finite()
                && self
                    .core_loads
                    .iter()
                    .chain(&self.cpu_history)
                    .chain(&self.gpu_history)
                    .all(pct)
                && pct(&self.cpu)
                && pct(&self.gpu)
                && self.temperature_history.iter().all(temp)
                && temp(&self.temperature),
        )
    }
}

/// Swift `WidgetHost` (WidgetSnapshots/hosts.json rows).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetHost {
    pub id: String,
    pub name: String,
}

#[cfg(test)]
mod rules_tests {
    use crate::{MemoryBreakdown, PowerSnapshot, PowerValues, Rules};

    /// Mac 0.15 (`SourceLabel`, the default rules now): measured `rapl+adl` power and a `wddm` GPU
    /// budget are valid; a Mac up to 0.14 rejects both (`Rules::MAC_0_14`).
    #[test]
    fn extended_sources_only_with_0_15_rules() {
        let power = PowerSnapshot {
            source: "rapl+adl".into(),
            estimated: false,
            values: Some(PowerValues {
                cpu: 60.0,
                gpu: 120.0,
                ane: 0.0,
            }),
            age_seconds: Some(0.3),
            covered_seconds: 5.0,
            history: vec![],
        };
        assert!(power.validate_rules(Rules::MAC_0_14).is_err());
        assert!(power.validate().is_ok());
        let mut m = MemoryBreakdown::new(64 << 30, 20 << 30);
        m.gpu_limit_source = Some("wddm".into());
        assert!(m.validate_rules(Rules::MAC_0_14).is_err());
        assert!(m.validate().is_ok());
        for bad in ["", "rapl adl", "rápl", &"x".repeat(33)] {
            assert!(!crate::source_label_valid(bad), "{bad:?}");
        }
        assert!(crate::source_label_valid("powermetrics"));
    }
}

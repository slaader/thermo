//! Mirror of the Codable types in `Sources/ThermoCore/Monitoring.swift`.

use crate::models::OwnerIdentity;
use crate::readings::PRESSURE_LEVELS;
use crate::util::{has_control, in_range, valid_bytes, PIB, WINDOWS};
use crate::WireError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

fn check(ok: bool) -> Result<(), WireError> {
    if ok {
        Ok(())
    } else {
        Err(WireError::Invalid)
    }
}

/// Accepted `MemoryBreakdown.gpuLimitSource` values. A Mac rejects the whole snapshot otherwise.
pub const GPU_LIMIT_SOURCES: [&str; 3] = ["sysctl", "metalRecommended", "default75Percent"];

/// Swift `MemoryBreakdown` (bytes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryBreakdown {
    pub total: u64,
    pub used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_held: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_active: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_limit_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wired: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free: Option<u64>,
}

impl MemoryBreakdown {
    /// Swift `init(total:used:…)` clamping: used ≤ total, GPU held/limit ≤ total, active ≤ held.
    pub fn new(total: u64, used: u64) -> Self {
        MemoryBreakdown {
            total,
            used: used.min(total),
            gpu_held: None,
            gpu_active: None,
            gpu_limit: None,
            gpu_limit_source: None,
            swap_used: None,
            pressure: None,
            compressed: None,
            wired: None,
            cached: None,
            free: None,
        }
    }
    /// The current Mac rules (0.15, [`crate::Rules::MAC_0_15`]).
    pub fn validate(&self) -> Result<(), WireError> {
        self.validate_rules(crate::Rules::MAC_0_15)
    }
    /// With [`crate::Rules::MAC_0_15`] `gpuLimitSource` may be any source label (e.g. `wddm`).
    pub fn validate_rules(&self, rules: crate::Rules) -> Result<(), WireError> {
        let t = Some(self.total);
        check(
            self.total > 0
                && self.total <= PIB
                && self.used <= self.total
                && [
                    self.gpu_held,
                    self.gpu_active,
                    self.gpu_limit,
                    self.compressed,
                    self.wired,
                    self.cached,
                    self.free,
                ]
                .iter()
                .all(|x| valid_bytes(*x, t))
                && self
                    .gpu_active
                    .is_none_or(|a| a <= self.gpu_held.unwrap_or(self.total))
                && valid_bytes(self.swap_used, None)
                && self.pressure.is_none_or(|p| PRESSURE_LEVELS.contains(&p))
                && self.gpu_limit_source.as_deref().is_none_or(|s| {
                    if rules.extended_sources {
                        crate::source_label_valid(s)
                    } else {
                        GPU_LIMIT_SOURCES.contains(&s)
                    }
                }),
        )
    }
}

/// Swift `GPUProcessReading`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuProcessReading {
    pub owner: OwnerIdentity,
    pub name: String,
    pub percent: f64,
}

impl GpuProcessReading {
    pub fn validate(&self) -> Result<(), WireError> {
        let o = &self.owner;
        check(
            o.kind == "application"
                && o.pid > 0
                && o.pid <= i32::MAX as i64
                && o.birth > 0
                && self.name.len() <= 256
                && !has_control(&self.name)
                && in_range(self.percent, 0.0, 1_000_000.0),
        )
    }
}

/// Swift `GPUWindowReading`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuWindowReading {
    pub seconds: i64,
    pub consumers: Vec<GpuProcessReading>,
    pub attributed_percent: f64,
}

impl GpuWindowReading {
    pub fn validate(&self) -> Result<(), WireError> {
        check(
            WINDOWS.contains(&self.seconds)
                && self.consumers.len() <= 256
                && self
                    .consumers
                    .iter()
                    .map(|c| &c.owner)
                    .collect::<HashSet<_>>()
                    .len()
                    == self.consumers.len()
                && in_range(self.attributed_percent, 0.0, 1_000_000.0),
        )?;
        self.consumers
            .iter()
            .try_for_each(GpuProcessReading::validate)
    }
}

/// Swift `TrendPoint`: one 10 s point of the ten-minute trends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrendPoint {
    pub t: f64,
    pub seconds: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_peak: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_peak: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_held: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_active: Option<u64>,
}

impl TrendPoint {
    pub fn new(t: f64) -> Self {
        TrendPoint {
            t,
            seconds: 0,
            cpu: None,
            cpu_peak: None,
            gpu: None,
            gpu_peak: None,
            memory_used: None,
            gpu_held: None,
            gpu_active: None,
        }
    }
    pub fn validate(&self) -> Result<(), WireError> {
        check(
            self.t.is_finite()
                && self.t > 0.0
                && (1..=10).contains(&self.seconds)
                && [self.cpu, self.cpu_peak, self.gpu, self.gpu_peak]
                    .iter()
                    .all(|x| crate::util::opt_in(*x, 0.0, 100.0))
                && [self.memory_used, self.gpu_held, self.gpu_active]
                    .iter()
                    .all(|x| valid_bytes(*x, None)),
        )
    }
}

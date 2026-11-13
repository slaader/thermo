//! Mirror of the Codable types in `Sources/ThermoCore/Readings.swift` (pull API). The aggregation
//! logic (seconds, minutes, ring, minute files) lives in `thermo-core::readings`.

use crate::util::{is_uuid, opt_in, valid_bytes, PIB};
use crate::WireError;
use serde::{Deserialize, Serialize};

fn check(ok: bool) -> Result<(), WireError> {
    if ok {
        Ok(())
    } else {
        Err(WireError::Invalid)
    }
}

/// Memory pressure level 0 normal, 1 warning, 2 critical.
pub const PRESSURE_LEVELS: std::ops::RangeInclusive<i64> = 0..=2;

/// Swift `Reading`: one second of collector samples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub seq: u64,
    /// Unix seconds at the start of this second.
    pub t: f64,
    /// Collector samples in this second (4 at 4 Hz, 2 at 2 Hz, 1 at 1 Hz).
    pub n: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_alloc: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_alloc_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_pressure: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_used: Option<u64>,
}

impl Reading {
    pub fn new(t: f64, n: i64) -> Self {
        Reading {
            seq: 0,
            t,
            n,
            covered: None,
            cpu: None,
            cpu_max: None,
            gpu: None,
            gpu_max: None,
            cpu_temp: None,
            cpu_temp_max: None,
            gpu_temp: None,
            gpu_temp_max: None,
            mem_used: None,
            mem_total: None,
            power: None,
            power_max: None,
            gpu_mem: None,
            gpu_mem_max: None,
            gpu_mem_alloc: None,
            gpu_mem_alloc_max: None,
            mem_pressure: None,
            swap_used: None,
        }
    }

    /// Weight of this second in minute rows: sampled time, or n quarter-seconds from peers before 0.9.
    pub fn minute_weight(&self) -> f64 {
        self.covered.unwrap_or(self.n as f64 / 4.0)
    }

    pub fn validate(&self) -> Result<(), WireError> {
        let pct = |x| opt_in(x, 0.0, 100.0);
        let temp = |x| opt_in(x, -30.0, 150.0);
        let watts = |x| opt_in(x, 0.0, 2000.0);
        check(
            self.t.is_finite()
                && self.t > 0.0
                && (1..=8).contains(&self.n)
                && pct(self.cpu)
                && pct(self.cpu_max)
                && pct(self.gpu)
                && pct(self.gpu_max)
                && temp(self.cpu_temp)
                && temp(self.cpu_temp_max)
                && temp(self.gpu_temp)
                && temp(self.gpu_temp_max)
                && watts(self.power)
                && watts(self.power_max)
                && self.mem_total.is_none_or(|t| t > 0 && t <= PIB)
                && self
                    .mem_used
                    .is_none_or(|u| u <= self.mem_total.unwrap_or(0))
                && valid_bytes(self.gpu_mem, self.mem_total)
                && valid_bytes(self.gpu_mem_max, self.mem_total)
                && self
                    .gpu_mem
                    .is_none_or(|g| g <= self.gpu_mem_max.unwrap_or(g))
                && valid_bytes(self.gpu_mem_alloc, self.mem_total)
                && valid_bytes(self.gpu_mem_alloc_max, self.mem_total)
                && self
                    .gpu_mem_alloc
                    .is_none_or(|g| g <= self.gpu_mem_alloc_max.unwrap_or(g))
                && self
                    .mem_pressure
                    .is_none_or(|p| PRESSURE_LEVELS.contains(&p))
                && valid_bytes(self.swap_used, None)
                && opt_in(self.covered, 0.0, 2.0),
        )
    }
}

/// Swift `ReadingCursor`: collector session UUID + sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadingCursor {
    pub session: String,
    pub seq: u64,
}

/// Swift `DiskSpace`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskSpace {
    pub name: String,
    pub mount: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    pub used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_used: Option<u64>,
    /// Celsius; omitted without a verified per-device sensor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
}

impl DiskSpace {
    /// Swift `init(name:mount:fs:total:free:)`: free is clamped to total, used derived.
    pub fn new(name: &str, mount: &str, fs: &str, total: u64, free: u64) -> Self {
        let free = free.min(total);
        DiskSpace {
            name: name.into(),
            mount: mount.into(),
            fs: fs.into(),
            total,
            free,
            used: total - free,
            physical_device: None,
            data_used: None,
            system_used: None,
            temperature: None,
        }
    }
    pub fn validate(&self) -> Result<(), WireError> {
        let split_ok = match (self.data_used, self.system_used) {
            (None, None) => true,
            (Some(d), Some(s)) => s <= self.used && d == self.used - s,
            _ => false,
        };
        check(
            self.name.len() <= 256
                && self.mount.len() <= 1024
                && self.fs.len() <= 32
                && self.total <= 1 << 60
                && self.free <= self.total
                && self.used == self.total - self.free
                && self.physical_device.as_ref().is_none_or(|p| p.len() <= 128)
                && self.data_used.is_none_or(|d| d <= self.used)
                && self.system_used.is_none_or(|s| s <= self.used)
                && split_ok
                && opt_in(self.temperature, -30.0, 150.0),
        )
    }
}

/// Swift `MinuteRow`: one minute of readings (JSON lines on disk, `minutes` replies).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinuteRow {
    pub t: f64,
    pub seconds: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temp_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temp_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_used_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_alloc: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_mem_alloc_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mem_pressure_max: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<DiskSpace>>,
}

impl MinuteRow {
    pub fn new(t: f64, seconds: i64) -> Self {
        MinuteRow {
            t,
            seconds,
            cpu: None,
            cpu_max: None,
            gpu: None,
            gpu_max: None,
            cpu_temp: None,
            cpu_temp_max: None,
            gpu_temp: None,
            gpu_temp_max: None,
            mem_used: None,
            mem_used_max: None,
            mem_total: None,
            power: None,
            power_max: None,
            gpu_mem: None,
            gpu_mem_max: None,
            gpu_mem_alloc: None,
            gpu_mem_alloc_max: None,
            mem_pressure_max: None,
            swap_used: None,
            disks: None,
        }
    }
    pub fn validate(&self) -> Result<(), WireError> {
        let pct = |x| opt_in(x, 0.0, 100.0);
        let temp = |x| opt_in(x, -30.0, 150.0);
        let watts = |x| opt_in(x, 0.0, 2000.0);
        check(
            self.t.is_finite()
                && self.t > 0.0
                && (1..=61).contains(&self.seconds)
                && pct(self.cpu)
                && pct(self.cpu_max)
                && pct(self.gpu)
                && pct(self.gpu_max)
                && temp(self.cpu_temp)
                && temp(self.cpu_temp_max)
                && temp(self.gpu_temp)
                && temp(self.gpu_temp_max)
                && watts(self.power)
                && watts(self.power_max)
                && self.disks.as_ref().map_or(0, |d| d.len()) <= 32
                && self.mem_total.is_none_or(|t| t > 0 && t <= PIB)
                && valid_bytes(self.gpu_mem, self.mem_total)
                && valid_bytes(self.gpu_mem_max, self.mem_total)
                && self
                    .gpu_mem
                    .is_none_or(|g| g <= self.gpu_mem_max.unwrap_or(g))
                && valid_bytes(self.gpu_mem_alloc, self.mem_total)
                && valid_bytes(self.gpu_mem_alloc_max, self.mem_total)
                && self
                    .gpu_mem_alloc
                    .is_none_or(|g| g <= self.gpu_mem_alloc_max.unwrap_or(g))
                && self
                    .mem_pressure_max
                    .is_none_or(|p| PRESSURE_LEVELS.contains(&p))
                && valid_bytes(self.swap_used, None),
        )?;
        for d in self.disks.as_deref().unwrap_or(&[]) {
            d.validate()?;
        }
        Ok(())
    }
}

/// Swift `SamplesReply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplesReply {
    pub session: String,
    pub observed_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_seq: Option<u64>,
    pub gap: bool,
    pub readings: Vec<Reading>,
}

impl SamplesReply {
    pub fn validate(&self) -> Result<(), WireError> {
        check(
            is_uuid(&self.session) && self.observed_at.is_finite() && self.readings.len() <= 600,
        )?;
        self.readings.iter().try_for_each(Reading::validate)
    }
}

/// Swift `MinutesReply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinutesReply {
    pub observed_at: f64,
    pub rows: Vec<MinuteRow>,
    pub more: bool,
}

impl MinutesReply {
    pub fn validate(&self) -> Result<(), WireError> {
        check(self.observed_at.is_finite() && self.rows.len() <= 720)?;
        self.rows.iter().try_for_each(MinuteRow::validate)
    }
}

/// Swift `DisksReply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisksReply {
    pub observed_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<f64>,
    pub disks: Vec<DiskSpace>,
}

impl DisksReply {
    pub fn validate(&self) -> Result<(), WireError> {
        check(self.observed_at.is_finite() && self.disks.len() <= 32)?;
        self.disks.iter().try_for_each(DiskSpace::validate)
    }
}

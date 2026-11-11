//! Mirror of the Codable types in `Sources/ThermoCore/WidgetExtras.swift` and `WidgetHostPicker.swift`.

use crate::models::{OwnerInfo, WidgetSample};
use crate::monitoring::{GpuProcessReading, MemoryBreakdown, TrendPoint};
use crate::readings::DiskSpace;
use crate::util::{has_control, in_range, is_uuid, opt_in, WINDOWS};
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

/// Swift `PowerValues` (watts).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PowerValues {
    pub cpu: f64,
    pub gpu: f64,
    pub ane: f64,
}

impl PowerValues {
    pub fn total(&self) -> f64 {
        self.cpu + self.gpu + self.ane
    }
    pub fn validate(&self) -> Result<(), WireError> {
        check(
            [self.cpu, self.gpu, self.ane, self.total()]
                .iter()
                .all(|x| in_range(*x, 0.0, 2000.0)),
        )
    }
}

/// Swift `PowerBin`: one 10 s power column.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerBin {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<PowerValues>,
    pub covered_seconds: f64,
}

/// Swift `PowerSnapshot`. The validator accepts only `source == "powermetrics"` and
/// `estimated == true`: a Mac rejects a snapshot whose power block says anything else.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerSnapshot {
    pub source: String,
    pub estimated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<PowerValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_seconds: Option<f64>,
    pub covered_seconds: f64,
    pub history: Vec<PowerBin>,
}

impl Default for PowerSnapshot {
    fn default() -> Self {
        PowerSnapshot {
            source: "powermetrics".into(),
            estimated: true,
            values: None,
            age_seconds: None,
            covered_seconds: 0.0,
            history: vec![],
        }
    }
}

impl PowerSnapshot {
    /// The current Mac rules (0.15, [`crate::Rules::MAC_0_15`]).
    pub fn validate(&self) -> Result<(), WireError> {
        self.validate_rules(crate::Rules::MAC_0_15)
    }
    /// With [`crate::Rules::MAC_0_15`] any source label and a measured block are accepted.
    pub fn validate_rules(&self, rules: crate::Rules) -> Result<(), WireError> {
        let source_ok = if rules.extended_sources {
            crate::source_label_valid(&self.source)
        } else {
            self.source == "powermetrics" && self.estimated
        };
        check(
            source_ok
                && opt_in(self.age_seconds, 0.0, 86400.0)
                && in_range(self.covered_seconds, 0.0, 5.001)
                && self.history.len() <= 30
                && self
                    .history
                    .iter()
                    .map(|b| b.id)
                    .collect::<HashSet<_>>()
                    .len()
                    == self.history.len(),
        )?;
        if let Some(v) = &self.values {
            v.validate()?;
        }
        for bin in &self.history {
            check(in_range(bin.covered_seconds, 0.0, 10.001))?;
            if let Some(v) = &bin.values {
                v.validate()?;
            }
        }
        Ok(())
    }
}

/// Swift `WidgetProcess`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetProcess {
    pub owner: OwnerInfo,
    #[serde(rename = "cpuNS")]
    pub cpu_ns: u64,
    pub color: i64,
}

/// Swift `ProcessWindow`: top processes over 30 s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessWindow {
    pub window_seconds: i64,
    #[serde(rename = "spanNS")]
    pub span_ns: u64,
    #[serde(rename = "coveredNS")]
    pub covered_ns: u64,
    #[serde(rename = "unattributedNS")]
    pub unattributed_ns: u64,
    pub age_seconds: f64,
    pub rows: Vec<WidgetProcess>,
    /// None = scheduler trace; "counters" = per-process CPU counters (since 0.13).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Default for ProcessWindow {
    fn default() -> Self {
        ProcessWindow {
            window_seconds: 30,
            span_ns: 0,
            covered_ns: 0,
            unattributed_ns: 0,
            age_seconds: 0.0,
            rows: vec![],
            source: None,
        }
    }
}

impl ProcessWindow {
    pub fn from_counters(&self) -> bool {
        self.source.as_deref() == Some("counters")
    }
    pub fn known_minimum(&self) -> bool {
        self.covered_ns < 30_000_000_000 || self.unattributed_ns > 0
    }
    pub fn validate(&self, cores: i64) -> Result<(), WireError> {
        check(
            (1..=64).contains(&cores)
                && self.window_seconds == 30
                && self.source.as_ref().is_none_or(|s| s.len() <= 16)
                && self.span_ns <= 30_000_000_000
                && self.covered_ns <= self.span_ns
                && in_range(self.age_seconds, 0.0, 86400.0)
                && self.rows.len() <= 5
                && self
                    .rows
                    .iter()
                    .map(|r| &r.owner.identity)
                    .collect::<HashSet<_>>()
                    .len()
                    == self.rows.len(),
        )?;
        let cores = cores as u64;
        let maximum = cores * self.covered_ns;
        check(self.unattributed_ns <= cores * self.span_ns)?;
        let mut total: u64 = 0;
        for r in &self.rows {
            let id = &r.owner.identity;
            check(
                id.kind == "application"
                    && id.birth > 0
                    && (1..=i32::MAX as i64).contains(&id.pid)
                    && r.owner.name.len() <= 256
                    && !has_control(&r.owner.name)
                    && (0..8).contains(&r.color)
                    && r.cpu_ns <= maximum
                    && total <= maximum - r.cpu_ns,
            )?;
            total += r.cpu_ns;
        }
        check(total <= cores * self.span_ns - self.unattributed_ns)
    }
}

/// Swift `WidgetSnapshot`: the flat, additive widget cache (`WidgetSample` keys plus 0.8 extras).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetSnapshot {
    #[serde(flatten)]
    pub base: WidgetSample,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_breakdown: Option<MemoryBreakdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trends: Option<Vec<TrendPoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_consumers: Option<Vec<GpuProcessReading>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_window_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disks: Option<Vec<DiskSpace>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_now: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_now: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_seconds: Option<i64>,
}

impl WidgetSnapshot {
    pub fn validate(&self) -> Result<(), WireError> {
        self.base.validate()?;
        if let Some(m) = &self.memory_breakdown {
            m.validate()?;
        }
        let consumers = self.gpu_consumers.as_deref().unwrap_or(&[]);
        check(
            self.trends.as_ref().map_or(0, |t| t.len()) <= 60
                && consumers.len() <= 8
                && self.disks.as_ref().map_or(0, |d| d.len()) <= 32
                && consumers
                    .iter()
                    .map(|c| &c.owner)
                    .collect::<HashSet<_>>()
                    .len()
                    == consumers.len()
                && self.average_seconds.is_none_or(|s| WINDOWS.contains(&s))
                && self.gpu_window_seconds.is_none_or(|s| WINDOWS.contains(&s))
                && [self.cpu_now, self.gpu_now]
                    .iter()
                    .all(|x| opt_in(*x, 0.0, 100.0))
                && [
                    self.cpu_temperature,
                    self.gpu_temperature,
                    self.memory_temperature,
                ]
                .iter()
                .all(|x| opt_in(*x, -30.0, 150.0)),
        )?;
        self.trends
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .try_for_each(TrendPoint::validate)?;
        consumers.iter().try_for_each(GpuProcessReading::validate)?;
        self.disks
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .try_for_each(DiskSpace::validate)
    }
}

/// Swift `WidgetHostChoice`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetHostChoice {
    pub id: String,
    pub label: String,
}

/// Swift `WidgetHostPicker.validate`.
pub fn validate_host_choices(choices: &[WidgetHostChoice]) -> Result<(), WireError> {
    check(
        choices.len() <= 256
            && choices.iter().map(|c| &c.id).collect::<HashSet<_>>().len() == choices.len()
            && choices
                .iter()
                .map(|c| c.label.to_lowercase())
                .collect::<HashSet<_>>()
                .len()
                == choices.len()
            && choices.iter().all(|c| {
                is_uuid(&c.id)
                    && c.id == c.id.to_ascii_uppercase()
                    && !c.label.is_empty()
                    && c.label.len() <= 80
                    && !is_uuid(&c.label)
                    && !has_control(&c.label)
            }),
    )
}

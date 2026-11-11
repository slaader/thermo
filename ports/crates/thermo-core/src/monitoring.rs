//! Windows/Linux counterparts of two `Sources/ThermoCore` accumulators whose Mac inputs differ:
//!
//! * [`PowerAccumulator`] — Swift `PowerAccumulator` (`WidgetExtras.swift`) unchanged: readings of
//!   CPU/GPU watts over real intervals → the `PowerSnapshot` of the shared snapshot (5 s mean, 30 ×
//!   10 s columns). The caller names the source (`powermetrics` on a Mac; `rapl`, `adl`, `nvml`
//!   joined with `+` elsewhere) and whether it is an estimate.
//! * [`GpuPercentWindow`] — Swift `GPUProcessWindow` for sources that report a **rate** per process
//!   (Windows PDH `GPU Engine … Utilization Percentage`, 100 = whole GPU) instead of cumulative GPU
//!   nanoseconds: time-weighted mean per owner over 1/5/10/30 s, sample-and-hold at the last scan.

use std::collections::{BTreeMap, HashMap};
use thermo_wire::{GpuProcessReading, OwnerIdentity, PowerBin, PowerSnapshot, PowerValues};

#[derive(Debug, Clone)]
struct PowerSample {
    start: f64,
    end: f64,
    v: PowerValues,
}

#[derive(Debug, Clone, Default)]
struct PowerSums {
    cpu: f64,
    gpu: f64,
    ane: f64,
    covered: f64,
}

/// Swift `PowerAccumulator`. Times are continuous-clock seconds.
#[derive(Debug, Clone, Default)]
pub struct PowerAccumulator {
    recent: Vec<PowerSample>,
    bins: BTreeMap<u64, PowerSums>,
    last_end: Option<f64>,
}

impl PowerAccumulator {
    /// One reading of `values` watts over `interval` seconds ending at `end`.
    pub fn ingest(&mut self, values: PowerValues, interval: f64, end: f64) {
        if !end.is_finite()
            || !interval.is_finite()
            || end < interval
            || interval <= 0.0
            || interval > 3.0
            || values.validate().is_err()
        {
            return;
        }
        if self.last_end.is_some_and(|l| end <= l) {
            return;
        }
        let start = (end - interval).max(self.last_end.unwrap_or(end - interval));
        if start >= end {
            return;
        }
        self.last_end = Some(end);
        self.recent.push(PowerSample {
            start,
            end,
            v: values,
        });
        self.recent.retain(|s| s.end >= end - 6.0);
        // Swift keeps 16 (powermetrics reads once a second); a 4 Hz reader needs 24 for 6 s.
        if self.recent.len() > 64 {
            let n = self.recent.len() - 64;
            self.recent.drain(..n);
        }
        let mut t = start;
        while t < end {
            let id = (t / 10.0) as u64;
            let finish = end.min((id + 1) as f64 * 10.0);
            let dt = finish - t;
            let b = self.bins.entry(id).or_default();
            b.cpu += values.cpu * dt;
            b.gpu += values.gpu * dt;
            b.ane += values.ane * dt;
            b.covered += dt;
            t = finish;
        }
        let newest = (end / 10.0) as u64;
        let oldest = newest.saturating_sub(29);
        self.bins.retain(|id, _| *id >= oldest);
    }

    /// The snapshot at continuous time `now`, labelled with `source` / `estimated`.
    pub fn snapshot(&self, now: f64, source: &str, estimated: bool) -> PowerSnapshot {
        let mut result = PowerSnapshot {
            source: source.into(),
            estimated,
            ..Default::default()
        };
        let Some(end) = self.last_end else {
            return result;
        };
        if !now.is_finite() {
            return result;
        }
        let age = (now - end).clamp(0.0, 86400.0);
        result.age_seconds = Some(age);
        let mut sums = PowerSums::default();
        for s in &self.recent {
            let dt = (end.min(s.end) - (end - 5.0).max(s.start)).max(0.0);
            sums.covered += dt;
            sums.cpu += s.v.cpu * dt;
            sums.gpu += s.v.gpu * dt;
            sums.ane += s.v.ane * dt;
        }
        result.covered_seconds = sums.covered.min(5.0);
        if sums.covered >= 4.5 && age <= 3.0 {
            result.values = Some(PowerValues {
                cpu: sums.cpu / sums.covered,
                gpu: sums.gpu / sums.covered,
                ane: sums.ane / sums.covered,
            });
        }
        let last = (end.max(now) / 10.0) as u64;
        let first = last.saturating_sub(29);
        result.history = (first..=last)
            .map(|id| match self.bins.get(&id).filter(|b| b.covered > 0.0) {
                Some(b) => PowerBin {
                    id,
                    values: Some(PowerValues {
                        cpu: b.cpu / b.covered,
                        gpu: b.gpu / b.covered,
                        ane: b.ane / b.covered,
                    }),
                    covered_seconds: b.covered.min(10.0),
                },
                None => PowerBin {
                    id,
                    values: None,
                    covered_seconds: 0.0,
                },
            })
            .collect();
        result
    }
}

#[derive(Debug, Clone)]
struct GpuInterval {
    start: f64,
    end: f64,
    values: HashMap<OwnerIdentity, (String, f64)>,
}

/// GPU % per process over rolling windows from a rate source (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct GpuPercentWindow {
    intervals: Vec<GpuInterval>,
    last: Option<f64>,
    baseline: Option<f64>,
}

impl GpuPercentWindow {
    /// One scan at continuous time `time` that measured `rows` (owner, name, percent) over the
    /// `interval` seconds before it. Owners need pid > 0 and birth > 0; a gap over 2.5 s or a clock
    /// going back restarts the window (as the Swift window does).
    pub fn add(&mut self, time: f64, interval: f64, rows: &[(OwnerIdentity, String, f64)]) {
        if !time.is_finite() || time < 0.0 || !interval.is_finite() || interval <= 0.0 {
            return;
        }
        let continuous = self.last.is_some_and(|l| time > l && time - l <= 2.5);
        if !continuous {
            self.intervals.clear();
            self.baseline = Some(time - interval.min(2.5));
        }
        let start = (time - interval).max(self.last.filter(|_| continuous).unwrap_or(f64::MIN));
        self.last = Some(time);
        let mut values = HashMap::new();
        for (owner, name, p) in rows {
            if owner.pid > 0 && owner.birth > 0 && p.is_finite() && *p > 0.0 {
                let e = values.entry(owner.clone()).or_insert((name.clone(), 0.0));
                e.1 += p;
            }
        }
        if start < time {
            self.intervals.push(GpuInterval {
                start,
                end: time,
                values,
            });
        }
        self.intervals.retain(|i| i.end > time - 30.0);
    }

    /// Mean GPU % per owner over the last `seconds` (1…30) before the last scan; empty when the last
    /// scan is older than 2.5 s at `time`. Sorted by percent, then pid.
    pub fn query(&self, time: f64, seconds: i64) -> Vec<GpuProcessReading> {
        let (Some(last), Some(baseline)) = (self.last, self.baseline) else {
            return vec![];
        };
        if !time.is_finite() || time < last || time - last > 2.5 {
            return vec![];
        }
        let end = last;
        let start = baseline.max(end - seconds.clamp(1, 30) as f64);
        let span = end - start;
        if span <= 0.0 {
            return vec![];
        }
        let mut sums: HashMap<&OwnerIdentity, (&str, f64)> = HashMap::new();
        for i in &self.intervals {
            let overlap = (end.min(i.end) - start.max(i.start)).max(0.0);
            if overlap <= 0.0 {
                continue;
            }
            for (owner, (name, p)) in &i.values {
                let e = sums.entry(owner).or_insert((name, 0.0));
                e.1 += p * overlap;
            }
        }
        let mut rows: Vec<GpuProcessReading> = sums
            .into_iter()
            .filter_map(|(owner, (name, v))| {
                let percent = v / span;
                (percent > 0.0).then(|| GpuProcessReading {
                    owner: owner.clone(),
                    name: name.to_string(),
                    percent,
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.percent
                .partial_cmp(&a.percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.owner.pid.cmp(&b.owner.pid))
        });
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_mean_and_columns() {
        let mut p = PowerAccumulator::default();
        let v = PowerValues {
            cpu: 50.0,
            gpu: 100.0,
            ane: 0.0,
        };
        for i in 1..=24 {
            p.ingest(v, 0.25, 100.0 + i as f64 * 0.25);
        }
        let s = p.snapshot(106.1, "rapl+adl", false);
        s.validate_rules(thermo_wire::Rules::MAC_0_15).unwrap();
        assert!(
            s.validate_rules(thermo_wire::Rules::MAC_0_14).is_err(),
            "a 0.14 Mac refuses this source"
        );
        let values = s.values.unwrap();
        assert!((values.cpu - 50.0).abs() < 1e-9 && (values.gpu - 100.0).abs() < 1e-9);
        assert_eq!(s.covered_seconds, 5.0);
        assert!(s.history.iter().any(|b| b.values.is_some()));
        // Too short a coverage: no values yet.
        let mut q = PowerAccumulator::default();
        q.ingest(v, 1.0, 10.0);
        assert!(q.snapshot(10.0, "rapl", false).values.is_none());
    }

    #[test]
    fn gpu_window_time_weighted() {
        let a = OwnerIdentity::new(10, 5, "application");
        let b = OwnerIdentity::new(11, 6, "application");
        let mut w = GpuPercentWindow::default();
        w.add(1.0, 1.0, &[(a.clone(), "a".into(), 40.0)]);
        w.add(
            2.0,
            1.0,
            &[(a.clone(), "a".into(), 20.0), (b.clone(), "b".into(), 10.0)],
        );
        let r = w.query(2.1, 5);
        assert_eq!(r[0].owner, a);
        assert!((r[0].percent - 30.0).abs() < 1e-9, "{:?}", r);
        assert!((r[1].percent - 5.0).abs() < 1e-9);
        let one = w.query(2.1, 1);
        assert!((one[0].percent - 20.0).abs() < 1e-9);
        assert!(w.query(5.0, 5).is_empty(), "stale");
        // A gap restarts.
        w.add(10.0, 1.0, &[(b.clone(), "b".into(), 50.0)]);
        let r = w.query(10.0, 30);
        assert_eq!(r.len(), 1);
        assert!((r[0].percent - 50.0).abs() < 1e-9);
    }
}

//! Deadline-paced sampling loop with measured jitter. The schedule is `start + k·period`, so a late
//! sample does not shift every later one; a sample more than one period late skips the missed slots
//! (and says so) instead of bursting. Intervals are measured, never assumed (Docs/SPEC.md: the record
//! always carries the real interval; nothing is zero-filled).

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Distribution {
    pub count: usize,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    pub min: f64,
}

pub fn distribution(values: &[f64]) -> Distribution {
    if values.is_empty() {
        return Distribution::default();
    }
    let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    Distribution {
        count: v.len(),
        mean: v.iter().sum::<f64>() / v.len() as f64,
        p50: at(0.5),
        p95: at(0.95),
        p99: at(0.99),
        max: *v.last().unwrap(),
        min: v[0],
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PacingReport {
    pub hz: f64,
    pub samples: usize,
    pub skipped_slots: u64,
    /// Measured interval between consecutive sample starts, ms.
    pub interval_ms: Distribution,
    /// |actual start − scheduled slot|, ms.
    pub lateness_ms: Distribution,
    /// Share of intervals inside the SPEC cadence band (200–350 ms at 4 Hz, scaled for 2/1 Hz).
    pub in_band_fraction: f64,
}

pub struct Pacer {
    period: Duration,
    start: Instant,
    slot: u64,
    last: Option<Instant>,
    intervals: Vec<f64>,
    lateness: Vec<f64>,
    skipped: u64,
}

impl Pacer {
    pub fn new(hz: f64) -> Self {
        assert!(hz > 0.0 && hz.is_finite());
        Pacer {
            period: Duration::from_secs_f64(1.0 / hz),
            start: Instant::now(),
            slot: 0,
            last: None,
            intervals: Vec::new(),
            lateness: Vec::new(),
            skipped: 0,
        }
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    /// Sleeps until the next slot and records timing. Call once per sample, before sampling.
    pub fn wait(&mut self) -> Instant {
        let due = self.start + self.period * self.slot as u32;
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        let actual = Instant::now();
        let late = actual.saturating_duration_since(due);
        self.lateness.push(late.as_secs_f64() * 1e3);
        if let Some(prev) = self.last {
            self.intervals.push((actual - prev).as_secs_f64() * 1e3);
        }
        self.last = Some(actual);
        self.slot += 1;
        // More than one full period late: skip the missed slots rather than bursting to catch up.
        let behind = (late.as_secs_f64() / self.period.as_secs_f64()) as u64;
        if behind >= 1 {
            self.slot += behind;
            self.skipped += behind;
        }
        actual
    }

    pub fn report(&self) -> PacingReport {
        let p = self.period.as_secs_f64() * 1e3;
        let lo = p * 0.8;
        let hi = p * 1.4;
        let in_band = self
            .intervals
            .iter()
            .filter(|&&i| i >= lo && i <= hi)
            .count();
        PacingReport {
            hz: 1e3 / p,
            samples: self.lateness.len(),
            skipped_slots: self.skipped,
            interval_ms: distribution(&self.intervals),
            lateness_ms: distribution(&self.lateness),
            in_band_fraction: if self.intervals.is_empty() {
                0.0
            } else {
                in_band as f64 / self.intervals.len() as f64
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribution_basics() {
        let d = distribution(&[1.0, 2.0, 3.0, 4.0, 100.0]);
        assert_eq!(d.count, 5);
        assert_eq!(d.p50, 3.0);
        assert_eq!(d.max, 100.0);
        assert_eq!(d.min, 1.0);
        assert!((d.mean - 22.0).abs() < 1e-9);
        assert_eq!(distribution(&[]), Distribution::default());
    }

    #[test]
    fn pacer_keeps_schedule() {
        let mut p = Pacer::new(50.0);
        for _ in 0..6 {
            p.wait();
        }
        let r = p.report();
        assert_eq!(r.samples, 6);
        assert_eq!(r.interval_ms.count, 5);
        assert!(
            r.interval_ms.mean > 15.0 && r.interval_ms.mean < 40.0,
            "{:?}",
            r
        );
    }
}

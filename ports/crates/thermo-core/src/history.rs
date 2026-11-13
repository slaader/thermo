//! 10-second history columns (`HistoryBin` in `Sources/ThermoApp/Models.swift` and the bin logic of
//! `Sources/ThermoApp/Telemetry.swift`), plus the attribution part of the shared snapshot.
//!
//! Feed order per collector tick (all times on the continuous clock, ns):
//! 1. [`HistoryBins::add_counters`] with each counter frame;
//! 2. [`HistoryBins::add_sensor`] with each sensor read (midpoint, hottest temperature, GPU %);
//! 3. [`HistoryBins::add_trace`] with each attribution frame (while the trace runs);
//! 4. [`HistoryBins::tick`] once per sample (closes and prunes bins).

use crate::rolling::{
    BreakdownRow, CounterWindowResult, Ledger, OwnerKey, RollingStore, ScalarRolling, TraceFrame,
    FRAME_NS, OTHER_APPS_NAME,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use thermo_wire::{
    CoreHistory, CoreHistoryBin, CoreReading, HistoryReading, OwnerIdentity, OwnerInfo, OwnerSlice,
    ProcessReading, SharedSnapshot,
};

const TEN: u64 = 10_000_000_000;

/// Time-weighted percentages can round just above 100; only floating-point dust is clamped.
pub fn bounded_percent_mean(v: Option<f64>) -> Option<f64> {
    let v = v?;
    (v.is_finite() && (-1e-7..=100.0 + 1e-7).contains(&v)).then(|| v.clamp(0.0, 100.0))
}

/// Swift `HistoryBin`.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryBin {
    pub id: u64,
    pub duration: f64,
    pub cpu: Vec<f64>,
    pub cpu_weight: Vec<f64>,
    pub temperature: f64,
    pub temp_weight: f64,
    pub temp_max: f64,
    pub gpu: f64,
    pub gpu_weight: f64,
    pub attribution: Vec<HashMap<OwnerKey, BreakdownRow>>,
    pub trace_duration: f64,
    pub trace_covered: f64,
    pub compacted: bool,
}

impl HistoryBin {
    fn new(id: u64, cores: usize) -> Self {
        HistoryBin {
            id,
            duration: 0.0,
            cpu: vec![0.0; cores],
            cpu_weight: vec![0.0; cores],
            temperature: 0.0,
            temp_weight: 0.0,
            temp_max: f64::NEG_INFINITY,
            gpu: 0.0,
            gpu_weight: 0.0,
            attribution: vec![HashMap::new(); cores],
            trace_duration: 0.0,
            trace_covered: 0.0,
            compacted: false,
        }
    }
    pub fn temp(&self) -> Option<f64> {
        (self.temp_weight > 0.0).then(|| self.temperature / self.temp_weight)
    }
    pub fn gpu_average(&self) -> Option<f64> {
        bounded_percent_mean((self.gpu_weight > 0.0).then(|| self.gpu / self.gpu_weight))
    }
    /// Mean load of one core, or the mean over cores with data.
    pub fn load(&self, core: Option<usize>) -> Option<f64> {
        if let Some(c) = core {
            return bounded_percent_mean(
                (c < self.cpu.len() && self.cpu_weight[c] > 0.0)
                    .then(|| self.cpu[c] / self.cpu_weight[c]),
            );
        }
        let valid: Vec<usize> = (0..self.cpu.len())
            .filter(|i| self.cpu_weight[*i] > 0.0)
            .collect();
        bounded_percent_mean((!valid.is_empty()).then(|| {
            valid
                .iter()
                .map(|i| self.cpu[*i] / self.cpu_weight[*i])
                .sum::<f64>()
                / valid.len() as f64
        }))
    }
    /// Swift `HistoryBin.merge` (per-frame attribution while the bin is open; folded beyond 2048 owners).
    pub fn merge(&mut self, frame: &TraceFrame) {
        self.trace_duration += (frame.end_ns - frame.start_ns) as f64 / 1e9;
        for (core, shares) in frame.cores.iter().enumerate() {
            if core >= self.attribution.len() {
                continue;
            }
            for s in shares {
                let rows = &mut self.attribution[core];
                let fold = s.key.is_application()
                    && !rows.contains_key(&s.key)
                    && (self.compacted || rows.len() >= 2048);
                let key = if fold {
                    OwnerKey::other()
                } else {
                    s.key.clone()
                };
                let name = if fold {
                    OTHER_APPS_NAME.to_string()
                } else {
                    s.name.clone()
                };
                rows.entry(key.clone())
                    .or_insert(BreakdownRow {
                        id: key,
                        name,
                        ns: 0,
                    })
                    .ns += s.time_ns;
            }
        }
    }
}

/// The 10 s history of one host (the `bins` of Telemetry).
#[derive(Debug, Clone, Default)]
pub struct HistoryBins {
    bins: BTreeMap<u64, HistoryBin>,
    cores: usize,
    last_pruned: Option<u64>,
    previous_sensor: u64,
    previous_hot: Option<f64>,
    previous_gpu: Option<f64>,
    /// End of the last GPU interval taken by [`add_gpu_interval`](Self::add_gpu_interval).
    gpu_end: Option<u64>,
    /// 5 s rolling hottest temperature and GPU % (`temperatureRolling`, `gpuRolling`).
    pub temperature_window: ScalarRolling,
    pub gpu_window: ScalarRolling,
}

impl HistoryBins {
    pub fn new(cores: usize) -> Self {
        HistoryBins {
            cores,
            ..Default::default()
        }
    }
    /// Topology changed: everything starts over.
    pub fn reset(&mut self, cores: usize) {
        *self = HistoryBins::new(cores);
    }
    pub fn cores(&self) -> usize {
        self.cores
    }
    fn bin(&mut self, id: u64) -> &mut HistoryBin {
        let cores = self.cores;
        self.bins
            .entry(id)
            .or_insert_with(|| HistoryBin::new(id, cores))
    }
    fn pieces(start: u64, end: u64, mut body: impl FnMut(u64, u64)) {
        let mut t = start;
        while t < end {
            let id = t / TEN;
            let boundary = end.min((id + 1) * TEN);
            body(id, boundary - t);
            t = boundary;
        }
    }
    /// Counter loads (busy %, None = unknown) over `[start, end)`, split at 10 s boundaries.
    pub fn add_counters(&mut self, start: u64, end: u64, loads: &[Option<f64>]) {
        let mut parts = vec![];
        Self::pieces(start, end, |id, ns| parts.push((id, ns)));
        for (id, ns) in parts {
            let b = self.bin(id);
            let weight = ns as f64 / 1e9;
            b.duration += weight;
            for (i, l) in loads.iter().enumerate() {
                if let Some(l) = l.filter(|x| *x >= 0.0) {
                    if i < b.cpu.len() {
                        b.cpu[i] += l * weight;
                        b.cpu_weight[i] += weight;
                    }
                }
            }
        }
    }
    /// A sensor read whose midpoint is `midpoint`: temperature and GPU are sample-and-hold between
    /// midpoints; maxima belong to the bin containing the observation.
    pub fn add_sensor(&mut self, midpoint: u64, hottest: Option<f64>, gpu: Option<f64>) {
        let prev = self.previous_sensor;
        if prev > 0 && midpoint > prev && midpoint - prev < 2_500_000_000 {
            if let Some(hot) = self.previous_hot {
                self.temperature_window.add(prev, midpoint, hot);
            }
            if let Some(g) = self.previous_gpu {
                self.gpu_window.add(prev, midpoint, g);
            }
            let (hot, g) = (self.previous_hot, self.previous_gpu);
            let mut parts = vec![];
            Self::pieces(prev, midpoint, |id, ns| parts.push((id, ns)));
            for (id, ns) in parts {
                let b = self.bin(id);
                let w = ns as f64 / 1e9;
                if let Some(t) = hot {
                    b.temperature += t * w;
                    b.temp_weight += w;
                }
                if let Some(g) = g {
                    b.gpu += g * w;
                    b.gpu_weight += w;
                }
            }
        }
        if let Some(hot) = hottest.filter(|h| h.is_finite()) {
            let b = self.bin(midpoint / TEN);
            b.temp_max = b.temp_max.max(hot);
        }
        self.previous_sensor = midpoint;
        self.previous_hot = hottest.filter(|h| h.is_finite());
        self.previous_gpu = gpu.filter(|g| g.is_finite());
    }
    /// A GPU load **measured over** `[start, end)` (a rate, e.g. Windows `GPU Engine` utilisation over
    /// the scan interval) into the rolling GPU window and the 10 s columns over exactly that
    /// interval. Unlike [`add_sensor`](Self::add_sensor) (sample-and-hold, right for an instantaneous
    /// reading such as a temperature or the Mac's IOKit utilisation) nothing is held forward, so the
    /// work stays in the interval and column where it happened (phase 2 review, finding 4). Intervals
    /// longer than 2.5 s are not trusted.
    ///
    /// Coverage is single (review round 2, finding 11): a start before the previous interval's end
    /// is clipped to it, and an interval wholly inside covered time is dropped, so a held or
    /// re-timestamped copy of one scan never counts twice. A gap over 2.5 s starts the rolling
    /// window over (finding 12; as the Mac's `GPUProcessWindow`), so load from before an outage is
    /// not averaged into the first values after it.
    pub fn add_gpu_interval(&mut self, start: u64, end: u64, gpu: f64) {
        if end <= start || end - start > 2_500_000_000 || !gpu.is_finite() {
            return;
        }
        // Continuity is scan end to scan end, like `GpuPercentWindow` (phase 2 round 3, finding
        // 14): an interval *start* close to the previous end must not keep pre-outage load.
        let start = match self.gpu_end {
            Some(prev) if end <= prev => return,
            Some(prev) if end - prev > 2_500_000_000 => {
                self.gpu_window = ScalarRolling::default();
                start.max(prev)
            }
            Some(prev) if start < prev => prev,
            _ => start,
        };
        self.gpu_end = Some(end);
        self.gpu_window.add(start, end, gpu);
        let mut parts = vec![];
        Self::pieces(start, end, |id, ns| parts.push((id, ns)));
        for (id, ns) in parts {
            let b = self.bin(id);
            let w = ns as f64 / 1e9;
            b.gpu += gpu * w;
            b.gpu_weight += w;
        }
    }
    /// Telemetry `addTrace`: the frame must not straddle a 10 s boundary; it goes into `rolling`,
    /// and the bin is compacted from the rolling store when the frame closes it.
    pub fn add_trace(
        &mut self,
        frame: &TraceFrame,
        rolling: &mut RollingStore,
    ) -> Result<(), &'static str> {
        let id = frame.start_ns / TEN;
        if !frame.start_ns.is_multiple_of(FRAME_NS)
            || frame.end_ns == 0
            || (frame.end_ns - 1) / TEN != id
        {
            return Err("interval boundary mismatch");
        }
        if !rolling.ingest(frame) {
            return Err("accounting mismatch");
        }
        if frame.end_ns.is_multiple_of(TEN) {
            self.compact(id, rolling);
        }
        Ok(())
    }
    fn compact(&mut self, id: u64, rolling: &RollingStore) {
        let (rows, covered) = rolling.closed_history(id);
        let b = self.bin(id);
        b.attribution = rows;
        b.trace_duration = 10.0;
        b.trace_covered = covered;
        b.compacted = true;
    }
    /// Per-sample housekeeping: closes bins whose boundary passed (active traces get 1.25 s for their
    /// last frame) and keeps the last 30.
    pub fn tick(&mut self, now: u64, accepting_trace: bool, rolling: &RollingStore) {
        let due: Vec<u64> = self
            .bins
            .iter()
            .filter(|(id, b)| {
                (*id + 1) * TEN <= now
                    && !b.compacted
                    && (!accepting_trace || now >= (*id + 1) * TEN + 1_250_000_000)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.compact(id, rolling);
        }
        let current = now / TEN;
        if self.last_pruned != Some(current) {
            let oldest = current.saturating_sub(30);
            self.bins.retain(|id, _| *id >= oldest);
            self.last_pruned = Some(current);
        }
    }
    pub fn bins(&self) -> impl Iterator<Item = &HistoryBin> {
        self.bins.values()
    }
    /// `SharedSnapshot.history`: the last 30 columns.
    pub fn readings(&self) -> Vec<HistoryReading> {
        let n = self.bins.len();
        self.bins
            .values()
            .skip(n.saturating_sub(30))
            .map(|b| HistoryReading {
                id: b.id,
                cpu: b.load(None),
                gpu: b.gpu_average(),
                temperature: b.temp(),
            })
            .collect()
    }
    /// Reply to a `history` request for one core.
    pub fn core_history(&self, core: usize) -> CoreHistory {
        if core >= self.cores {
            return CoreHistory {
                core: core as i64,
                bins: vec![],
            };
        }
        let n = self.bins.len();
        let bins = self
            .bins
            .values()
            .skip(n.saturating_sub(30))
            .map(|b| {
                let mut rows: Vec<&BreakdownRow> = b
                    .attribution
                    .get(core)
                    .map(|m| m.values().collect())
                    .unwrap_or_default();
                rows.sort_by(|a, b| b.ns.cmp(&a.ns).then_with(|| a.id.cmp(&b.id)));
                CoreHistoryBin {
                    id: b.id,
                    load: b.load(Some(core)),
                    covered_ns: (b.trace_covered.clamp(0.0, 10.0) * 1e9) as u64,
                    owners: rows
                        .iter()
                        .map(|r| OwnerInfo::new(r.id.identity(), &r.name))
                        .collect(),
                    shares: rows
                        .iter()
                        .enumerate()
                        .map(|(i, r)| OwnerSlice {
                            owner: i as i64,
                            ns: r.ns,
                        })
                        .collect(),
                }
            })
            .collect();
        CoreHistory {
            core: core as i64,
            bins,
        }
    }
}

/// Fills owners / cores / processes / span of a shared snapshot exactly as Telemetry does:
/// per core the 8 biggest applications plus every selected one, the rest folded into "other";
/// processes = the 64 biggest applications of the window plus selected ones present in the ledger.
/// Without a trace (`ledger` None) the cores carry no shares and processes stay empty (the caller
/// adds counter-based rows). GPU % and memory per process are the caller's.
pub fn fill_attribution(
    s: &mut SharedSnapshot,
    ledger: Option<&Ledger>,
    live_totals: &HashMap<OwnerKey, f64>,
    counters: &CounterWindowResult,
    live_loads: &[Option<f64>],
    selections: &[OwnerIdentity],
) {
    let count = live_loads.len();
    s.owners.clear();
    s.cores.clear();
    s.processes.clear();
    s.selections = selections.to_vec();
    s.span_ns = ledger.map_or(counters.span_ns, |l| l.span);
    s.trace_covered_ns = ledger.map_or(0, |l| l.covered);
    s.trace_available = ledger.is_some();
    s.attribution_included = ledger.is_some();
    let mut index: HashMap<OwnerKey, i64> = HashMap::new();
    let mut owner = |s: &mut SharedSnapshot, key: &OwnerKey, name: &str| -> i64 {
        if let Some(i) = index.get(key) {
            return *i;
        }
        let i = s.owners.len() as i64;
        index.insert(key.clone(), i);
        s.owners.push(OwnerInfo::new(key.identity(), name));
        i
    };
    let mut totals: HashMap<OwnerKey, (String, u64)> = HashMap::new();
    if let Some(l) = ledger {
        for rows in &l.rows {
            for r in rows.iter().filter(|r| r.id.is_application()) {
                let e = totals.entry(r.id.clone()).or_insert((r.name.clone(), 0));
                e.0 = r.name.clone();
                e.1 += r.ns;
            }
        }
    }
    let mut top: Vec<(&OwnerKey, &(String, u64))> = totals.iter().collect();
    top.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then_with(|| a.0.cmp(b.0)));
    top.truncate(64);
    let cores = count as f64;
    let rolling = |ns: u64, span: u64| {
        if span > 0 {
            cores.min(ns as f64 / span as f64)
        } else {
            0.0
        }
    };
    for (key, info) in &top {
        let o = owner(s, key, &info.0);
        let live = cores.min(live_totals.get(*key).copied().unwrap_or(0.0).max(0.0));
        let r = rolling(info.1, s.span_ns);
        s.processes.push(ProcessReading {
            owner: o,
            live,
            rolling: r,
            gpu_percent: None,
            memory_bytes: None,
        });
    }
    let wanted: HashSet<OwnerKey> = selections.iter().map(OwnerKey::from_identity).collect();
    for key in selections.iter().map(OwnerKey::from_identity) {
        if top.iter().any(|(k, _)| **k == key) {
            continue;
        }
        if let Some(info) = totals.get(&key) {
            let o = owner(s, &key, &info.0);
            let live = cores.min(live_totals.get(&key).copied().unwrap_or(0.0).max(0.0));
            let r = rolling(info.1, s.span_ns);
            s.processes.push(ProcessReading {
                owner: o,
                live,
                rolling: r,
                gpu_percent: None,
                memory_bytes: None,
            });
        }
    }
    for (i, live) in live_loads.iter().enumerate() {
        let mut shares = vec![];
        if let Some(rows) = ledger.and_then(|l| l.rows.get(i)) {
            let mut rows: Vec<&BreakdownRow> = rows.iter().collect();
            rows.sort_by(|a, b| b.ns.cmp(&a.ns).then_with(|| a.id.cmp(&b.id)));
            let (mut apps, mut other) = (0, 0u64);
            for row in rows {
                if !row.id.is_application() || apps < 8 || wanted.contains(&row.id) {
                    shares.push(OwnerSlice {
                        owner: owner(s, &row.id, &row.name),
                        ns: row.ns,
                    });
                    if row.id.is_application() {
                        apps += 1;
                    }
                } else {
                    other += row.ns;
                }
            }
            if other > 0 {
                let o = owner(s, &OwnerKey::other(), OTHER_APPS_NAME);
                shares.push(OwnerSlice {
                    owner: o,
                    ns: other,
                });
            }
        }
        s.cores.push(CoreReading {
            id: i as i64,
            live: live.and_then(|x| SharedSnapshot::finite(x, 0.0, 100.0)),
            rolling: counters.loads.get(i).copied().flatten(),
            sample_coverage: counters.coverage.get(i).copied().unwrap_or(0.0),
            shares,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rolling::{CounterWindow, Share};

    fn frame(i: u64, cores: usize) -> TraceFrame {
        let app = |c: usize| Share {
            key: OwnerKey::new(100 + c as i64, 5, "application"),
            name: format!("app{c}"),
            time_ns: FRAME_NS / 4,
        };
        let idle = Share {
            key: OwnerKey::new(-1, 0, "idle"),
            name: "idle".into(),
            time_ns: FRAME_NS * 3 / 4,
        };
        TraceFrame {
            start_ns: i * FRAME_NS,
            end_ns: (i + 1) * FRAME_NS,
            cores: (0..cores).map(|c| vec![app(c), idle.clone()]).collect(),
        }
    }

    /// Review round 2, finding 11: overlapping and unequal adjacent GPU intervals, also across a
    /// 10 s boundary, are covered once.
    #[test]
    fn gpu_intervals_never_overlap() {
        let mut h = HistoryBins::new(1);
        h.add_gpu_interval(18_990_000_000, 19_990_000_000, 100.0);
        h.add_gpu_interval(18_991_000_000, 19_991_000_000, 100.0); // re-timestamped copy
        h.add_gpu_interval(19_900_000_000, 20_500_000_000, 0.0); // overlaps, crosses 20 s
        let w: f64 = h.bins().map(|b| b.gpu_weight).sum();
        assert!((w - 1.51).abs() < 1e-9, "covered {w}");
        let b1 = h.bins().find(|b| b.id == 1).unwrap();
        assert!((b1.gpu_average().unwrap() - 100.0 * 1.001 / 1.010).abs() < 1e-6);
        let b2 = h.bins().find(|b| b.id == 2).unwrap();
        assert_eq!(b2.gpu_average(), Some(0.0));
        assert!(
            (h.gpu_window.average(20_500_000_000, 5).unwrap() - 100.0 * 1.001 / 1.51).abs() < 1e-6
        );
    }

    /// Phase 2 round 3, finding 14: busy scans ending at 50 s and 51 s, then an outage, then an
    /// idle 1 s scan. Scan-end gaps above 2.5 s restart the rolling window; at or below they don't.
    #[test]
    fn gpu_rolling_restarts_on_scan_end_gap_over_two_and_a_half_seconds() {
        const S: u64 = 1_000_000_000;
        for (gap_ms, restarted) in [
            (2_400u64, false),
            (2_500, false),
            (2_600, true),
            (3_000, true),
        ] {
            for interval_ms in [250u64, 500, 1_000] {
                let mut h = HistoryBins::new(1);
                h.add_gpu_interval(49 * S, 50 * S, 100.0);
                h.add_gpu_interval(50 * S, 51 * S, 100.0);
                let end = 51 * S + gap_ms * 1_000_000;
                h.add_gpu_interval(end - interval_ms * 1_000_000, end, 0.0);
                let avg = h.gpu_window.average(end, 5).unwrap();
                assert_eq!(
                    avg == 0.0,
                    restarted,
                    "gap {gap_ms} ms, interval {interval_ms} ms: rolling {avg}"
                );
                // History columns keep the busy seconds either way.
                let busy: f64 = h.bins().map(|b| b.gpu * 1.0).sum();
                assert!(busy > 0.0);
            }
        }
    }

    #[test]
    fn counters_split_at_boundaries() {
        let mut h = HistoryBins::new(2);
        h.add_counters(9_500_000_000, 10_500_000_000, &[Some(50.0), None]);
        let bins: Vec<&HistoryBin> = h.bins().collect();
        assert_eq!(bins.len(), 2);
        assert!((bins[0].cpu_weight[0] - 0.5).abs() < 1e-9 && bins[0].cpu_weight[1] == 0.0);
        assert_eq!(bins[0].load(None), Some(50.0));
        assert_eq!(bins[1].load(Some(1)), None);
    }

    #[test]
    fn sensors_hold_until_next_midpoint() {
        let mut h = HistoryBins::new(1);
        h.add_sensor(1_000_000_000, Some(50.0), Some(10.0));
        h.add_sensor(2_000_000_000, Some(70.0), None);
        h.add_sensor(3_000_000_000, Some(60.0), Some(20.0));
        let b = h.bins().next().unwrap();
        assert_eq!(b.temp(), Some(60.0));
        assert_eq!(b.gpu_average(), Some(10.0));
        assert_eq!(b.temp_max, 70.0);
        assert_eq!(h.temperature_window.average(3_000_000_000, 5), Some(60.0));
        // A long pause is not interpolated.
        h.add_sensor(9_000_000_000, Some(90.0), None);
        assert_eq!(h.bins().next().unwrap().temp(), Some(60.0));
    }

    #[test]
    fn trace_compacts_and_core_history_validates() {
        let mut h = HistoryBins::new(2);
        let mut r = RollingStore::new();
        for i in 0..80 {
            let f = frame(i, 2);
            h.add_counters(f.start_ns, f.end_ns, &[Some(25.0), Some(25.0)]);
            h.add_trace(&f, &mut r).unwrap();
            h.tick(f.end_ns, true, &r);
        }
        let ch = h.core_history(1);
        assert_eq!(ch.bins.len(), 2);
        ch.validate(2).unwrap();
        assert_eq!(ch.bins[0].covered_ns, 10_000_000_000);
        assert_eq!(
            ch.bins[0].shares.iter().map(|s| s.ns).sum::<u64>(),
            10_000_000_000
        );
        assert_eq!(h.readings()[0].cpu, Some(25.0));
        // Straddling frame refused.
        let bad = TraceFrame {
            start_ns: 9_900_000_000,
            end_ns: 10_150_000_000,
            cores: frame(0, 2).cores,
        };
        assert!(h.add_trace(&bad, &mut r).is_err());
    }

    #[test]
    fn stopped_trace_bin_closes_with_missing_interval() {
        let mut h = HistoryBins::new(1);
        let mut r = RollingStore::new();
        for i in 0..20 {
            let f = frame(i, 1);
            h.add_counters(f.start_ns, f.end_ns, &[Some(25.0)]);
            h.add_trace(&f, &mut r).unwrap();
        }
        h.tick(10_100_000_000, false, &r);
        let ch = h.core_history(0);
        ch.validate(1).unwrap();
        assert_eq!(ch.bins[0].covered_ns, 5_000_000_000);
        let missing = ch.bins[0]
            .owners
            .iter()
            .position(|o| o.identity.kind == "unattributed")
            .unwrap();
        assert_eq!(ch.bins[0].shares[missing].ns, 5_000_000_000);
    }

    #[test]
    fn attribution_snapshot_validates() {
        let mut r = RollingStore::new();
        let mut cw = CounterWindow::default();
        for i in 0..40 {
            let f = frame(i, 4);
            assert!(r.ingest(&f));
            cw.add(f.start_ns, f.end_ns, &[Some(25.0); 4]);
        }
        let end = r.latest_end();
        let ledger = r.ledger(5);
        let mut s = SharedSnapshot::default();
        s.host.id = "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into();
        s.host.cores = 4;
        s.host.groups = vec![thermo_wire::CoreGroupInfo {
            name: "CPU".into(),
            ids: vec![0, 1, 2, 3],
        }];
        s.session = "A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF".into();
        s.sample_unix = 1.0;
        s.sample_continuous = end as f64 / 1e9;
        let sel = [OwnerIdentity::new(101, 5, "application")];
        fill_attribution(
            &mut s,
            Some(&ledger),
            &r.live_totals(),
            &cw.query(end, 5),
            &[Some(25.0); 4],
            &sel,
        );
        s.validate(None).unwrap();
        assert_eq!(s.processes.len(), 4);
        assert!((s.processes[0].rolling - 0.25).abs() < 1e-12);
        assert_eq!(
            s.cores[0].shares.iter().map(|x| x.ns).sum::<u64>(),
            5_000_000_000
        );
        // Without the trace.
        fill_attribution(
            &mut s,
            None,
            &HashMap::new(),
            &cw.query(end, 5),
            &[Some(25.0); 4],
            &[],
        );
        s.validate(None).unwrap();
        assert!(s.cores.iter().all(|c| c.shares.is_empty()) && !s.trace_available);
    }
}

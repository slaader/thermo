//! Rolling windows 1/5/10/30 s from `Sources/ThermoApp/Rolling.swift` (`RollingStore`,
//! `ScalarRolling`), `Sources/ThermoCore/CounterWindow.swift`, `TraceDemand.swift`
//! (`TraceDemand`, `ProcessCounterWindow`).
//!
//! # Input types for the platform collectors
//!
//! Two independent streams feed this module, exactly as on the Mac:
//!
//! * **Counter frames** ([`CoreFrame`]): one per collector sample (4/2/1 Hz), the busy percentage of
//!   every logical CPU over `[start_ns, end_ns)` on the continuous clock (`clock::continuous_now_ns`).
//!   `None` = no counter progress for that core. They feed [`CounterWindow`] (per-core rolling load
//!   and coverage for `CoreReading.rolling/sampleCoverage`) and the CPU part of
//!   [`crate::history::HistoryBins`]. On Windows: `SystemProcessorPerformanceInformation` deltas.
//! * **Attribution frames** ([`TraceFrame`]): only while the scheduler trace runs (on demand, see
//!   [`TraceDemand`]); exactly 250 ms, aligned to the 250 ms grid of the same clock, and for every
//!   core the owner slices sum to exactly 250 000 000 ns — idle, system (PID 4 / DPC / ISR on
//!   Windows), unattributed included, nothing double counted. They feed [`RollingStore`] (per-core
//!   per-owner rolling breakdown, process table, sparklines) and the attribution part of the history
//!   bins. On Windows: ETW `CSwitch` folded into 250 ms frames by the service.
//!
//! Owner identity is [`OwnerKey`] `{pid, task, kind}` where `task` is the process birth time (the
//! wire's `OwnerIdentity.birth`) and `kind` one of `application`, `idle`, `system`, `interrupt`,
//! `unattributed`, `other`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use thermo_wire::{OwnerIdentity, SharedSnapshot};

pub const FRAME_NS: u64 = 250_000_000;
const SECOND: u64 = 1_000_000_000;

/// Owner of CPU time (Swift `OwnerKey`): pid, task = birth, kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OwnerKey {
    pub pid: i64,
    pub task: u64,
    pub kind: String,
}

impl OwnerKey {
    pub fn new(pid: i64, task: u64, kind: &str) -> Self {
        OwnerKey {
            pid,
            task,
            kind: kind.into(),
        }
    }
    pub fn identity(&self) -> OwnerIdentity {
        OwnerIdentity {
            pid: self.pid,
            birth: self.task,
            kind: self.kind.clone(),
        }
    }
    pub fn from_identity(i: &OwnerIdentity) -> Self {
        OwnerKey {
            pid: i.pid,
            task: i.birth,
            kind: i.kind.clone(),
        }
    }
    pub fn is_application(&self) -> bool {
        self.kind == "application"
    }
    /// The folded "other applications" owner.
    pub fn other() -> Self {
        OwnerKey::new(-2, 0, "other")
    }
    /// The "missing interval" owner.
    pub fn unattributed() -> Self {
        OwnerKey::new(-4, 0, "unattributed")
    }
}

/// Names the Mac puts on the wire for synthetic owners (kept verbatim: they are data, not UI).
pub const OTHER_APPS_NAME: &str = "Ostatní aplikace";
pub const MISSING_INTERVAL_NAME: &str = "Chybějící interval";

/// One owner's time on one core in one attribution frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub key: OwnerKey,
    pub name: String,
    pub time_ns: u64,
}

/// One 250 ms attribution frame: `cores[i]` = slices of logical CPU `i` (sum = 250 ms each).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceFrame {
    pub start_ns: u64,
    pub end_ns: u64,
    pub cores: Vec<Vec<Share>>,
}

/// One counter sample: busy % per logical CPU over `[start_ns, end_ns)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreFrame {
    pub start_ns: u64,
    pub end_ns: u64,
    pub busy: Vec<Option<f64>>,
}

/// Swift `BreakdownRow`.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownRow {
    pub id: OwnerKey,
    pub name: String,
    pub ns: u64,
}

impl BreakdownRow {
    pub fn kind(&self) -> &str {
        &self.id.kind
    }
}

/// Swift `processColor`: stable colour index 1…7 per owner, 0 for the trace collector itself.
pub fn process_color(key: &OwnerKey, name: &str) -> i64 {
    if name == "thermo-trace" {
        return 0;
    }
    // Swift precedence: `&*` binds tighter than `^`.
    let mut x = key.task ^ (key.pid as i32 as u32 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    1 + (x % 7) as i64
}

#[derive(Debug, Clone, Copy)]
struct CompactShare {
    core: u32,
    owner: u32,
    ns: u64,
}

#[derive(Debug, Clone)]
struct CompactFrame {
    start: u64,
    end: u64,
    shares: Vec<CompactShare>,
}

#[derive(Debug, Clone)]
struct OwnerMeta {
    key: OwnerKey,
    name: String,
    color: i64,
    references: u64,
}

#[derive(Debug, Clone, Default)]
struct Window {
    sums: Vec<HashMap<u32, u64>>,
    covered: u64,
    start: u64,
}

/// Swift `CoreSegment`.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreSegment {
    pub key: OwnerKey,
    pub name: String,
    pub color: i64,
    pub percent: f64,
}

/// Swift `CoreMetric`.
#[derive(Debug, Clone, PartialEq)]
pub struct CoreMetric {
    pub id: usize,
    pub busy: f64,
    pub unknown: f64,
    pub segments: Vec<CoreSegment>,
    pub selected_percent: f64,
}

/// Swift `ProcessMetric` (the rolling part; GPU and memory are filled by the caller).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessMetric {
    pub key: OwnerKey,
    pub name: String,
    pub color: i64,
    pub live_cores: f64,
    pub rolling_cores: f64,
    /// 60 one-second values, oldest first; None = not covered.
    pub spark: Vec<Option<f64>>,
}

/// Swift `RollingSnapshot`.
#[derive(Debug, Clone, PartialEq)]
pub struct RollingSnapshot {
    pub cores: Vec<CoreMetric>,
    pub processes: Vec<ProcessMetric>,
    pub selected_rows: Vec<BreakdownRow>,
    pub seconds: f64,
    pub span_seconds: f64,
    pub coverage: f64,
    pub attribution_coverage: f64,
    /// Mean busy %, -1 when nothing is known.
    pub cpu: f64,
    pub selected_color: Option<i64>,
}

impl RollingSnapshot {
    fn empty(seconds: u64) -> Self {
        RollingSnapshot {
            cores: vec![],
            processes: vec![],
            selected_rows: vec![],
            seconds: seconds as f64,
            span_seconds: 0.0,
            coverage: 0.0,
            attribution_coverage: 0.0,
            cpu: -1.0,
            selected_color: None,
        }
    }
}

/// Per-owner ledger of one window: rows per core, span and covered ns.
#[derive(Debug, Clone, PartialEq)]
pub struct Ledger {
    pub rows: Vec<Vec<BreakdownRow>>,
    pub span: u64,
    pub covered: u64,
}

type RenderKey = (u64, Option<OwnerKey>, Option<usize>, u64, bool);

/// Swift `RollingStore`: exact per-owner sums over the last 1/5/10/30 s of attribution frames.
/// Integer frames are never prorated.
#[derive(Debug)]
pub struct RollingStore {
    frames: VecDeque<CompactFrame>,
    owners: HashMap<u32, OwnerMeta>,
    ids: HashMap<OwnerKey, u32>,
    next_id: u32,
    windows: BTreeMap<u64, Window>,
    anchor: u64,
    seconds: u64,
    spark_buckets: HashMap<u64, HashMap<OwnerKey, u64>>,
    spark_coverage: HashMap<u64, u64>,
    last_spark_bucket: Option<u64>,
    spark_prefixes: HashMap<OwnerKey, Vec<Option<f64>>>,
    spark_names: HashMap<OwnerKey, (String, i64, u64)>,
    memo: Option<(RenderKey, RollingSnapshot)>,
    latest_end: u64,
    accepted_frames: u64,
    gaps: u64,
}

impl Default for RollingStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RollingStore {
    pub fn new() -> Self {
        RollingStore {
            frames: VecDeque::new(),
            owners: HashMap::new(),
            ids: HashMap::new(),
            next_id: 1,
            windows: [1, 5, 10, 30]
                .into_iter()
                .map(|s| (s, Window::default()))
                .collect(),
            anchor: 0,
            seconds: 10,
            spark_buckets: HashMap::new(),
            spark_coverage: HashMap::new(),
            last_spark_bucket: None,
            spark_prefixes: HashMap::new(),
            spark_names: HashMap::new(),
            memo: None,
            latest_end: 0,
            accepted_frames: 0,
            gaps: 0,
        }
    }
    pub fn latest_end(&self) -> u64 {
        self.latest_end
    }
    pub fn accepted_frames(&self) -> u64 {
        self.accepted_frames
    }
    /// Missing 250 ms frames between accepted ones.
    pub fn gaps(&self) -> u64 {
        self.gaps
    }
    pub fn retained_frames(&self) -> usize {
        self.frames.len()
    }
    pub fn retained_owners(&self) -> usize {
        self.owners.len()
    }
    pub fn reset(&mut self) {
        let seconds = self.seconds;
        let (next_id, accepted, gaps) = (self.next_id, self.accepted_frames, self.gaps);
        *self = Self::new();
        self.seconds = seconds;
        self.next_id = next_id;
        self.accepted_frames = accepted;
        self.gaps = gaps;
    }
    /// Selects the window `render` uses (1, 5, 10 or 30 s; anything else → 10).
    pub fn set_window(&mut self, value: i64) {
        self.seconds = if [1, 5, 10, 30].contains(&value) {
            value as u64
        } else {
            10
        };
    }
    fn selected(&self) -> &Window {
        &self.windows[&self.seconds]
    }

    fn adjust(owners_frame: &CompactFrame, w: &mut Window, adding: bool) {
        let d = owners_frame.end - owners_frame.start;
        if adding {
            w.covered += d;
        } else {
            w.covered -= d;
        }
        for s in &owners_frame.shares {
            let core = &mut w.sums[s.core as usize];
            let old = core.get(&s.owner).copied().unwrap_or(0);
            if adding {
                core.insert(s.owner, old + s.ns);
            } else {
                assert!(old >= s.ns, "rolling ledger underflow");
                let n = old - s.ns;
                if n == 0 {
                    core.remove(&s.owner);
                } else {
                    core.insert(s.owner, n);
                }
            }
        }
    }

    /// Accepts one 250 ms attribution frame; false (and nothing changes) when it breaks the rules.
    pub fn ingest(&mut self, frame: &TraceFrame) -> bool {
        if !frame.start_ns.is_multiple_of(FRAME_NS)
            || frame.end_ns <= frame.start_ns
            || frame.end_ns - frame.start_ns != FRAME_NS
            || frame.start_ns < self.latest_end
            || frame.cores.is_empty()
            || frame.cores.len() > 64
        {
            return false;
        }
        for core in &frame.cores {
            let mut total: u64 = 0;
            for s in core {
                if s.time_ns > FRAME_NS || total > FRAME_NS - s.time_ns {
                    return false;
                }
                total += s.time_ns;
            }
            if total != FRAME_NS {
                return false;
            }
        }
        if self.selected().sums.is_empty() {
            for w in self.windows.values_mut() {
                w.sums = vec![HashMap::new(); frame.cores.len()];
            }
            self.anchor = frame.start_ns;
        }
        if self.selected().sums.len() != frame.cores.len() {
            return false;
        }
        if self.latest_end > 0 && frame.start_ns > self.latest_end {
            self.gaps += (frame.start_ns - self.latest_end) / FRAME_NS;
        }
        let bucket = frame.start_ns / SECOND;
        let mut spark = self.spark_buckets.remove(&bucket).unwrap_or_default();
        let mut records = Vec::with_capacity(frame.cores.iter().map(Vec::len).sum());
        for (core_index, core) in frame.cores.iter().enumerate() {
            for s in core {
                let id = if let Some(&known) = self.ids.get(&s.key) {
                    let meta = self.owners.get_mut(&known).expect("owner of known id");
                    if meta.name != s.name {
                        meta.name = s.name.clone();
                        meta.color = process_color(&s.key, &s.name);
                    }
                    known
                } else {
                    let id = self.next_id;
                    self.next_id = self.next_id.wrapping_add(1);
                    self.ids.insert(s.key.clone(), id);
                    self.owners.insert(
                        id,
                        OwnerMeta {
                            key: s.key.clone(),
                            name: s.name.clone(),
                            color: process_color(&s.key, &s.name),
                            references: 0,
                        },
                    );
                    id
                };
                self.owners.get_mut(&id).unwrap().references += 1;
                records.push(CompactShare {
                    core: core_index as u32,
                    owner: id,
                    ns: s.time_ns,
                });
                if s.key.is_application() {
                    *spark.entry(s.key.clone()).or_insert(0) += s.time_ns;
                    self.spark_names.insert(
                        s.key.clone(),
                        (s.name.clone(), process_color(&s.key, &s.name), bucket),
                    );
                }
            }
        }
        self.spark_buckets.insert(bucket, spark);
        *self.spark_coverage.entry(bucket).or_insert(0) += FRAME_NS;
        self.latest_end = frame.end_ns;
        let compact = CompactFrame {
            start: frame.start_ns,
            end: frame.end_ns,
            shares: records,
        };
        for (duration, w) in self.windows.iter_mut() {
            let start = self.latest_end.saturating_sub(duration * SECOND);
            for previous in &self.frames {
                if previous.start >= w.start && previous.start < start {
                    Self::adjust(previous, w, false);
                }
            }
            w.start = start;
            Self::adjust(&compact, w, true);
        }
        self.frames.push_back(compact);
        let retention = self.latest_end.saturating_sub(30 * SECOND);
        while self.frames.front().is_some_and(|f| f.end <= retention) {
            let first = self.frames.pop_front().unwrap();
            for r in first.shares {
                let meta = self.owners.get_mut(&r.owner).unwrap();
                meta.references -= 1;
                if meta.references == 0 {
                    let key = meta.key.clone();
                    self.ids.remove(&key);
                    self.owners.remove(&r.owner);
                }
            }
        }
        // Covered absence is zero; a gap remains None in the sparkline.
        if self.last_spark_bucket != Some(bucket) {
            let oldest = bucket.saturating_sub(59);
            self.spark_buckets.retain(|k, _| *k >= oldest);
            self.spark_coverage.retain(|k, _| *k >= oldest);
            self.spark_names.retain(|_, v| v.2 >= oldest);
            self.spark_prefixes.clear();
            self.last_spark_bucket = Some(bucket);
        }
        self.accepted_frames += 1;
        true
    }

    /// Largest difference between a core's owner sum and the window's covered time (always 0).
    pub fn accounting_error_ns(&self) -> u64 {
        self.windows
            .values()
            .flat_map(|w| {
                w.sums
                    .iter()
                    .map(move |core| core.values().sum::<u64>().abs_diff(w.covered))
            })
            .max()
            .unwrap_or(0)
    }

    /// Application time in the newest frame, in cores.
    pub fn live_totals(&self) -> HashMap<OwnerKey, f64> {
        let Some(frame) = self.frames.back() else {
            return HashMap::new();
        };
        let mut totals: HashMap<OwnerKey, u64> = HashMap::new();
        for s in &frame.shares {
            if let Some(meta) = self.owners.get(&s.owner).filter(|m| m.key.is_application()) {
                *totals.entry(meta.key.clone()).or_insert(0) += s.ns;
            }
        }
        totals
            .into_iter()
            .map(|(k, v)| (k, v as f64 / FRAME_NS as f64))
            .collect()
    }

    /// Per-core rows of the `seconds` window (1/5/10/30, else 5) plus a missing-interval row.
    pub fn ledger(&self, seconds: i64) -> Ledger {
        let duration = if [1, 5, 10, 30].contains(&seconds) {
            seconds as u64
        } else {
            5
        };
        let w = &self.windows[&duration];
        let span = if self.latest_end > self.anchor {
            (duration * SECOND).min(self.latest_end - self.anchor)
        } else {
            0
        };
        let rows = w
            .sums
            .iter()
            .map(|core| {
                let mut a: Vec<BreakdownRow> = core
                    .iter()
                    .filter_map(|(id, ns)| {
                        self.owners.get(id).map(|o| BreakdownRow {
                            id: o.key.clone(),
                            name: o.name.clone(),
                            ns: *ns,
                        })
                    })
                    .collect();
                if span > w.covered {
                    a.push(BreakdownRow {
                        id: OwnerKey::unattributed(),
                        name: MISSING_INTERVAL_NAME.into(),
                        ns: span - w.covered,
                    });
                }
                a
            })
            .collect();
        Ledger {
            rows,
            span,
            covered: w.covered,
        }
    }

    /// Attribution of the closed 10 s bin `id`: at most 12 applications per core (rest folded into
    /// "other"), plus a missing-interval row when the bin is not fully covered. Covered seconds.
    pub fn closed_history(&self, id: u64) -> (Vec<HashMap<OwnerKey, BreakdownRow>>, f64) {
        const TEN: u64 = 10 * SECOND;
        let (start, end) = (id * TEN, id * TEN + TEN);
        let n = self.selected().sums.len();
        let mut result: Vec<HashMap<OwnerKey, BreakdownRow>> = vec![HashMap::new(); n];
        let mut coverage = 0u64;
        for f in self
            .frames
            .iter()
            .filter(|f| f.start >= start && f.end <= end)
        {
            coverage += f.end - f.start;
            for s in &f.shares {
                let Some(owner) = self.owners.get(&s.owner) else {
                    continue;
                };
                let row = result[s.core as usize]
                    .entry(owner.key.clone())
                    .or_insert_with(|| BreakdownRow {
                        id: owner.key.clone(),
                        name: owner.name.clone(),
                        ns: 0,
                    });
                row.ns += s.ns;
            }
        }
        for core in result.iter_mut() {
            let mut all: Vec<BreakdownRow> = core.values().cloned().collect();
            all.sort_by(|a, b| b.ns.cmp(&a.ns).then_with(|| a.id.cmp(&b.id)));
            let mut keep = HashMap::new();
            let (mut apps, mut other) = (0, 0u64);
            for row in all {
                if !row.id.is_application() || apps < 12 {
                    if row.id.is_application() {
                        apps += 1;
                    }
                    keep.insert(row.id.clone(), row);
                } else {
                    other += row.ns;
                }
            }
            if other > 0 {
                keep.insert(
                    OwnerKey::other(),
                    BreakdownRow {
                        id: OwnerKey::other(),
                        name: OTHER_APPS_NAME.into(),
                        ns: other,
                    },
                );
            }
            if coverage < TEN {
                keep.insert(
                    OwnerKey::unattributed(),
                    BreakdownRow {
                        id: OwnerKey::unattributed(),
                        name: MISSING_INTERVAL_NAME.into(),
                        ns: TEN - coverage,
                    },
                );
            }
            *core = keep;
        }
        (result, coverage as f64 / 1e9)
    }

    /// Swift `render(selectedProcess:selectedCore:includeProcesses:)` (memoised per frame).
    pub fn render(
        &mut self,
        selected_process: Option<&OwnerKey>,
        selected_core: Option<usize>,
        include_processes: bool,
    ) -> RollingSnapshot {
        let key: RenderKey = (
            self.accepted_frames,
            selected_process.cloned(),
            selected_core,
            self.seconds,
            include_processes,
        );
        if let Some((k, memo)) = &self.memo {
            if *k == key {
                return memo.clone();
            }
        }
        let Some(last) = self.frames.back() else {
            return RollingSnapshot::empty(self.seconds);
        };
        if self.latest_end <= self.anchor {
            return RollingSnapshot::empty(self.seconds);
        }
        let span = (self.seconds * SECOND).min(self.latest_end - self.anchor);
        let denom = span as f64;
        let mut live: HashMap<OwnerKey, u64> = HashMap::new();
        for r in &last.shares {
            if let Some(meta) = self.owners.get(&r.owner).filter(|m| m.key.is_application()) {
                *live.entry(meta.key.clone()).or_insert(0) += r.ns;
            }
        }
        let w = &self.windows[&self.seconds];
        let covered = w.covered;
        let mut totals: HashMap<OwnerKey, u64> = HashMap::new();
        let mut metrics = vec![];
        let mut selected = vec![];
        let (mut busy_total, mut unknown_total) = (0.0, 0.0);
        for (core, sums) in w.sums.iter().enumerate() {
            let (mut busy, mut unknown, mut highlight) = (0u64, span - covered, 0u64);
            let mut segments = vec![];
            let mut ids: Vec<(&u32, &u64)> = sums.iter().collect();
            ids.sort();
            for (id, ns) in ids {
                let Some(meta) = self.owners.get(id) else {
                    continue;
                };
                let kind = meta.key.kind.as_str();
                if kind == "unattributed" {
                    unknown += ns;
                } else if kind != "idle" {
                    busy += ns;
                }
                if meta.key.is_application() {
                    *totals.entry(meta.key.clone()).or_insert(0) += ns;
                }
                if Some(&meta.key) == selected_process {
                    highlight += ns;
                }
                if kind != "idle" && kind != "unattributed" {
                    segments.push(CoreSegment {
                        key: meta.key.clone(),
                        name: meta.name.clone(),
                        color: meta.color,
                        percent: *ns as f64 / denom * 100.0,
                    });
                }
                if Some(core) == selected_core {
                    selected.push(BreakdownRow {
                        id: meta.key.clone(),
                        name: meta.name.clone(),
                        ns: *ns,
                    });
                }
            }
            if Some(core) == selected_core && span > covered {
                selected.push(BreakdownRow {
                    id: OwnerKey::unattributed(),
                    name: MISSING_INTERVAL_NAME.into(),
                    ns: span - covered,
                });
            }
            busy_total += busy as f64 / denom * 100.0;
            unknown_total += unknown as f64;
            segments.sort_by(|a, b| {
                b.percent
                    .partial_cmp(&a.percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            metrics.push(CoreMetric {
                id: core,
                busy: busy as f64 / denom * 100.0,
                unknown: unknown as f64 / denom * 100.0,
                segments,
                selected_percent: highlight as f64 / denom * 100.0,
            });
        }
        let latest_bucket = (self.latest_end - 1) / SECOND;
        let mut processes = vec![];
        if include_processes {
            let mut names: Vec<(&OwnerKey, &(String, i64, u64))> =
                self.spark_names.iter().collect();
            names.sort_by(|a, b| a.0.cmp(b.0));
            let mut new_prefixes = vec![];
            for (key, info) in names {
                let mut history = if let Some(p) = self.spark_prefixes.get(key) {
                    p.clone()
                } else {
                    let mut h = Vec::with_capacity(60);
                    for offset in (1..60u64).rev() {
                        if latest_bucket < offset {
                            h.push(None);
                            continue;
                        }
                        let b = latest_bucket - offset;
                        if self.spark_coverage.get(&b) == Some(&SECOND) {
                            h.push(Some(
                                self.spark_buckets
                                    .get(&b)
                                    .and_then(|m| m.get(key))
                                    .copied()
                                    .unwrap_or(0) as f64
                                    / 1e9,
                            ));
                        } else {
                            h.push(None);
                        }
                    }
                    new_prefixes.push((key.clone(), h.clone()));
                    h
                };
                match self.spark_coverage.get(&latest_bucket).filter(|c| **c > 0) {
                    Some(c) => history.push(Some(
                        self.spark_buckets
                            .get(&latest_bucket)
                            .and_then(|m| m.get(key))
                            .copied()
                            .unwrap_or(0) as f64
                            / *c as f64,
                    )),
                    None => history.push(None),
                }
                processes.push(ProcessMetric {
                    key: key.clone(),
                    name: info.0.clone(),
                    color: info.1,
                    live_cores: live.get(key).copied().unwrap_or(0) as f64 / FRAME_NS as f64,
                    rolling_cores: totals.get(key).copied().unwrap_or(0) as f64 / denom,
                    spark: history,
                });
            }
            self.spark_prefixes.extend(new_prefixes);
        }
        selected.sort_by_key(|b| std::cmp::Reverse(b.ns));
        let n = w.sums.len() as f64;
        let result = RollingSnapshot {
            cores: metrics,
            processes,
            selected_rows: selected,
            seconds: self.seconds as f64,
            span_seconds: span as f64 / 1e9,
            coverage: covered as f64 / denom,
            attribution_coverage: 1.0 - unknown_total / (denom * n),
            cpu: busy_total / n,
            selected_color: selected_process
                .and_then(|k| self.ids.get(k))
                .and_then(|id| self.owners.get(id))
                .map(|o| o.color),
        };
        self.memo = Some((key, result.clone()));
        result
    }
}

/// Swift `ScalarRolling`: time-weighted average of sample-and-hold values over 1…30 s.
#[derive(Debug, Clone, Default)]
pub struct ScalarRolling {
    values: VecDeque<(u64, u64, f64)>,
}

impl ScalarRolling {
    pub fn add(&mut self, start: u64, end: u64, value: f64) {
        if end <= start || !value.is_finite() {
            return;
        }
        self.values.push_back((start, end, value));
        let cutoff = end.saturating_sub(30 * SECOND);
        self.values.retain(|v| v.1 > cutoff);
        while self.values.len() > 256 {
            self.values.pop_front();
        }
    }
    pub fn average(&self, end: u64, seconds: u64) -> Option<f64> {
        let start = end.saturating_sub(seconds * SECOND);
        let (mut weight, mut sum) = (0.0, 0.0);
        for &(a, b, v) in &self.values {
            if b > start && a < end {
                let ns = (b.min(end) - a.max(start)) as f64;
                sum += ns * v;
                weight += ns;
            }
        }
        (weight > 0.0).then(|| sum / weight)
    }
}

/// Swift `CounterWindowResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterWindowResult {
    pub loads: Vec<Option<f64>>,
    pub coverage: Vec<f64>,
    pub span_ns: u64,
}

impl CounterWindowResult {
    /// Coverage-weighted mean over all cores (None when no core has a value).
    pub fn mean(&self) -> Option<f64> {
        if !self.loads.iter().any(Option::is_some) {
            return None;
        }
        Some(
            self.loads
                .iter()
                .zip(&self.coverage)
                .map(|(l, c)| l.unwrap_or(0.0) * c)
                .sum::<f64>()
                / self.loads.len() as f64,
        )
    }
}

#[derive(Debug, Clone)]
struct Slice {
    start: u64,
    end: u64,
    loads: Vec<Option<f64>>,
}

/// Swift `CounterWindow`: per-core rolling load from counter frames; a gap is not invented idle.
#[derive(Debug, Clone, Default)]
pub struct CounterWindow {
    slices: VecDeque<Slice>,
    anchor: Option<u64>,
    count: usize,
}

impl CounterWindow {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn add_frame(&mut self, f: &CoreFrame) {
        self.add(f.start_ns, f.end_ns, &f.busy)
    }
    pub fn add(&mut self, start: u64, end: u64, loads: &[Option<f64>]) {
        if end <= start
            || end - start > 2_500_000_000
            || loads.is_empty()
            || loads.len() > 64
            || self.slices.back().is_some_and(|s| start < s.end)
        {
            return;
        }
        if self.count != loads.len() {
            self.reset();
            self.count = loads.len();
        }
        if self.anchor.is_none() {
            self.anchor = Some(start);
        }
        self.slices.push_back(Slice {
            start,
            end,
            loads: loads
                .iter()
                .map(|l| l.and_then(|x| SharedSnapshot::finite(x, 0.0, 100.0)))
                .collect(),
        });
        let oldest = end.saturating_sub(30 * SECOND);
        self.slices.retain(|s| s.end > oldest);
        while self.slices.len() > 256 {
            self.slices.pop_front();
        }
    }
    pub fn query(&self, end: u64, seconds: i64) -> CounterWindowResult {
        let window = if [1, 5, 10, 30].contains(&seconds) {
            seconds as u64
        } else {
            5
        } * SECOND;
        let start = self.anchor.unwrap_or(end).max(end.saturating_sub(window));
        let span = end.saturating_sub(start);
        let mut sums = vec![0.0; self.count];
        let mut covered = vec![0u64; self.count];
        for s in self
            .slices
            .iter()
            .filter(|s| s.end > start && s.start < end)
        {
            let ns = s.end.min(end) - s.start.max(start);
            for core in 0..self.count {
                if let Some(load) = s.loads[core] {
                    sums[core] += load * ns as f64;
                    covered[core] += ns;
                }
            }
        }
        CounterWindowResult {
            // Means of values in 0…100 may land a ULP above 100: clamp only that dust.
            loads: (0..self.count)
                .map(|i| {
                    crate::readings::percent((covered[i] > 0).then(|| sums[i] / covered[i] as f64))
                })
                .collect(),
            coverage: covered
                .iter()
                .map(|c| {
                    if span > 0 {
                        *c as f64 / span as f64
                    } else {
                        0.0
                    }
                })
                .collect(),
            span_ns: span,
        }
    }
}

#[cfg(test)]
mod counter_dust_tests {
    use super::*;

    #[test]
    fn saturated_core_rolling_is_exactly_100() {
        let mut w = CounterWindow::default();
        let mut t = 1_000_000_000u64;
        for d in [249_751_550u64, 249_983_249, 248_932_338, 248_923_466] {
            w.add(t, t + d, &[Some(100.0)]);
            t += d;
        }
        let r = w.query(t, 1);
        assert!(r.loads[0].is_some_and(|l| l <= 100.0), "{:?}", r.loads);
    }
}

/// Swift `TraceDemand`: whether the scheduler trace should run (since 0.13).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraceDemand {
    pub always: bool,
    pub visible: bool,
    pub remote: bool,
    last_needed: Option<f64>,
}

impl TraceDemand {
    pub const LINGER_SECONDS: f64 = 15.0;
    pub fn needed(&self) -> bool {
        self.always || self.visible || self.remote
    }
    /// `now` = continuous clock seconds.
    pub fn wanted(&mut self, now: f64) -> bool {
        if self.needed() {
            self.last_needed = Some(now);
            return true;
        }
        let Some(last) = self.last_needed else {
            return false;
        };
        if now >= last && now - last < Self::LINGER_SECONDS {
            return true;
        }
        self.last_needed = None;
        false
    }
}

/// One process in a counter scan (Swift `ProcessCounterWindow.Entry`).
#[derive(Debug, Clone, PartialEq)]
pub struct CounterEntry {
    pub pid: i64,
    pub birth: u64,
    pub cpu_ns: u64,
    pub name: String,
}

/// Swift `ProcessCounterWindow.Row`.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterRow {
    pub pid: i64,
    pub birth: u64,
    pub name: String,
    pub cpu_ns: u64,
}

/// Swift `ProcessCounterWindow.Result`.
#[derive(Debug, Clone, PartialEq)]
pub struct CounterTop {
    pub span_ns: u64,
    pub end_ns: u64,
    pub rows: Vec<CounterRow>,
}

/// Swift `ProcessCounterWindow`: top processes over 30 s from cumulative CPU counters, used while
/// the trace is not running (`ProcessWindow.source = "counters"`).
/// (pid, birth) of a counted process.
type Pid = (i64, u64);

#[derive(Debug, Clone, Default)]
pub struct ProcessCounterWindow {
    scans: VecDeque<(u64, HashMap<Pid, u64>)>,
    names: HashMap<Pid, String>,
}

impl ProcessCounterWindow {
    pub const WINDOW_NS: u64 = 30 * SECOND;
    pub const SPACING_NS: u64 = 4_500_000_000;
    const RETAIN_NS: u64 = 40 * SECOND;
    const GAP_NS: u64 = 12 * SECOND;

    pub fn latest_ns(&self) -> Option<u64> {
        self.scans.back().map(|s| s.0)
    }
    pub fn is_empty(&self) -> bool {
        self.scans.is_empty()
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn due(&self, at: u64) -> bool {
        self.latest_ns()
            .is_none_or(|last| at < last || at - last >= Self::SPACING_NS)
    }
    pub fn add(&mut self, at: u64, entries: &[CounterEntry]) {
        if let Some(last) = self.latest_ns() {
            if at <= last || at - last > Self::GAP_NS {
                self.reset();
            } else if at - last < Self::SPACING_NS {
                return;
            }
        }
        let mut cpu = HashMap::with_capacity(entries.len());
        for e in entries.iter().filter(|e| e.pid > 0 && e.birth > 0) {
            cpu.insert((e.pid, e.birth), e.cpu_ns);
            self.names.insert((e.pid, e.birth), e.name.clone());
        }
        self.scans.push_back((at, cpu));
        self.scans.retain(|s| at - s.0 <= Self::RETAIN_NS);
        let alive: HashSet<Pid> = self
            .scans
            .iter()
            .flat_map(|s| s.1.keys().copied())
            .collect();
        self.names.retain(|k, _| alive.contains(k));
    }
    pub fn top(&self, limit: usize, cores: u64) -> Option<CounterTop> {
        let latest = self.scans.back()?;
        if self.scans.len() < 2 || cores == 0 {
            return None;
        }
        let base_index = self
            .scans
            .iter()
            .rposition(|s| latest.0 - s.0 >= Self::WINDOW_NS)
            .unwrap_or(0);
        let elapsed = latest.0 - self.scans[base_index].0;
        if elapsed == 0 {
            return None;
        }
        let span = elapsed.min(Self::WINDOW_NS);
        let scale = span as f64 / elapsed as f64;
        let (mut first, mut last): (HashMap<Pid, u64>, HashMap<Pid, u64>) =
            (HashMap::new(), HashMap::new());
        for scan in self.scans.iter().skip(base_index) {
            for (k, v) in &scan.1 {
                first.entry(*k).or_insert(*v);
                last.insert(*k, *v);
            }
        }
        let maximum = cores * span;
        let mut rows: Vec<CounterRow> = last
            .iter()
            .filter_map(|(k, end)| {
                let begin = first[k];
                if *end <= begin {
                    return None;
                }
                let ns = maximum.min(((end - begin) as f64 * scale) as u64);
                (ns > 0).then(|| CounterRow {
                    pid: k.0,
                    birth: k.1,
                    name: self
                        .names
                        .get(k)
                        .cloned()
                        .unwrap_or_else(|| format!("PID {}", k.0)),
                    cpu_ns: ns,
                })
            })
            .collect();
        rows.sort_by(|a, b| b.cpu_ns.cmp(&a.cpu_ns).then(a.pid.cmp(&b.pid)));
        let mut kept = vec![];
        let mut total = 0u64;
        for row in rows.into_iter().take(limit) {
            if total > maximum - row.cpu_ns {
                break;
            }
            total += row.cpu_ns;
            kept.push(row);
        }
        Some(CounterTop {
            span_ns: span,
            end_ns: latest.0,
            rows: kept,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(pid: i64, kind: &str, name: &str, ns: u64) -> Share {
        Share {
            key: OwnerKey::new(
                pid,
                if kind == "application" {
                    1000 + pid as u64
                } else {
                    0
                },
                kind,
            ),
            name: name.into(),
            time_ns: ns,
        }
    }
    fn frame(i: u64, cores: usize, app_ns: u64) -> TraceFrame {
        TraceFrame {
            start_ns: i * FRAME_NS,
            end_ns: (i + 1) * FRAME_NS,
            cores: (0..cores)
                .map(|c| {
                    vec![
                        share(100 + c as i64, "application", "app", app_ns),
                        share(-1, "idle", "idle", FRAME_NS - app_ns),
                    ]
                })
                .collect(),
        }
    }

    #[test]
    fn rejects_bad_frames() {
        let mut r = RollingStore::new();
        let mut f = frame(4, 2, 100);
        f.cores[0][0].time_ns += 1;
        assert!(!r.ingest(&f));
        let mut f = frame(4, 2, 100);
        f.end_ns += 1;
        assert!(!r.ingest(&f));
        assert!(r.ingest(&frame(4, 2, 100)));
        assert!(!r.ingest(&frame(3, 2, 100)), "older frame");
        assert!(!r.ingest(&frame(5, 3, 100)), "core count change");
    }

    #[test]
    fn windows_are_exact_and_expire() {
        let mut r = RollingStore::new();
        // 40 s of frames: app busy 50 % on each of 2 cores.
        for i in 40..200 {
            assert!(r.ingest(&frame(i, 2, FRAME_NS / 2)));
        }
        assert_eq!(r.accounting_error_ns(), 0);
        let l = r.ledger(5);
        assert_eq!(l.span, 5 * SECOND);
        assert_eq!(l.covered, 5 * SECOND);
        let app: u64 = l.rows[0]
            .iter()
            .filter(|x| x.id.is_application())
            .map(|x| x.ns)
            .sum();
        assert_eq!(app, 5 * SECOND / 2);
        r.set_window(1);
        let s = r.render(None, Some(1), true);
        assert!((s.cpu - 50.0).abs() < 1e-9);
        assert_eq!(s.cores.len(), 2);
        assert!((s.coverage - 1.0).abs() < 1e-12);
        assert_eq!(s.processes.len(), 2);
        assert!((s.processes[0].rolling_cores - 0.5).abs() < 1e-12);
        assert_eq!(s.processes[0].spark.len(), 60);
        assert!(s.selected_rows.iter().map(|x| x.ns).sum::<u64>() == SECOND);
        // Retention: 30 s of frames, owners of older frames dropped.
        assert_eq!(r.retained_frames(), 120);
        assert_eq!(r.live_totals().values().sum::<f64>(), 1.0);
    }

    #[test]
    fn gap_shows_as_unattributed() {
        let mut r = RollingStore::new();
        for i in 0..20 {
            assert!(r.ingest(&frame(i, 1, 0)));
        }
        for i in 24..40 {
            assert!(r.ingest(&frame(i, 1, 0)));
        }
        assert_eq!(r.gaps(), 4);
        let l = r.ledger(10);
        assert_eq!(l.span, 10 * SECOND);
        assert_eq!(l.covered, 9 * SECOND);
        let missing = l.rows[0]
            .iter()
            .find(|x| x.id == OwnerKey::unattributed())
            .unwrap();
        assert_eq!(missing.ns, SECOND);
        let (bins, covered) = r.closed_history(0);
        assert_eq!(covered, 9.0);
        assert_eq!(bins[0][&OwnerKey::unattributed()].ns, SECOND);
    }

    #[test]
    fn closed_history_folds_apps() {
        let mut r = RollingStore::new();
        for i in 0..40 {
            let apps: Vec<Share> = (0..20)
                .map(|p| share(p, "application", "a", 10_000_000))
                .collect();
            let mut core = apps;
            core.push(share(-1, "idle", "idle", FRAME_NS - 200_000_000));
            assert!(r.ingest(&TraceFrame {
                start_ns: i * FRAME_NS,
                end_ns: (i + 1) * FRAME_NS,
                cores: vec![core]
            }));
        }
        let (bins, covered) = r.closed_history(0);
        assert_eq!(covered, 10.0);
        let row = &bins[0];
        assert_eq!(row.values().filter(|x| x.id.is_application()).count(), 12);
        assert_eq!(row[&OwnerKey::other()].ns, 8 * 40 * 10_000_000);
        assert_eq!(row.values().map(|x| x.ns).sum::<u64>(), 10 * SECOND);
    }

    #[test]
    fn counter_window_jitter_and_gaps() {
        // Swift testJitteredFiveSecondCounterWindow / testCounterGapNotInventedIdle.
        let mut w = CounterWindow::default();
        let mut t = 0u64;
        for i in 0..40 {
            let d = if i % 2 == 0 { 240_000_000 } else { 260_000_000 };
            w.add(t, t + d, &[Some(50.0), Some(100.0)]);
            t += d;
        }
        let r = w.query(t, 5);
        assert_eq!(r.span_ns, 5 * SECOND);
        assert!((r.loads[0].unwrap() - 50.0).abs() < 1e-9 && (r.coverage[1] - 1.0).abs() < 1e-9);
        let mut g = CounterWindow::default();
        g.add(0, SECOND, &[Some(100.0)]);
        g.add(3 * SECOND, 4 * SECOND, &[Some(100.0)]);
        let r = g.query(4 * SECOND, 5);
        assert_eq!(r.loads[0], Some(100.0));
        assert!((r.coverage[0] - 0.5).abs() < 1e-9);
        assert!((r.mean().unwrap() - 50.0).abs() < 1e-9);
        g.add(3 * SECOND, 5 * SECOND, &[Some(1.0)]);
        assert_eq!(
            g.query(5 * SECOND, 1).loads[0],
            None,
            "overlapping slice rejected"
        );
    }

    #[test]
    fn scalar_rolling() {
        let mut s = ScalarRolling::default();
        s.add(0, SECOND, 10.0);
        s.add(SECOND, 3 * SECOND, 40.0);
        assert!((s.average(3 * SECOND, 5).unwrap() - 30.0).abs() < 1e-9);
        assert!((s.average(3 * SECOND, 1).unwrap() - 40.0).abs() < 1e-9);
        assert_eq!(s.average(100 * SECOND, 5), None);
    }

    #[test]
    fn trace_demand_lingers() {
        let mut d = TraceDemand::default();
        assert!(!d.wanted(0.0));
        d.visible = true;
        assert!(d.wanted(1.0));
        d.visible = false;
        assert!(d.wanted(15.9));
        assert!(!d.wanted(16.0));
        assert!(!d.wanted(10.0));
    }

    #[test]
    fn counter_top30() {
        let mut w = ProcessCounterWindow::default();
        let e = |pid, ns| CounterEntry {
            pid,
            birth: 7,
            cpu_ns: ns,
            name: format!("p{pid}"),
        };
        assert!(w.top(5, 4).is_none());
        w.add(0, &[e(1, 0), e(2, 0)]);
        w.add(SECOND, &[e(1, 5)]);
        assert_eq!(w.scans.len(), 1, "too soon");
        for i in 1..9u64 {
            w.add(i * 5 * SECOND, &[e(1, i * 2 * SECOND), e(2, i * SECOND)]);
        }
        let top = w.top(5, 4).unwrap();
        assert_eq!(top.span_ns, 30 * SECOND);
        assert_eq!(top.rows[0].pid, 1);
        assert_eq!(top.rows[0].cpu_ns, 12 * SECOND);
        assert_eq!(top.rows[1].cpu_ns, 6 * SECOND);
        w.add(100 * SECOND, &[]);
        assert!(w.top(5, 4).is_none(), "gap starts a new window");
    }

    #[test]
    fn colors_are_stable() {
        let k = OwnerKey::new(4242, 1_762_600_000_123_456, "application");
        let c = process_color(&k, "Xcode");
        assert!((1..=7).contains(&c));
        assert_eq!(c, process_color(&k, "Xcode"));
        assert_eq!(process_color(&k, "thermo-trace"), 0);
    }
}

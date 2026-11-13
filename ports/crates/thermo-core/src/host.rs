//! The local host's data path: collector samples and scheduler-trace frames (`thermo-sys` model, from
//! the ThermoCollector service pipe or the in-process fallback collector) → `thermo-core`
//! accumulators → `SharedSnapshot` in the exact wire shape. This is the port of the publishing half
//! of `Sources/ThermoApp/Telemetry.swift` (`sample()`, `updateTop30()`, `publishShared()`).
//!
//! ```text
//! Sample (4/2/1 Hz) ──► CounterWindow (per-core rolling load)      ┐
//!                   ├─► HistoryBins (10 s CPU / temp / GPU columns)│
//!                   ├─► ReadingsEngine (1 s ring, minute files)    ├─► snapshot(view) ─► SharedSnapshot
//!                   ├─► ProcessCounterWindow (30 s top, no trace)  │       (UI window + UI extras,
//!                   ├─► GpuPercentWindow (GPU % per process)       │        or 5 s for sharing)
//!                   └─► PowerAccumulator (5 s mean, 10 s columns)  │
//! TraceFrame (250 ms, on demand) ─► RollingStore (1/5/10/30 s ledgers) + HistoryBins attribution ┘
//! ```
//!
//! Platform-neutral: compiles and is unit-tested on every OS with synthetic samples. Shared by the
//! Windows app (`app/src-tauri`, `adapter`) and the headless Linux daemon (`thermo-linux`).
//!
//! Time: everything runs on the collector's monotonic clock (`Sample::t_ns`, QPC on Windows). ETW
//! frames start at the session origin, not on the 250 ms grid that `RollingStore` and the 10 s
//! history columns require, so each trace run is moved onto the grid by at most ±125 ms (the shift
//! is fixed per run; frames stay contiguous and exact). Continuous-clock values on the wire
//! (`sampleContinuous`, `traceEndContinuous`) are mapped from the sample at which they were taken,
//! exactly as the Mac does (`now - (snapshot.time - rolling.latestEnd)`).

use crate::history::{fill_attribution, HistoryBins};
use crate::monitoring::{GpuPercentWindow, PowerAccumulator};
use crate::readings::{ReadingsEngine, Sample as ReadingSample};
use crate::rolling::{
    process_color, CounterEntry, CounterWindow, OwnerKey, ProcessCounterWindow, RollingStore,
    Share, TraceFrame, FRAME_NS,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use thermo_sys::model as sys;
use thermo_wire::{
    CoreGroupInfo, CoreHistory, DisksReply, GpuProcessReading, GpuWindowReading, HostInfo,
    MemoryReading, MinutesReply, OwnerIdentity, OwnerInfo, PowerValues, ProcessReading,
    ProcessWindow, ReadingCursor, Rules, SamplesReply, SharedSnapshot, WidgetProcess,
};

const SECOND: u64 = 1_000_000_000;
/// A trace frame older than this (by its real end) means "no current breakdown".
const TRACE_FRESH_NS: u64 = 1_600_000_000;

/// Where the local samples come from (shown in the UI, decides the trace capability).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// ThermoCollector service over the named pipe: counters + on-demand per-core attribution.
    Service,
    /// Unprivileged in-process collector (the service is not reachable): counters only.
    InProcess,
    /// Nothing yet.
    None,
}

impl SourceKind {
    pub fn name(self) -> &'static str {
        match self {
            SourceKind::Service => "service",
            SourceKind::InProcess => "inProcess",
            SourceKind::None => "none",
        }
    }
}

/// What a snapshot is rendered for.
#[derive(Debug, Clone)]
pub struct View {
    /// Rolling window: the dashboard's 1/5/10/30 s, or 5 s for sharing (Mac `ledger(seconds:5)`).
    pub window: i64,
    /// Selected processes (the UI's one, or the union of remote viewers' selections).
    pub selections: Vec<OwnerIdentity>,
    /// The local UI also lists processes from counters while no trace runs (the Mac's local
    /// `snapshot.processes`); the shared snapshot does not (Mac `publishShared`).
    pub counter_rows: bool,
    /// Include `power` and the WDDM GPU-memory budget (`gpuLimitSource: "wddm"`). Only Macs from 0.15
    /// accept them; a 0.14 Mac rejects the whole snapshot (see `Rules`).
    pub extended_sources: bool,
}

#[derive(Debug, Default)]
struct TraceRun {
    /// Shift of the current run onto the 250 ms grid (ns, may be negative).
    shift: i64,
    /// Real end of the previous frame of this run (None = no run).
    expect: Option<u64>,
    /// Real end of the newest accepted frame.
    last_real_end: Option<u64>,
    accepted: u64,
    rejected: u64,
}

/// One process of the newest scan.
#[derive(Debug, Clone)]
struct Proc {
    name: String,
    cpu_cores: Option<f64>,
    memory: u64,
}

pub struct HostModel {
    host: Option<HostInfo>,
    cores: usize,
    host_id: String,
    computer_name: String,
    session: String,
    sequence: u64,
    pub hz: u32,
    rolling: RollingStore,
    counters: CounterWindow,
    bins: HistoryBins,
    readings: ReadingsEngine,
    process_counters: ProcessCounterWindow,
    gpu: GpuPercentWindow,
    power: PowerAccumulator,
    power_sources: Vec<&'static str>,
    trace: TraceRun,
    /// The collector reports that the trace runs (service `trace_state`).
    pub trace_running: bool,
    /// Why the trace is not running (from the service), for the status line.
    pub trace_reason: Option<String>,
    live: Vec<Option<f64>>,
    last: Option<sys::Sample>,
    /// (sample t_ns, continuous seconds) of the newest sample.
    clock: Option<(u64, f64)>,
    procs: HashMap<(i64, u64), Proc>,
    last_proc_scan: u64,
    last_gpu_scan: u64,
    disks_measured: Option<f64>,
    top30: Option<(ProcessWindow, f64)>,
    last_top30: f64,
    pub source: SourceKind,
    /// Snapshots that failed validation (not published).
    pub invalid: u64,
    pub last_invalid: Option<String>,
}

fn kind_key(o: &sys::TraceOwner) -> (OwnerKey, String) {
    use sys::OwnerKind::*;
    match o.kind {
        Application => (
            OwnerKey::new(o.pid as i64, o.birth, "application"),
            o.name.clone(),
        ),
        System => (
            OwnerKey::new(o.pid as i64, o.birth, "system"),
            o.name.clone(),
        ),
        Idle => (OwnerKey::new(0, 0, "idle"), "Idle".into()),
        Interrupt => (
            OwnerKey::new(0, 0, "interrupt"),
            "Hardware interrupt".into(),
        ),
        // A separate identity (pid −5) so ISR and DPC time are not merged.
        Dpc => (OwnerKey::new(-5, 0, "interrupt"), "DPC".into()),
        Unassigned => (OwnerKey::new(-1, 0, "unattributed"), "Unattributed".into()),
    }
}

/// `rapl`, `adl`, `nvml`, `amdgpu` from the collector's source descriptions.
fn power_source(s: &str) -> Option<&'static str> {
    let l = s.to_ascii_lowercase();
    if l.contains("rapl") || l.contains("energy meter") {
        Some("rapl")
    } else if l.contains("amdgpu") {
        Some("amdgpu")
    } else if l.contains("adl") {
        Some("adl")
    } else if l.contains("nvml") || l.contains("nvidia") {
        Some("nvml")
    } else {
        None
    }
}

fn finite(x: f64, lo: f64, hi: f64) -> Option<f64> {
    SharedSnapshot::finite(x, lo, hi)
}

impl HostModel {
    /// `host_id` = `ShareConfig.hostID` (stable UUID of this host), `history_dir` = where minute
    /// files go (`crate::paths::history_dir`).
    pub fn new(host_id: String, computer_name: String, history_dir: PathBuf) -> Self {
        HostModel {
            host: None,
            cores: 0,
            host_id,
            computer_name,
            session: crate::accounts::new_uuid(),
            sequence: 0,
            hz: 4,
            rolling: RollingStore::new(),
            counters: CounterWindow::default(),
            bins: HistoryBins::new(0),
            readings: ReadingsEngine::new(history_dir),
            process_counters: ProcessCounterWindow::default(),
            gpu: GpuPercentWindow::default(),
            power: PowerAccumulator::default(),
            power_sources: vec![],
            trace: TraceRun::default(),
            trace_running: false,
            trace_reason: None,
            live: vec![],
            last: None,
            clock: None,
            procs: HashMap::new(),
            last_proc_scan: 0,
            last_gpu_scan: 0,
            disks_measured: None,
            top30: None,
            last_top30: 0.0,
            source: SourceKind::None,
            invalid: 0,
            last_invalid: None,
        }
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn cores(&self) -> usize {
        self.cores
    }
    /// Samples ingested so far (the Mac's `snapshot.sequence`).
    pub fn snapshot_sequence(&self) -> u64 {
        self.sequence
    }
    /// The name other hosts show for this one.
    pub fn host_name(&self) -> String {
        self.host
            .as_ref()
            .map(|h| h.name.clone())
            .unwrap_or_default()
    }

    /// Topology from the collector's `hello` (or the in-process collector). A change of the CPU
    /// count starts every accumulator over (Mac: `n != count`).
    pub fn set_topology(&mut self, t: &sys::HostTopology) {
        self.apply_topology(t, false)
    }

    /// The measured CPU set changed (Linux hot-plug, a container's CPUs replaced): every dense id
    /// may now name another CPU, so the session and every per-core accumulator start over even
    /// when the count and the groups look the same (review round 2, finding 10).
    pub fn replace_topology(&mut self, t: &sys::HostTopology) {
        self.apply_topology(t, true)
    }

    fn apply_topology(&mut self, t: &sys::HostTopology, replaced: bool) {
        let cores = t.logical_cpus as usize;
        let mut groups: Vec<CoreGroupInfo> = t
            .groups
            .iter()
            .map(|g| CoreGroupInfo {
                name: g.name.chars().take(128).collect(),
                ids: g.ids.iter().map(|i| *i as i64).collect(),
            })
            .collect();
        // The validator wants the groups to cover 0..cores exactly once, at most 8 groups.
        let covered: Vec<i64> = groups.iter().flat_map(|g| g.ids.iter().copied()).collect();
        let exact = covered.len() == cores
            && covered.iter().copied().collect::<HashSet<_>>() == (0..cores as i64).collect();
        if !exact || groups.len() > 8 || groups.is_empty() {
            groups = vec![CoreGroupInfo {
                name: "CPU".into(),
                ids: (0..cores as i64).collect(),
            }];
        }
        let os = format!("{} {}", t.os_name, t.os_version).trim().to_string();
        let model = t
            .model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| t.cpu_name.clone());
        let host = HostInfo {
            id: self.host_id.clone(),
            name: if self.computer_name.is_empty() {
                t.host_name.clone()
            } else {
                self.computer_name.clone()
            }
            .chars()
            .take(128)
            .collect(),
            model: model.chars().take(200).collect(),
            os: os.chars().take(200).collect(),
            cores: cores as i64,
            gpu_cores: None,
            groups,
            ..HostInfo::default()
        };
        // A different CPU count, or the same count with other CPUs (Linux hot-plug: the dense ids
        // now name other CPUs), starts every accumulator and the session over.
        let regrouped = self.host.as_ref().is_some_and(|h| h.groups != host.groups);
        if cores != self.cores || regrouped || replaced {
            self.rolling = RollingStore::new();
            self.counters.reset();
            self.bins.reset(cores);
            self.trace = TraceRun::default();
            self.live = vec![None; cores];
            self.session = crate::accounts::new_uuid();
        }
        self.cores = cores;
        self.host = Some(host);
    }

    pub fn has_host(&self) -> bool {
        self.host.is_some() && self.cores > 0
    }

    /// One collector sample at continuous time `continuous` (crate::clock::continuous_now()).
    pub fn ingest_sample(&mut self, s: &sys::Sample, continuous: f64) {
        if !self.has_host() {
            return;
        }
        let t = s.t_ns;
        if self.clock.is_some_and(|(prev, _)| t <= prev) {
            return;
        }
        self.clock = Some((t, continuous));
        self.sequence += 1;
        let n = self.cores;
        // Per-core counters (None = no counter progress; never zero-filled).
        let loads: Vec<Option<f64>> = match (&s.cpu, s.interval_ns) {
            (Some(c), Some(_)) if c.cores.len() == n => {
                c.cores.iter().map(|l| finite(l.busy, 0.0, 100.0)).collect()
            }
            _ => vec![None; n],
        };
        if let Some(dt) = s.interval_ns.filter(|d| *d > 0 && *d < 2_500_000_000) {
            let start = t - dt.min(t);
            if loads.iter().any(Option::is_some) {
                self.counters.add(start, t, &loads);
                self.bins.add_counters(start, t, &loads);
            }
        }
        self.live = loads;
        // Sensors: hottest (CPU when present, GPU edge) and GPU % for the history columns.
        let sensors_fresh = s.ages_ms.get("sensors").is_none_or(|a| *a <= 2000.0);
        let gpu_temp = Self::sensor(s, sys::SensorKind::Gpu);
        let cpu_temp = Self::sensor(s, sys::SensorKind::Cpu);
        let hottest = [cpu_temp, gpu_temp].into_iter().flatten().reduce(f64::max);
        let gpu_total = s
            .gpu
            .ok()
            .and_then(|g| g.total_percent)
            .and_then(|p| finite(p, 0.0, 100.0));
        // Temperature is a reading: sample-and-hold. GPU % is a rate over the GPU scan interval and
        // goes in below, once per scan, over that interval (review finding 4).
        self.bins
            .add_sensor(t, hottest.filter(|_| sensors_fresh), None);
        let mut gpu_reading = None;
        // Processes (sample-and-hold at the scan cadence).
        if let Some(list) = s.processes.ok() {
            let age = s.ages_ms.get("processes").copied().unwrap_or(0.0).max(0.0);
            let at = t.saturating_sub((age * 1e6) as u64);
            if at > self.last_proc_scan {
                self.last_proc_scan = at;
                self.procs = list
                    .iter()
                    .map(|p| {
                        (
                            (p.pid as i64, p.birth),
                            Proc {
                                name: p.name.clone(),
                                cpu_cores: p.cpu_percent.map(|c| c / 100.0),
                                memory: p.private_working_set,
                            },
                        )
                    })
                    .collect();
                if self.process_counters.due(at) {
                    let entries: Vec<CounterEntry> = list
                        .iter()
                        .filter(|p| p.pid > 0 && p.birth > 0)
                        .map(|p| CounterEntry {
                            pid: p.pid as i64,
                            birth: p.birth,
                            cpu_ns: p.cycle_cpu_ns.unwrap_or(p.cpu_ns),
                            name: p.name.clone(),
                        })
                        .collect();
                    self.process_counters.add(at, &entries);
                }
            }
        }
        // GPU per process (PDH engine utilisation, a rate over the GPU scan interval).
        if let Some(g) = s.gpu.ok() {
            let age = s.ages_ms.get("gpu").copied().unwrap_or(0.0).max(0.0);
            let at = t.saturating_sub((age * 1e6) as u64);
            // A scan's reconstructed time jitters by milliseconds between held copies (the age is
            // measured against a later clock read than `t_ns`); a genuinely new scan comes about
            // one interval later. Half an interval separates the two (review round 2, finding 11).
            let half = g
                .interval_ms
                .filter(|i| *i > 0.0)
                .map_or(250_000_000, |i| (i * 1e6 / 2.0) as u64);
            let new_scan = self.last_gpu_scan == 0 || at >= self.last_gpu_scan + half;
            if new_scan {
                self.last_gpu_scan = at;
                if let (Some(interval_ms), Some(total)) =
                    (g.interval_ms.filter(|i| *i > 0.0), gpu_total)
                {
                    let span = (interval_ms * 1e6) as u64;
                    self.bins
                        .add_gpu_interval(at.saturating_sub(span), at, total);
                    // A 1 s reading counts each GPU scan once, not every held copy of it.
                    gpu_reading = Some(total);
                }
                if let Some(interval_ms) = g.interval_ms.filter(|i| *i > 0.0) {
                    let rows: Vec<(OwnerIdentity, String, f64)> = g
                        .processes
                        .iter()
                        .filter_map(|p| {
                            let birth = p.birth.or_else(|| {
                                self.procs
                                    .keys()
                                    .find(|(pid, _)| *pid == p.pid as i64)
                                    .map(|k| k.1)
                            })?;
                            let name = p.name.clone().or_else(|| {
                                self.procs
                                    .get(&(p.pid as i64, birth))
                                    .map(|x| x.name.clone())
                            })?;
                            Some((
                                OwnerIdentity::new(p.pid as i64, birth, "application"),
                                name,
                                p.percent,
                            ))
                        })
                        .collect();
                    let at_cont = continuous - (t - at) as f64 / 1e9;
                    self.gpu.add(at_cont, interval_ms / 1000.0, &rows);
                }
            }
        }
        // Power (CPU package RAPL + GPU ADL/NVML), measured. The wire's `PowerValues` needs every
        // component, so a block is formed only while both are measured; a missing one is never a
        // measured 0 W, and a change of availability or source starts the 5 s mean over (review
        // finding 3). A single measured component is shown locally only (`localPower`).
        let interval_s = s.interval_ns.map(|d| d as f64 / 1e9);
        let cpu_w = s
            .power
            .cpu
            .ok()
            .filter(|p| p.watts.is_finite() && p.watts >= 0.0);
        let gpu_w = s
            .power
            .gpu
            .ok()
            .filter(|p| p.watts.is_finite() && p.watts >= 0.0);
        let both = cpu_w.zip(gpu_w);
        let sources: Vec<&'static str> = match both {
            Some((c, g)) => {
                let mut v: Vec<&'static str> = vec![];
                for x in [power_source(&c.source), power_source(&g.source)]
                    .into_iter()
                    .flatten()
                {
                    if !v.contains(&x) {
                        v.push(x);
                    }
                }
                v
            }
            None => vec![],
        };
        if sources != self.power_sources {
            self.power = PowerAccumulator::default();
            self.power_sources = sources;
        }
        if let (Some((c, g)), Some(dt)) = (both, interval_s) {
            if !self.power_sources.is_empty() {
                self.power.ingest(
                    PowerValues {
                        cpu: c.watts,
                        gpu: g.watts,
                        ane: 0.0,
                    },
                    dt,
                    continuous,
                );
            }
        }
        // Disks (15 s cadence) for the pull API and minute rows.
        if let Some(d) = s.disks.ok() {
            let age = s.ages_ms.get("disks").copied().unwrap_or(0.0).max(0.0);
            let measured = s.unix_ms as f64 / 1000.0 - age / 1000.0;
            if self.disks_measured.is_none_or(|m| measured > m + 0.5) {
                self.disks_measured = Some(measured);
                self.readings
                    .set_disks(crate::mapping::disk_spaces(d), measured);
            }
        }
        // 1 s readings ring + minute files (Home Hub pull API).
        let memory = s.memory.ok().filter(|m| m.total > 0);
        let mem_used = memory.map(crate::mapping::mem_used);
        self.readings.ingest(&ReadingSample {
            unix: s.unix_ms as f64 / 1000.0,
            weight: Some(interval_s.unwrap_or(1.0 / self.hz.max(1) as f64)),
            cpu: s
                .cpu
                .as_ref()
                .and_then(|c| finite(c.total.busy, 0.0, 100.0)),
            gpu: gpu_reading,
            cpu_temp: cpu_temp.filter(|_| sensors_fresh),
            gpu_temp: gpu_temp.filter(|_| sensors_fresh),
            mem_used: memory.and(mem_used),
            mem_total: memory.map(|m| m.total),
            // The unqualified total only when every component is measured.
            power: both
                .map(|(c, g)| c.watts + g.watts)
                .and_then(|w| finite(w, 0.0, 2000.0)),
            gpu_mem: None,
            gpu_mem_alloc: None,
            mem_pressure: None,
            swap_used: memory.and_then(|m| m.page_file_used),
        });
        self.bins.tick(t, self.trace_live(t), &self.rolling);
        self.last = Some(s.clone());
        self.update_top30(continuous);
    }

    fn sensor(s: &sys::Sample, kind: sys::SensorKind) -> Option<f64> {
        s.sensors
            .iter()
            .filter(|x| x.kind == kind && x.celsius > 0.0)
            .filter_map(|x| finite(x.celsius, -30.0, 150.0))
            .reduce(f64::max)
    }

    /// One 250 ms attribution frame from the service. Returns false when it was not accepted.
    pub fn ingest_trace(&mut self, f: &sys::TraceFrame) -> bool {
        if !self.has_host() || f.cpus.len() != self.cores || f.length_ns() != FRAME_NS {
            self.trace.rejected += 1;
            return false;
        }
        // A new run (or a gap inside one): move it onto the grid by at most ±125 ms.
        if self.trace.expect != Some(f.start_ns) {
            let phase = f.start_ns % FRAME_NS;
            self.trace.shift = if phase < FRAME_NS / 2 {
                -(phase as i64)
            } else {
                (FRAME_NS - phase) as i64
            };
        }
        let start = (f.start_ns as i64 + self.trace.shift) as u64;
        let owners: Vec<(OwnerKey, String)> = f.owners.iter().map(kind_key).collect();
        let mut cores = Vec::with_capacity(f.cpus.len());
        for cpu in &f.cpus {
            let mut merged: Vec<Share> = Vec::with_capacity(cpu.shares.len());
            for sh in &cpu.shares {
                let Some((key, name)) = owners.get(sh.owner as usize) else {
                    self.trace.rejected += 1;
                    return false;
                };
                if let Some(m) = merged.iter_mut().find(|m| m.key == *key) {
                    m.time_ns += sh.ns;
                } else {
                    merged.push(Share {
                        key: key.clone(),
                        name: name.clone(),
                        time_ns: sh.ns,
                    });
                }
            }
            cores.push(merged);
        }
        let frame = TraceFrame {
            start_ns: start,
            end_ns: start + FRAME_NS,
            cores,
        };
        let ok = self.bins.add_trace(&frame, &mut self.rolling).is_ok();
        if ok {
            self.trace.accepted += 1;
            self.trace.expect = Some(f.end_ns);
            self.trace.last_real_end = Some(f.end_ns);
        } else {
            self.trace.rejected += 1;
            self.trace.expect = None;
        }
        ok
    }

    /// The trace runs and its newest frame is current at sample time `t`.
    fn trace_live(&self, t: u64) -> bool {
        self.trace_running
            && self
                .trace
                .last_real_end
                .is_some_and(|e| t < e + TRACE_FRESH_NS)
    }

    pub fn trace_available(&self) -> bool {
        self.clock.is_some_and(|(t, _)| self.trace_live(t))
    }

    pub fn trace_counters(&self) -> (u64, u64) {
        (self.trace.accepted, self.trace.rejected)
    }

    /// Trace stopped or the collector changed: the next frame starts a new run.
    pub fn trace_stopped(&mut self) {
        self.trace.expect = None;
        self.trace_running = false;
    }

    fn continuous_of(&self, t_ns: u64) -> Option<f64> {
        let (t, c) = self.clock?;
        let v = c - (t as f64 - t_ns as f64) / 1e9;
        (v.is_finite() && v >= 0.0).then_some(v)
    }

    /// Mac `updateTop30` (once a second): trace ledger over 30 s, else the counter window.
    fn update_top30(&mut self, now: f64) {
        let Some((t, _)) = self.clock else { return };
        let trace = self.trace_live(t);
        if trace && now - self.last_top30 >= 1.0 {
            let w = self.rolling.ledger(30);
            let mut totals: HashMap<OwnerKey, (String, u64)> = HashMap::new();
            let mut unknown = 0u64;
            for core in &w.rows {
                for r in core {
                    if r.id.kind == "unattributed" || (r.id.is_application() && r.id.task == 0) {
                        unknown += r.ns;
                    }
                    if r.id.is_application() && r.id.pid > 0 && r.id.task > 0 {
                        let e = totals.entry(r.id.clone()).or_insert((r.name.clone(), 0));
                        e.1 += r.ns;
                    }
                }
            }
            let mut rows: Vec<(OwnerKey, (String, u64))> = totals.into_iter().collect();
            rows.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.pid.cmp(&b.0.pid)));
            let value = ProcessWindow {
                span_ns: w.span,
                covered_ns: w.covered,
                unattributed_ns: unknown,
                rows: rows
                    .into_iter()
                    .take(5)
                    .map(|(k, (name, ns))| WidgetProcess {
                        owner: OwnerInfo::new(k.identity(), &name),
                        cpu_ns: ns,
                        color: process_color(&k, &name),
                    })
                    .collect(),
                ..ProcessWindow::default()
            };
            self.last_top30 = now;
            let keep_counters = value.covered_ns < 30 * SECOND
                && self
                    .top30
                    .as_ref()
                    .is_some_and(|(w, end)| w.from_counters() && now - end < 30.0);
            if !keep_counters {
                let real_end = self.trace.last_real_end.unwrap_or(t);
                self.top30 = Some((value, now - t.saturating_sub(real_end) as f64 / 1e9));
            }
        }
        if !trace && now - self.last_top30 >= 1.0 {
            self.last_top30 = now;
            if let Some(top) = self.process_counters.top(5, self.cores as u64) {
                let keep_trace = top.span_ns < ProcessCounterWindow::WINDOW_NS
                    && self
                        .top30
                        .as_ref()
                        .is_some_and(|(w, end)| !w.from_counters() && now - end < 30.0);
                if !keep_trace {
                    let value = ProcessWindow {
                        span_ns: top.span_ns,
                        covered_ns: top.span_ns,
                        source: Some("counters".into()),
                        rows: top
                            .rows
                            .iter()
                            .map(|r| {
                                let k = OwnerKey::new(r.pid, r.birth, "application");
                                WidgetProcess {
                                    owner: OwnerInfo::new(k.identity(), &r.name),
                                    cpu_ns: r.cpu_ns,
                                    color: process_color(&k, &r.name),
                                }
                            })
                            .collect(),
                        ..ProcessWindow::default()
                    };
                    self.top30 = Some((value, now - t.saturating_sub(top.end_ns) as f64 / 1e9));
                }
            }
        }
        if !trace && self.top30.as_ref().is_some_and(|(_, end)| now - end > 60.0) {
            self.top30 = None;
        }
    }

    /// The snapshot for `view` (None until the first sample). Never invalid on the wire: callers
    /// that send it validate it with the rules the receiver uses.
    pub fn snapshot(&self, view: &View) -> Option<SharedSnapshot> {
        let host = self.host.as_ref()?;
        let (t, cont) = self.clock?;
        let last = self.last.as_ref()?;
        let window = if [1, 5, 10, 30].contains(&view.window) {
            view.window
        } else {
            5
        };
        let trace = self.trace_live(t);
        let mut s = SharedSnapshot {
            host: host.clone(),
            session: self.session.clone(),
            sequence: self.sequence,
            sample_continuous: cont,
            sample_unix: (last.unix_ms as f64 / 1000.0).max(1.0),
            window_seconds: window,
            sample_hz: Some(self.hz as i64),
            ..SharedSnapshot::default()
        };
        s.host.trace_capability = if trace { "schedulerEvents" } else { "noSource" }.into();
        let counters = self.counters.query(t, window);
        let ledger = trace.then(|| self.rolling.ledger(window));
        let selections: Vec<OwnerIdentity> = view
            .selections
            .iter()
            .filter(|o| o.kind == "application" && (0..=i32::MAX as i64).contains(&o.pid))
            .take(8)
            .cloned()
            .collect();
        fill_attribution(
            &mut s,
            ledger.as_ref(),
            &self.rolling.live_totals(),
            &counters,
            &self.live,
            &selections,
        );
        if self.rolling.latest_end() > 0 {
            let real_end = (self.rolling.latest_end() as i64 - self.trace.shift).max(0) as u64;
            s.trace_end_continuous = self.continuous_of(real_end).filter(|e| *e <= cont + 0.25);
        }
        let cores = self.cores as f64;
        // Without the trace the dashboard lists processes from their CPU counters.
        if !trace && view.counter_rows {
            let wanted: HashSet<(i64, u64)> = selections.iter().map(|o| (o.pid, o.birth)).collect();
            let mut rows: Vec<(&(i64, u64), &Proc)> = self
                .procs
                .iter()
                .filter(|(k, p)| {
                    k.0 > 0 && (p.cpu_cores.is_some_and(|c| c > 0.001) || wanted.contains(k))
                })
                .collect();
            rows.sort_by(|a, b| {
                b.1.cpu_cores
                    .unwrap_or(0.0)
                    .partial_cmp(&a.1.cpu_cores.unwrap_or(0.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.0.cmp(b.0))
            });
            let mut kept = 0;
            for (k, p) in rows {
                if kept >= 64 && !wanted.contains(k) {
                    continue;
                }
                kept += 1;
                let id = OwnerIdentity::new(k.0, k.1, "application");
                let owner = match s.owners.iter().position(|o| o.identity == id) {
                    Some(i) => i as i64,
                    None => {
                        s.owners.push(OwnerInfo::new(id, &p.name));
                        s.owners.len() as i64 - 1
                    }
                };
                let live = p.cpu_cores.unwrap_or(0.0).clamp(0.0, cores);
                s.processes.push(ProcessReading {
                    owner,
                    live,
                    rolling: live,
                    gpu_percent: None,
                    memory_bytes: None,
                });
            }
        }
        // Every selected process that is still alive has a row, also with no CPU time in the window
        // or no trace (Mac `publishShared`: `info != nil || memory.status != -2`). So a viewer that
        // sees its echoed selection without a row knows the process ended (Mac 0.15.2: the focus
        // returns to the whole machine), and a quiet live process is never mistaken for an ended one.
        let live_totals = self.rolling.live_totals();
        for id in &selections {
            if s.processes
                .iter()
                .any(|p| s.owners[p.owner as usize].identity == *id)
            {
                continue;
            }
            let Some(p) = self.procs.get(&(id.pid, id.birth)) else {
                continue;
            };
            let owner = match s.owners.iter().position(|o| o.identity == *id) {
                Some(i) => i as i64,
                None => {
                    s.owners.push(OwnerInfo::new(id.clone(), &p.name));
                    s.owners.len() as i64 - 1
                }
            };
            let live = if trace {
                live_totals
                    .get(&OwnerKey::from_identity(id))
                    .copied()
                    .unwrap_or(0.0)
            } else {
                p.cpu_cores.unwrap_or(0.0)
            };
            s.processes.push(ProcessReading {
                owner,
                live: live.clamp(0.0, cores),
                rolling: 0.0,
                gpu_percent: None,
                memory_bytes: None,
            });
        }
        // GPU per process and windows (Mac: gpuProcessWindow.query at the dashboard window).
        let gpu_fresh = last.gpu.is_ok()
            && self.last_gpu_scan > 0
            && t - self.last_gpu_scan.min(t) <= 2_500_000_000;
        let gpu_rows: Vec<GpuProcessReading> = if gpu_fresh {
            self.gpu.query(cont, window)
        } else {
            vec![]
        };
        if gpu_fresh {
            s.gpu_consumers = Some(gpu_rows.iter().take(256).cloned().collect());
            s.gpu_attributed_percent = Some(
                gpu_rows
                    .iter()
                    .map(|r| r.percent)
                    .sum::<f64>()
                    .min(1_000_000.0),
            );
            s.gpu_window_seconds = Some(window);
            s.gpu_windows = Some(
                [1i64, 5, 10, 30]
                    .iter()
                    .map(|sec| {
                        let rows = if *sec == window {
                            gpu_rows.clone()
                        } else {
                            self.gpu.query(cont, *sec)
                        };
                        GpuWindowReading {
                            seconds: *sec,
                            attributed_percent: rows
                                .iter()
                                .map(|r| r.percent)
                                .sum::<f64>()
                                .min(1_000_000.0),
                            consumers: rows.into_iter().take(256).collect(),
                        }
                    })
                    .collect(),
            );
        }
        let gpu_by_owner: HashMap<&OwnerIdentity, f64> =
            gpu_rows.iter().map(|r| (&r.owner, r.percent)).collect();
        // GPU % and memory for every listed process; a selected process that exited is dropped.
        let gone: HashSet<usize> = s
            .processes
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                let id = &s.owners[p.owner as usize].identity;
                selections.contains(id) && !self.procs.contains_key(&(id.pid, id.birth))
            })
            .map(|(i, _)| i)
            .collect();
        let mut i = 0;
        s.processes.retain(|_| {
            i += 1;
            !gone.contains(&(i - 1))
        });
        for p in &mut s.processes {
            let id = &s.owners[p.owner as usize].identity;
            p.gpu_percent = gpu_by_owner.get(id).copied();
            p.memory_bytes = self
                .procs
                .get(&(id.pid, id.birth))
                .map(|x| x.memory)
                .filter(|m| *m > 0 && *m <= 1 << 50);
            p.live = p.live.clamp(0.0, cores);
            p.rolling = p.rolling.clamp(0.0, cores);
        }
        // GPU total, temperatures, sensors.
        s.gpu = last
            .gpu
            .ok()
            .and_then(|g| g.total_percent)
            .and_then(|p| finite(p, 0.0, 100.0));
        // Over the measured scan intervals, ending at the last scan (sample-and-hold at the scan,
        // like the per-process GPU window), not at the sample.
        // Only while the GPU source is current (as the per-process rows): a failed GPU query
        // must age out to "no data", not freeze the last value (review round 2, finding 12).
        s.gpu_rolling = gpu_fresh
            .then(|| {
                self.bins
                    .gpu_window
                    .average(self.last_gpu_scan, window as u64)
            })
            .flatten();
        s.gpu_rolling = crate::readings::percent(s.gpu_rolling).and_then(|x| finite(x, 0.0, 100.0));
        let sensor_age = last.ages_ms.get("sensors").map(|a| a / 1000.0);
        let fresh = sensor_age.is_none_or(|a| a <= (1.5 / self.hz.max(1) as f64).max(1.0));
        if fresh {
            s.cpu_temperature = Self::sensor(last, sys::SensorKind::Cpu);
            s.gpu_temperature = Self::sensor(last, sys::SensorKind::Gpu);
        }
        s.temperature_rolling = self
            .bins
            .temperature_window
            .average(t, 5)
            .and_then(|x| finite(x, -30.0, 150.0));
        s.sensor_age = sensor_age.and_then(|a| finite(a, 0.0, 86400.0));
        s.sensor_coverage = if fresh && !last.sensors.is_empty() {
            1.0
        } else {
            0.0
        };
        s.history = self.bins.readings();
        // Memory (the shared mapping in crate::mapping, the same rows `thermo sensors` prints).
        if let Some(m) = last.memory.ok().filter(|m| m.total > 0) {
            s.memory = Some(MemoryReading {
                used_bytes: crate::mapping::mem_used(m),
                total_bytes: m.total,
            });
            // System RAM the GPUs hold (WDDM shared segment) and their budget for it, opt-in.
            let wddm = view
                .extended_sources
                .then(|| last.gpu.ok())
                .flatten()
                .map(|g| {
                    let hw = || g.adapters.iter().filter(|a| !a.software);
                    (
                        hw().filter_map(|a| a.shared_used).sum::<u64>(),
                        hw().filter_map(|a| a.shared_total).sum::<u64>(),
                    )
                });
            s.memory_breakdown = crate::mapping::memory_breakdown_with_gpu(m, wddm);
        }
        s.trends = Some(self.readings.trends());
        if let Some(d) = last.disks.ok() {
            s.disks = Some(crate::mapping::disk_spaces(d));
        }
        if let Some((w, end)) = &self.top30 {
            let mut w = w.clone();
            w.age_seconds = (cont - end).clamp(0.0, 86400.0);
            if w.validate(host.cores).is_ok() {
                s.top_processes30 = Some(w);
            }
        }
        if view.extended_sources && !self.power_sources.is_empty() {
            let source = self.power_sources.join("+");
            s.power = Some(self.power.snapshot(cont, &source, false));
        }
        Some(s)
    }

    /// The UI's snapshot JSON: the wire snapshot plus UI-local fields the Mac decoder would ignore
    /// (`gpuHotspotTemperature`, `portStatus`). Never sent to another host.
    pub fn ui_json(&self, view: &View, status: &Value) -> Option<Value> {
        let s = self.snapshot(view)?;
        let mut v = serde_json::to_value(&s).ok()?;
        if let Some(last) = &self.last {
            if let Some(h) = Self::sensor(last, sys::SensorKind::GpuHotspot) {
                v["gpuHotspotTemperature"] = json!(h);
            }
            let cpu_gap = last
                .sensor_gaps
                .iter()
                .find(|g| g.kind == sys::SensorKind::Cpu)
                .map(|g| g.reason.clone());
            // UI-only: the non-paged pool (the shared mapping leaves `wired` out) and a single
            // measured power component when the wire's all-components block cannot be formed.
            if let Some(m) = last.memory.ok().filter(|m| m.kernel_nonpaged > 0) {
                v["nonPagedBytes"] = json!(m.kernel_nonpaged);
            }
            let watts = |p: &sys::Avail<sys::PowerReading>| {
                p.ok()
                    .map(|r| r.watts)
                    .filter(|w| w.is_finite() && *w >= 0.0)
            };
            v["localPower"] = json!({"cpu": watts(&last.power.cpu), "gpu": watts(&last.power.gpu)});
            v["portStatus"] = status.clone();
            if let Some(r) = cpu_gap {
                // A missing PawnIO driver gets a link to its site in the CPU card (since build 121).
                if thermo_sys::pawnio_proto::reason_needs_pawnio_driver(&r) {
                    v["portStatus"]["cpuTemperatureNeedsPawnIO"] = json!(true);
                }
                v["portStatus"]["cpuTemperatureReason"] = json!(r);
            }
        }
        Some(v)
    }

    /// The shared snapshot (5 s window), validated with the receiver's rules; None = do not send.
    pub fn shared(
        &mut self,
        selections: &[OwnerIdentity],
        extended: bool,
    ) -> Option<SharedSnapshot> {
        let s = self.snapshot(&View {
            window: 5,
            selections: selections.to_vec(),
            counter_rows: false,
            extended_sources: extended,
        })?;
        let rules = if extended {
            Rules::MAC_0_15
        } else {
            Rules::MAC_0_14
        };
        match s.validate_rules(Some(&self.host_id), rules) {
            Ok(()) => Some(s),
            Err(e) => {
                self.invalid += 1;
                self.last_invalid = serde_json::to_string(&s)
                    .ok()
                    .map(|j| format!("{e}: {}", &j[..j.len().min(60_000)]));
                None
            }
        }
    }

    pub fn core_history(&self, core: usize) -> CoreHistory {
        self.bins.core_history(core)
    }

    pub fn samples(&self, after: Option<&ReadingCursor>, max: usize) -> SamplesReply {
        self.readings
            .samples(after, &self.session, max.min(600), crate::clock::unix_now())
    }
    pub fn minutes(&self, after: Option<f64>, max: usize) -> MinutesReply {
        self.readings
            .minutes(after, max.min(720), crate::clock::unix_now())
    }
    pub fn disks_reply(&self) -> DisksReply {
        self.readings.disks(crate::clock::unix_now())
    }
}

/// Synthetic collector data of the shape a Windows PC produces (tests of this module, the Windows
/// app's sharing tests and the Linux daemon's tests).
#[cfg(any(test, feature = "test-hooks"))]
pub mod fixtures {
    use super::*;
    use std::collections::BTreeMap;
    use sys::*;

    pub fn topology(cores: u32) -> HostTopology {
        HostTopology {
            host_name: "TEST-PC".into(),
            cpu_name: "AMD Ryzen 9 5900X 12-Core Processor".into(),
            os_name: "Windows 11 Pro".into(),
            os_version: "25H2".into(),
            logical_cpus: cores,
            groups: vec![
                CoreGroup {
                    name: "CCD 0".into(),
                    kind: "ccd".into(),
                    ids: (0..cores / 2).collect(),
                    physical_cores: cores / 4,
                    l3_bytes: None,
                },
                CoreGroup {
                    name: "CCD 1".into(),
                    kind: "ccd".into(),
                    ids: (cores / 2..cores).collect(),
                    physical_cores: cores / 4,
                    l3_bytes: None,
                },
            ],
            ..Default::default()
        }
    }

    pub fn sample(seq: u64, t_ns: u64, cores: usize) -> Sample {
        let busy = |i: usize| 10.0 + i as f64;
        let mut ages = BTreeMap::new();
        ages.insert("processes".to_string(), 0.0);
        ages.insert("gpu".to_string(), 0.0);
        ages.insert("sensors".to_string(), 10.0);
        ages.insert("disks".to_string(), 0.0);
        Sample {
            seq,
            t_ns,
            unix_ms: 1_762_000_000_000 + t_ns / 1_000_000,
            interval_ns: (seq > 0).then_some(250_000_000),
            cpu_times: vec![],
            cpu: (seq > 0).then(|| CpuLoad {
                total: CoreLoad {
                    busy: 21.5,
                    ..Default::default()
                },
                cores: (0..cores)
                    .map(|i| CoreLoad {
                        id: i as u32,
                        busy: busy(i),
                        ..Default::default()
                    })
                    .collect(),
                busiest: None,
            }),
            processes: Avail::Ok(vec![
                ProcessInfo {
                    pid: 1234,
                    birth: 1_762_000_000_000_000,
                    name: "game.exe".into(),
                    cpu_percent: Some(150.0),
                    private_working_set: 2 << 30,
                    ..Default::default()
                },
                ProcessInfo {
                    pid: 4,
                    birth: 1_761_000_000_000_000,
                    name: "System".into(),
                    cpu_percent: Some(2.0),
                    private_working_set: 1 << 20,
                    ..Default::default()
                },
            ]),
            gpu: Avail::Ok(GpuSection {
                total_percent: Some(55.0),
                processes: vec![GpuProcess {
                    pid: 1234,
                    birth: Some(1_762_000_000_000_000),
                    name: Some("game.exe".into()),
                    percent: 50.0,
                    ..Default::default()
                }],
                interval_ms: Some(250.0),
                adapters: vec![GpuAdapter {
                    shared_used: Some(1 << 30),
                    shared_total: Some(32 << 30),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            memory: Avail::Ok(Memory {
                total: 64 << 30,
                available: 40 << 30,
                in_use: Some(23 << 30),
                cached: Some(30 << 30),
                free: Some(2 << 30),
                compressed: Some(1 << 28),
                kernel_nonpaged: 1 << 30,
                page_file_used: Some(0),
                ..Default::default()
            }),
            disks: Avail::Ok(vec![Disk {
                mount: "C:\\".into(),
                label: "System".into(),
                fs: "NTFS".into(),
                total: 2 << 40,
                free: 1 << 40,
                used: 1 << 40,
                temperature: Some(55.0),
                physical_disk: Some(0),
                ..Default::default()
            }]),
            sensors: vec![
                Sensor {
                    id: "adl0.8".into(),
                    label: "GPU edge".into(),
                    kind: SensorKind::Gpu,
                    celsius: 61.0,
                    source: "AMD ADL PMLog".into(),
                },
                Sensor {
                    id: "adl0.27".into(),
                    label: "GPU hotspot".into(),
                    kind: SensorKind::GpuHotspot,
                    celsius: 74.0,
                    source: "AMD ADL PMLog".into(),
                },
            ],
            sensor_gaps: vec![SensorGap {
                kind: SensorKind::Cpu,
                label: "CPU".into(),
                reason: "needs the PawnIO driver (not installed or not running)".into(),
            }],
            fans: vec![],
            power: Power {
                cpu: Avail::Ok(PowerReading {
                    watts: 60.0,
                    label: "package".into(),
                    source: "PDH Energy Meter (RAPL via EMI)".into(),
                }),
                gpu: Avail::Ok(PowerReading {
                    watts: 120.0,
                    label: "ASIC".into(),
                    source: "AMD ADL PMLog ASIC_POWER".into(),
                }),
                extra: vec![],
            },
            ages_ms: ages,
            timing_us: BTreeMap::new(),
        }
    }

    /// A frame of the ETW shape: origin not on the grid, owners interned, every CPU = 250 ms.
    pub fn trace_frame(seq: u64, start: u64, cores: usize) -> sys::TraceFrame {
        let owners = vec![
            TraceOwner {
                kind: OwnerKind::Idle,
                pid: 0,
                birth: 0,
                name: "Idle".into(),
            },
            TraceOwner {
                kind: OwnerKind::Application,
                pid: 1234,
                birth: 1_762_000_000_000_000,
                name: "game.exe".into(),
            },
            TraceOwner {
                kind: OwnerKind::System,
                pid: 4,
                birth: 1_761_000_000_000_000,
                name: "System".into(),
            },
            TraceOwner {
                kind: OwnerKind::Dpc,
                pid: 0,
                birth: 0,
                name: "DPC".into(),
            },
            TraceOwner {
                kind: OwnerKind::Unassigned,
                pid: 0,
                birth: 0,
                name: "?".into(),
            },
        ];
        sys::TraceFrame {
            seq,
            start_ns: start,
            end_ns: start + FRAME_NS,
            owners,
            cpus: (0..cores as u32)
                .map(|c| TraceCpu {
                    cpu: c,
                    shares: vec![
                        TraceShare {
                            owner: 1,
                            ns: 100_000_000,
                        },
                        TraceShare {
                            owner: 2,
                            ns: 10_000_000,
                        },
                        TraceShare {
                            owner: 3,
                            ns: 1_000_000,
                        },
                        TraceShare {
                            owner: 4,
                            ns: 1_000_000,
                        },
                        TraceShare {
                            owner: 0,
                            ns: 138_000_000,
                        },
                    ],
                })
                .collect(),
            events: 0,
            lost_events: 0,
            late_events: 0,
            discontinuities: 0,
            unknown_threads: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use sys::*;

    fn model(cores: u32) -> (HostModel, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("thermo-adapter-{}-{}", std::process::id(), cores));
        let mut m = HostModel::new(
            "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into(),
            "TEST-PC".into(),
            dir.clone(),
        );
        m.set_topology(&topology(cores));
        (m, dir)
    }

    fn view(window: i64, sel: Vec<OwnerIdentity>, counter_rows: bool, extended: bool) -> View {
        View {
            window,
            selections: sel,
            counter_rows,
            extended_sources: extended,
        }
    }

    #[test]
    fn counters_only_snapshot_is_valid_for_a_0_14_mac() {
        let (mut m, dir) = model(24);
        m.source = SourceKind::InProcess;
        let base = 1_000_123_456_789u64;
        for i in 0..40u64 {
            m.ingest_sample(
                &sample(i, base + i * 250_000_000, 24),
                500.0 + i as f64 * 0.25,
            );
        }
        let s = m.shared(&[], false).expect("valid shared snapshot");
        s.validate(Some(m.host_id())).unwrap();
        assert!(
            !s.trace_available
                && s.cores.len() == 24
                && s.cores.iter().all(|c| c.shares.is_empty())
        );
        assert_eq!(s.cores[3].live, Some(13.0));
        assert!(s.cores[3].rolling.is_some_and(|r| (r - 13.0).abs() < 1e-9));
        assert!(s.power.is_none(), "power only with extended sources");
        assert!(s
            .memory_breakdown
            .as_ref()
            .unwrap()
            .gpu_limit_source
            .is_none());
        assert_eq!(s.gpu, Some(55.0));
        assert_eq!(s.gpu_temperature, Some(61.0));
        assert!(s.cpu_temperature.is_none());
        assert_eq!(s.disks.as_ref().unwrap()[0].temperature, Some(55.0));
        assert!(
            s.processes.is_empty(),
            "no trace: the shared snapshot lists no processes (Mac)"
        );
        let consumers = s.gpu_consumers.as_ref().unwrap();
        assert_eq!(consumers[0].name, "game.exe");
        // The UI view lists counter rows with memory and GPU.
        let ui = m.snapshot(&view(10, vec![], true, false)).unwrap();
        ui.validate(None).unwrap();
        let game = ui
            .processes
            .iter()
            .find(|p| ui.owners[p.owner as usize].name == "game.exe")
            .unwrap();
        assert!((game.live - 1.5).abs() < 1e-9);
        assert_eq!(game.memory_bytes, Some(2 << 30));
        assert_eq!(game.gpu_percent, Some(50.0));
        let json = m
            .ui_json(
                &view(10, vec![], true, false),
                &json!({"source": "inProcess"}),
            )
            .unwrap();
        assert_eq!(json["gpuHotspotTemperature"], json!(74.0));
        assert_eq!(
            json["portStatus"]["cpuTemperatureReason"],
            json!("needs the PawnIO driver (not installed or not running)")
        );
        // Only a missing driver gets the pawnio.eu link in the CPU card.
        assert_eq!(json["portStatus"]["cpuTemperatureNeedsPawnIO"], json!(true));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trace_frames_off_grid_become_exact_shares() {
        let (mut m, dir) = model(4);
        m.trace_running = true;
        let base = 7_000_000_000_037u64; // QPC ns, nowhere near the grid
        let origin = base + 3_000_000 + 17;
        for i in 0..60u64 {
            m.ingest_sample(
                &sample(i, base + i * 250_000_000, 4),
                100.0 + i as f64 * 0.25,
            );
            if i >= 4 {
                assert!(
                    m.ingest_trace(&trace_frame(i, origin + (i - 4) * FRAME_NS, 4)),
                    "frame {i}"
                );
            }
        }
        assert_eq!(m.trace_counters(), (56, 0));
        assert!(m.trace_available());
        let sel = OwnerIdentity::new(1234, 1_762_000_000_000_000, "application");
        let s = m.shared(std::slice::from_ref(&sel), false).expect("valid");
        assert!(s.trace_available && s.attribution_included);
        assert_eq!(s.span_ns, 5 * SECOND);
        for c in &s.cores {
            assert_eq!(c.shares.iter().map(|x| x.ns).sum::<u64>(), s.span_ns);
        }
        let kinds: HashSet<&str> = s.owners.iter().map(|o| o.identity.kind.as_str()).collect();
        for k in ["application", "system", "idle", "interrupt", "unattributed"] {
            assert!(kinds.contains(k), "{k}");
        }
        let game = s
            .processes
            .iter()
            .find(|p| s.owners[p.owner as usize].identity == sel)
            .unwrap();
        assert!(
            (game.rolling - 1.6).abs() < 1e-9,
            "100 ms of every 250 ms on 4 cores = 1.6 cores"
        );
        assert_eq!(game.memory_bytes, Some(2 << 30));
        assert!(s.trace_end_continuous.unwrap() <= s.sample_continuous + 0.25);
        let top = s.top_processes30.unwrap();
        assert!(top.source.is_none() && top.rows[0].owner.name == "game.exe");
        // History of a core: closed 10 s bins carry attribution.
        let h = m.core_history(2);
        h.validate(4).unwrap();
        assert!(h.bins.iter().any(|b| b.covered_ns > 0));
        // Trace stops: back to counters, still valid.
        m.trace_stopped();
        let s = m.shared(&[], false).unwrap();
        assert!(!s.trace_available);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn extended_sources_power_and_wddm() {
        let (mut m, dir) = model(8);
        for i in 0..40u64 {
            m.ingest_sample(
                &sample(i, 5_000_000_000 + i * 250_000_000, 8),
                50.0 + i as f64 * 0.25,
            );
        }
        assert!(m.shared(&[], true).is_some());
        let s = m.snapshot(&view(5, vec![], false, true)).unwrap();
        let p = s.power.as_ref().unwrap();
        assert_eq!(p.source, "rapl+adl");
        assert!(!p.estimated);
        let v = p.values.unwrap();
        assert!((v.cpu - 60.0).abs() < 1e-9 && (v.gpu - 120.0).abs() < 1e-9);
        assert_eq!(
            s.memory_breakdown
                .as_ref()
                .unwrap()
                .gpu_limit_source
                .as_deref(),
            Some("wddm")
        );
        assert!(
            s.validate_rules(None, Rules::MAC_0_14).is_err(),
            "a 0.14 Mac rejects it"
        );
        s.validate_rules(None, Rules::MAC_0_15).unwrap();
        // Pull API.
        let r = m.samples(None, 600);
        r.validate().unwrap();
        assert!(r.readings.len() >= 8);
        assert!(m.disks_reply().disks.len() == 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn model_tagged(cores: u32, tag: &str) -> (HostModel, PathBuf) {
        let dir = std::env::temp_dir().join(format!("thermo-adapter-{}-{tag}", std::process::id()));
        let mut m = HostModel::new(
            "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into(),
            "TEST-PC".into(),
            dir.clone(),
        );
        m.set_topology(&topology(cores));
        (m, dir)
    }

    fn unavailable() -> Avail<PowerReading> {
        Avail::unavailable("no RAPL counter")
    }

    /// Review finding 3: a missing power component is never a measured 0 W — no block, no total in
    /// the readings, and a component that disappears mid-window restarts the 5 s mean.
    #[test]
    fn missing_power_component_is_not_zero_watts() {
        for (case, cpu_ok, gpu_ok) in [("gpu-only", false, true), ("cpu-only", true, false)] {
            let (mut m, dir) = model_tagged(8, case);
            for i in 0..40u64 {
                let mut x = sample(i, 5_000_000_000 + i * 250_000_000, 8);
                if !cpu_ok {
                    x.power.cpu = unavailable();
                }
                if !gpu_ok {
                    x.power.gpu = unavailable();
                }
                m.ingest_sample(&x, 50.0 + i as f64 * 0.25);
            }
            let s = m.snapshot(&view(5, vec![], false, true)).unwrap();
            assert!(s.power.is_none(), "{case}: no all-components block");
            assert!(
                m.samples(None, 600)
                    .readings
                    .iter()
                    .all(|r| r.power.is_none()),
                "{case}: no partial total"
            );
            let ui = m
                .ui_json(&view(5, vec![], false, true), &json!({}))
                .unwrap();
            assert_eq!(
                ui["localPower"]["cpu"],
                if cpu_ok { json!(60.0) } else { Value::Null },
                "{case}"
            );
            assert_eq!(
                ui["localPower"]["gpu"],
                if gpu_ok { json!(120.0) } else { Value::Null },
                "{case}"
            );
            let _ = std::fs::remove_dir_all(dir);
        }
        // Both measured, then the CPU reading disappears halfway through the 5 s window.
        let (mut m, dir) = model_tagged(8, "power-drop");
        for i in 0..40u64 {
            m.ingest_sample(
                &sample(i, 5_000_000_000 + i * 250_000_000, 8),
                50.0 + i as f64 * 0.25,
            );
        }
        let p = m
            .snapshot(&view(5, vec![], false, true))
            .unwrap()
            .power
            .unwrap();
        assert_eq!(p.values.map(|v| (v.cpu, v.gpu)), Some((60.0, 120.0)));
        for i in 40..50u64 {
            let mut x = sample(i, 5_000_000_000 + i * 250_000_000, 8);
            x.power.cpu = unavailable();
            m.ingest_sample(&x, 50.0 + i as f64 * 0.25);
        }
        let s = m.snapshot(&view(5, vec![], false, true)).unwrap();
        assert!(
            s.power.as_ref().is_none_or(|p| p.values.is_none()),
            "{:?}",
            s.power
        );
        // Measured 0 W stays a measurement.
        let (mut m0, dir0) = model_tagged(8, "power-zero");
        for i in 0..40u64 {
            let mut x = sample(i, 5_000_000_000 + i * 250_000_000, 8);
            if let Avail::Ok(r) = &mut x.power.gpu {
                r.watts = 0.0;
            }
            m0.ingest_sample(&x, 50.0 + i as f64 * 0.25);
        }
        let v = m0
            .snapshot(&view(5, vec![], false, true))
            .unwrap()
            .power
            .unwrap()
            .values
            .unwrap();
        assert_eq!((v.cpu, v.gpu), (60.0, 0.0));
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir0);
    }

    /// Review finding 4: total GPU is a rate over the GPU scan interval; rolling and the 10 s
    /// columns put it in that interval (0 → 100 → 0 at 1/2/4 Hz, across a column boundary).
    #[test]
    fn gpu_total_lands_in_its_measured_interval() {
        for hz in [1u64, 2, 4] {
            let (mut m, dir) = model_tagged(8, &format!("gpu-{hz}"));
            let dt = 1_000_000_000 / hz;
            // Start 4 s before a 10 s boundary; GPU scans once a second, 100 % during [t0+4, t0+8).
            let t0 = 96_000_000_000u64;
            let mut last = None;
            for i in 0..(12 * hz) {
                let t = t0 + i * dt;
                let mut x = sample(i, t, 8);
                x.interval_ns = (i > 0).then_some(dt);
                let on_scan = (t - t0).is_multiple_of(1_000_000_000);
                let sec = (t - t0) / 1_000_000_000; // the scan at `sec` measured [sec-1, sec)
                let busy = (5..=8).contains(&sec);
                let pct = if busy { 100.0 } else { 0.0 };
                if let Avail::Ok(g) = &mut x.gpu {
                    g.total_percent = Some(pct);
                    g.interval_ms = Some(1000.0);
                    g.processes[0].percent = pct;
                }
                x.ages_ms
                    .insert("gpu".into(), ((t - t0) % 1_000_000_000) as f64 / 1e6);
                m.ingest_sample(&x, 100.0 + (t - t0) as f64 / 1e9);
                if on_scan && sec == 8 {
                    let s = m.snapshot(&view(1, vec![], false, false)).unwrap();
                    assert_eq!(s.gpu, Some(100.0), "hz {hz}");
                    assert_eq!(
                        s.gpu_rolling,
                        Some(100.0),
                        "hz {hz}: 1 s rolling of a fully busy second"
                    );
                    let game = s
                        .gpu_windows
                        .as_ref()
                        .unwrap()
                        .iter()
                        .find(|w| w.seconds == 1)
                        .unwrap();
                    assert!((game.consumers[0].percent - 100.0).abs() < 1e-9);
                    let five = m.snapshot(&view(5, vec![], false, false)).unwrap();
                    assert!(
                        (five.gpu_rolling.unwrap() - 80.0).abs() < 1e-9,
                        "hz {hz}: 4 busy of 5 s"
                    );
                }
                last = Some(t);
            }
            let _ = last;
            // Columns: [90,100) holds 0 % except [99,100)? busy = [t0+4, t0+8) = [100, 104) s.
            let h = m.bins.readings();
            let col = |id: u64| h.iter().find(|r| r.id == id).and_then(|r| r.gpu);
            assert_eq!(
                col(9),
                Some(0.0),
                "hz {hz}: nothing busy before the boundary"
            );
            let c10 = col(10).unwrap();
            // [100,108): 4 s busy of the 7 covered seconds so far.
            assert!(
                (c10 - 400.0 / 7.0).abs() < 1e-6,
                "hz {hz}: column 10 = {c10}"
            );
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Review finding 8: snapshot, pull API and the CLI use one mapping for disks and memory.
    #[test]
    fn disks_and_memory_use_the_shared_mapping() {
        let (mut m, dir) = model_tagged(8, "mapping");
        let mut x = sample(1, 5_000_000_000, 8);
        if let Avail::Ok(d) = &mut x.disks {
            d[0].device = Some("Samsung SSD".into());
            d[0].label = "Data".into();
            d.push(Disk {
                mount: "E:\\".into(),
                total: 0,
                ..Default::default()
            });
        }
        m.ingest_sample(&x, 10.0);
        let raw_disks = x.disks.ok().unwrap();
        let raw_mem = x.memory.ok().unwrap();
        let s = m.snapshot(&view(5, vec![], false, false)).unwrap();
        assert_eq!(
            s.disks.as_ref().unwrap(),
            &crate::mapping::disk_spaces(raw_disks)
        );
        assert_eq!(s.disks.as_ref().unwrap()[0].name, "Samsung SSD");
        assert_eq!(
            m.disks_reply().disks,
            crate::mapping::disk_spaces(raw_disks)
        );
        assert_eq!(
            s.memory_breakdown,
            crate::mapping::memory_breakdown(raw_mem)
        );
        assert_eq!(
            s.memory.unwrap().used_bytes,
            crate::mapping::mem_used(raw_mem)
        );
        let ui = m
            .ui_json(&view(5, vec![], false, false), &json!({}))
            .unwrap();
        assert_eq!(ui["nonPagedBytes"], json!(1u64 << 30));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn gpu_sample(i: u64, t: u64, age_ms: f64, pct: Option<f64>) -> Sample {
        let mut x = sample(i, t, 8);
        x.interval_ns = Some(250_000_000);
        match pct {
            Some(p) => {
                if let Avail::Ok(g) = &mut x.gpu {
                    g.total_percent = Some(p);
                    g.interval_ms = Some(1000.0);
                    g.processes[0].percent = p;
                }
            }
            None => x.gpu = Avail::unavailable("GPU query failed"),
        }
        x.ages_ms.insert("gpu".into(), age_ms);
        x
    }

    /// Review round 2, finding 11: a held copy of one GPU scan whose reconstructed time moved by a
    /// millisecond is the same scan — counted once in rolling and history.
    #[test]
    fn held_gpu_scan_with_jittered_age_counts_once() {
        let (mut m, dir) = model_tagged(8, "gpu-jitter");
        let seq = [
            (9_990_000_000u64, 0.0, 100.0),
            (10_240_000_000, 249.0, 100.0), // the same scan, held, 1 ms "later"
            (10_990_000_000, 0.0, 0.0),
        ];
        for (i, (t, age, pct)) in seq.iter().enumerate() {
            m.ingest_sample(
                &gpu_sample(i as u64, *t, *age, Some(*pct)),
                10.0 + *t as f64 / 1e9,
            );
        }
        let s = m.snapshot(&view(5, vec![], false, false)).unwrap();
        let total = s.gpu_rolling.unwrap();
        assert!((total - 50.0).abs() < 1e-6, "total rolling {total}");
        let five = s
            .gpu_windows
            .as_ref()
            .unwrap()
            .iter()
            .find(|w| w.seconds == 5)
            .unwrap();
        assert!(
            (five.consumers[0].percent - total).abs() < 0.1,
            "process {} vs total {total}",
            five.consumers[0].percent
        );
        let covered: f64 = m.bins.bins().map(|b| b.gpu_weight).sum();
        assert!(
            (covered - 2.0).abs() < 1e-9,
            "history covers {covered} s, not 2"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Review round 2, finding 12: GPU queries failing for longer than 2.5 s leave no rolling GPU
    /// value, and after recovery the old busy load is not averaged in.
    #[test]
    fn gpu_rolling_ages_out_and_restarts() {
        let (mut m, dir) = model_tagged(8, "gpu-expire");
        let t0 = 50_000_000_000u64;
        let mut i = 0u64;
        let mut at = |m: &mut HostModel, t: u64, age: f64, pct: Option<f64>| {
            m.ingest_sample(&gpu_sample(i, t, age, pct), 10.0 + t as f64 / 1e9);
            i += 1;
        };
        at(&mut m, t0, 0.0, Some(100.0));
        at(&mut m, t0 + 1_000_000_000, 0.0, Some(100.0));
        assert_eq!(
            m.snapshot(&view(5, vec![], false, false))
                .unwrap()
                .gpu_rolling,
            Some(100.0)
        );
        for k in 1..=160u64 {
            at(&mut m, t0 + 1_000_000_000 + k * 250_000_000, 0.0, None);
        }
        let s = m.snapshot(&view(5, vec![], false, false)).unwrap();
        assert_eq!(
            (s.gpu, s.gpu_rolling, s.gpu_consumers.is_some()),
            (None, None, false)
        );
        // Recovery after a 3 s outage (short enough for the old busy second to sit inside 5 s).
        let (mut m2, dir2) = model_tagged(8, "gpu-recover");
        let mut j = 0u64;
        let mut at2 = |m: &mut HostModel, t: u64, pct: Option<f64>| {
            m.ingest_sample(&gpu_sample(j, t, 0.0, pct), 10.0 + t as f64 / 1e9);
            j += 1;
        };
        at2(&mut m2, t0, Some(100.0));
        at2(&mut m2, t0 + 1_000_000_000, Some(100.0));
        for k in 1..=12u64 {
            at2(&mut m2, t0 + 1_000_000_000 + k * 250_000_000, None);
        }
        at2(&mut m2, t0 + 5_000_000_000, Some(0.0));
        let s = m2.snapshot(&view(5, vec![], false, false)).unwrap();
        assert_eq!(
            s.gpu_rolling,
            Some(0.0),
            "no stale busy load after recovery"
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    /// Mac 0.15.2 (focused process ended): a selected process that is alive always has a row —
    /// quiet (no CPU in the window), without trace, and in the shared snapshot — and an ended one
    /// has none while its selection is still echoed, which is how a viewer confirms the end.
    #[test]
    fn selected_process_row_means_alive() {
        let (mut m, dir) = model_tagged(4, "focus-gone");
        let quiet = OwnerIdentity::new(4, 1_761_000_000_000_000, "application"); // "System" row in the scan, no trace time as an app
        m.trace_running = true;
        let base = 7_000_000_000_037u64;
        for i in 0..20u64 {
            m.ingest_sample(
                &sample(i, base + i * 250_000_000, 4),
                100.0 + i as f64 * 0.25,
            );
            if i >= 4 {
                assert!(m.ingest_trace(&trace_frame(i, base + 3_000_017 + (i - 4) * FRAME_NS, 4)));
            }
        }
        for extended in [false, true] {
            let s = m.shared(std::slice::from_ref(&quiet), extended).unwrap();
            assert!(s.selections.contains(&quiet));
            let row = s
                .processes
                .iter()
                .find(|p| s.owners[p.owner as usize].identity == quiet);
            assert!(row.is_some(), "quiet live selection keeps its row");
        }
        // Counters only (trace off): the row is still there.
        m.trace_stopped();
        let s = m.shared(std::slice::from_ref(&quiet), false).unwrap();
        assert!(s
            .processes
            .iter()
            .any(|p| s.owners[p.owner as usize].identity == quiet));
        // The process ends: next scans do not list it; the selection is echoed without a row.
        for i in 20..30u64 {
            let mut x = sample(i, base + i * 250_000_000, 4);
            if let Avail::Ok(list) = &mut x.processes {
                list.retain(|p| p.pid != 4);
            }
            m.ingest_sample(&x, 100.0 + i as f64 * 0.25);
        }
        let s = m.shared(std::slice::from_ref(&quiet), false).unwrap();
        assert!(s.selections.contains(&quiet));
        assert!(
            !s.processes
                .iter()
                .any(|p| s.owners[p.owner as usize].identity == quiet),
            "ended: no row"
        );
        let ui = m
            .snapshot(&view(10, vec![quiet.clone()], true, true))
            .unwrap();
        assert!(!ui
            .processes
            .iter()
            .any(|p| ui.owners[p.owner as usize].identity == quiet));
        let _ = std::fs::remove_dir_all(dir);
    }
}

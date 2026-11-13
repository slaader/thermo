//! Realistic simulator of the test PC (DESKTOP-P9D6A8S: Ryzen 9 5900X, 24 logical CPUs in two
//! CCDs, Radeon RX 6900 XT, 64 GB, disks C/D/E/G). It plays the role of the collector service:
//! a scheduler-event ledger in 250 ms frames (like `thermo-trace` / ETW CSwitch), counters at the
//! sample rate, 10 s history bins, 10 min trends. Output is JSON in the exact `SharedSnapshot`
//! wire shape, so the real source can replace it without any UI change.
//!
//! Accounting follows the Mac rules: per core, applications + system + interrupt + idle +
//! unattributed are disjoint and sum to the frame exactly; nothing is double counted.
//! CPU temperature is not produced (the PC has no CPU sensor without a kernel driver); the UI
//! shows the honest "unavailable" state.

use crate::source::{valid_rate, valid_window, DataSource, Selection};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const FRAME_NS: u64 = 250_000_000;
const FRAMES_PER_SECOND: u64 = 4;
const BIN_FRAMES: u64 = 40; // 10 s
const MAX_FRAMES: usize = 120; // 30 s rolling window
const HISTORY_BINS: usize = 30;
const TREND_POINTS: usize = 60;
const PREFILL_SECONDS: u64 = 600;
const CORES: usize = 24;
const GIB: f64 = 1_073_741_824.0;

pub const HOST_ID: &str = "6B1E5C2A-3F47-4D8E-9A61-0C5D7E2F9B14";
pub const HOST_NAME: &str = "DESKTOP-P9D6A8S";

#[derive(Clone)]
struct Owner {
    pid: i64,
    birth: u64,
    kind: &'static str,
    name: String,
}

const IDLE: u32 = 0;
const SYSTEM: u32 = 1;
const INTERRUPT: u32 = 2;
const UNATTRIBUTED: u32 = 3;
const OTHER: u32 = 4;

struct Thread {
    weight: f64,
    core: usize,
}

struct Proc {
    owner: u32,
    base: f64,
    vol: f64,
    tau: f64,
    ou: f64,
    burst: u32,
    burst_rate: f64,
    gpu_base: f64,
    gpu_ou: f64,
    mem: f64,
    mem_readable: bool,
    prefer_ccd0: bool,
    threads: Vec<Thread>,
    ends_at: Option<u64>,
}

#[derive(Default)]
struct Frame {
    /// Per core: (owner, ns), summing to FRAME_NS exactly.
    cores: Vec<Vec<(u32, u64)>>,
    busy: Vec<f64>,
    gpu: Vec<(u32, f64)>,
    gpu_total: f64,
    edge: f64,
    hotspot: f64,
}

#[derive(Default, Clone)]
struct Stat {
    sum: f64,
    n: f64,
    max: f64,
}
impl Stat {
    fn add(&mut self, v: f64) {
        if self.n == 0.0 || v > self.max {
            self.max = v;
        }
        self.sum += v;
        self.n += 1.0;
    }
    fn mean(&self) -> Option<f64> {
        (self.n > 0.0).then(|| self.sum / self.n)
    }
}

struct Bin {
    id: u64,
    frames: u64,
    cpu: Stat,
    gpu: Stat,
    temp: Stat,
    load: Vec<Stat>,
    /// Per core owner → ns; compacted to the top 12 applications + "other" when the bin closes.
    shares: Vec<BTreeMap<u32, u64>>,
    closed: bool,
}

struct TrendBin {
    t: u64,
    seconds: u32,
    cpu: Stat,
    gpu: Stat,
    mem: Stat,
}

struct Second {
    frames: u64,
    cpu: f64,
    gpu: f64,
    mem: f64,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn normal(&mut self) -> f64 {
        let u = self.unit().max(1e-12);
        let v = self.unit();
        (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

pub struct Simulator {
    rng: Rng,
    start: Instant,
    live_frames: u64,
    /// Frames generated so far, prefill included; frame k ends at t0 + (k+1)/4 s.
    frame_count: u64,
    t0_unix: f64,
    t0_continuous: f64,
    owners: Vec<Owner>,
    procs: Vec<Proc>,
    frames: VecDeque<Frame>,
    bins: VecDeque<Bin>,
    trends: VecDeque<TrendBin>,
    second: Second,
    window: u32,
    hz: u32,
    selection: Option<Selection>,
    sequence: u64,
    session: String,
    boot_filetime: u64,
    edge: f64,
    next_job: u64,
    cached: f64,
    disks: Vec<Value>,
}

/// name, pid, cores, volatility, thread weights, prefers CCD 0, GPU %, memory MB (None = protected).
type Spec = (
    &'static str,
    i64,
    f64,
    f64,
    &'static [f64],
    bool,
    f64,
    Option<f64>,
);
const SPECS: &[Spec] = &[
    (
        "LegionTD2.exe",
        14872,
        1.55,
        0.28,
        &[0.50, 0.18, 0.12, 0.08, 0.07, 0.05],
        true,
        61.0,
        Some(3150.0),
    ),
    (
        "chrome.exe",
        11240,
        0.20,
        0.55,
        &[0.5, 0.3, 0.2],
        false,
        0.0,
        Some(412.0),
    ),
    (
        "chrome.exe",
        11816,
        0.07,
        0.45,
        &[0.6, 0.4],
        false,
        4.2,
        Some(690.0),
    ),
    (
        "chrome.exe",
        12644,
        0.11,
        0.85,
        &[0.7, 0.3],
        false,
        0.0,
        Some(905.0),
    ),
    (
        "chrome.exe",
        13020,
        0.03,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(236.0),
    ),
    (
        "chrome.exe",
        13388,
        0.015,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(158.0),
    ),
    (
        "chrome.exe",
        15904,
        0.01,
        1.0,
        &[1.0],
        false,
        0.0,
        Some(97.0),
    ),
    (
        "Code.exe",
        9876,
        0.06,
        0.7,
        &[0.6, 0.4],
        false,
        0.4,
        Some(498.0),
    ),
    (
        "Code.exe",
        10232,
        0.09,
        0.9,
        &[0.5, 0.5],
        false,
        0.0,
        Some(1210.0),
    ),
    (
        "Code.exe",
        10544,
        0.02,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(312.0),
    ),
    (
        "dwm.exe",
        1532,
        0.05,
        0.4,
        &[0.7, 0.3],
        false,
        2.6,
        Some(168.0),
    ),
    (
        "explorer.exe",
        6380,
        0.015,
        0.8,
        &[0.6, 0.4],
        false,
        0.2,
        Some(214.0),
    ),
    (
        "thermo-service.exe",
        4120,
        0.028,
        0.15,
        &[0.7, 0.3],
        false,
        0.0,
        Some(38.0),
    ),
    (
        "thermo-app.exe",
        16212,
        0.012,
        0.3,
        &[1.0],
        false,
        0.1,
        Some(52.0),
    ),
    (
        "msedgewebview2.exe",
        16320,
        0.008,
        0.6,
        &[1.0],
        false,
        0.1,
        Some(96.0),
    ),
    (
        "msedgewebview2.exe",
        16388,
        0.004,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(61.0),
    ),
    (
        "Discord.exe",
        7712,
        0.035,
        0.7,
        &[0.6, 0.4],
        false,
        0.5,
        Some(385.0),
    ),
    (
        "Discord.exe",
        7804,
        0.012,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(248.0),
    ),
    (
        "Discord.exe",
        8020,
        0.006,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(132.0),
    ),
    (
        "steam.exe",
        5560,
        0.018,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(196.0),
    ),
    (
        "steamwebhelper.exe",
        5904,
        0.01,
        0.8,
        &[1.0],
        false,
        0.3,
        Some(231.0),
    ),
    (
        "steamwebhelper.exe",
        6012,
        0.004,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(118.0),
    ),
    (
        "Spotify.exe",
        8840,
        0.025,
        0.5,
        &[0.7, 0.3],
        false,
        0.3,
        Some(274.0),
    ),
    (
        "MsMpEng.exe",
        4460,
        0.03,
        1.2,
        &[0.5, 0.5],
        false,
        0.0,
        Some(290.0),
    ),
    (
        "svchost.exe",
        1284,
        0.012,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(34.0),
    ),
    (
        "svchost.exe",
        1420,
        0.006,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(22.0),
    ),
    (
        "svchost.exe",
        2216,
        0.008,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(41.0),
    ),
    (
        "svchost.exe",
        2804,
        0.003,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(18.0),
    ),
    (
        "svchost.exe",
        3396,
        0.004,
        0.8,
        &[1.0],
        false,
        0.0,
        Some(27.0),
    ),
    (
        "SearchHost.exe",
        9120,
        0.004,
        0.9,
        &[1.0],
        false,
        0.0,
        Some(148.0),
    ),
    (
        "RuntimeBroker.exe",
        8312,
        0.002,
        0.9,
        &[1.0],
        false,
        0.0,
        Some(26.0),
    ),
    ("csrss.exe", 1012, 0.006, 0.6, &[1.0], false, 0.0, None),
    ("lsass.exe", 1096, 0.003, 0.6, &[1.0], false, 0.0, None),
    (
        "audiodg.exe",
        12048,
        0.012,
        0.3,
        &[1.0],
        false,
        0.0,
        Some(31.0),
    ),
    (
        "WindowsTerminal.exe",
        14120,
        0.008,
        0.7,
        &[1.0],
        false,
        0.1,
        Some(118.0),
    ),
    (
        "pwsh.exe",
        14388,
        0.002,
        0.9,
        &[1.0],
        false,
        0.0,
        Some(96.0),
    ),
    (
        "RadeonSoftware.exe",
        7040,
        0.006,
        0.6,
        &[1.0],
        false,
        0.2,
        Some(164.0),
    ),
    (
        "atieclxx.exe",
        3604,
        0.002,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(12.0),
    ),
    (
        "ctfmon.exe",
        7280,
        0.002,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(18.0),
    ),
    (
        "sihost.exe",
        6104,
        0.002,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(30.0),
    ),
    (
        "StartMenuExperienceHost.exe",
        7524,
        0.001,
        0.6,
        &[1.0],
        false,
        0.0,
        Some(88.0),
    ),
    (
        "OneDrive.exe",
        9300,
        0.004,
        0.9,
        &[1.0],
        false,
        0.0,
        Some(102.0),
    ),
    (
        "Memory Compression",
        2112,
        0.004,
        0.8,
        &[1.0],
        false,
        0.0,
        None,
    ),
    ("Registry", 132, 0.001, 0.6, &[1.0], false, 0.0, None),
];

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(1.8e9)
}

fn put<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(v) = value {
        map.insert(key.to_string(), v.into());
    }
}

impl Simulator {
    pub fn new() -> Self {
        Self::at(unix_now())
    }

    /// The simulator as started at Unix time `now` (the seed derives from it): deterministic.
    pub(crate) fn at(now: f64) -> Self {
        let seed = (now * 1e6) as u64 | 1;
        let prefill = PREFILL_SECONDS * FRAMES_PER_SECOND;
        // Frame ends on a 250 ms grid aligned with Unix time, so a 10 s bin has exactly 40 frames.
        let aligned = (now * 4.0).floor() / 4.0;
        let t0_unix = aligned - prefill as f64 / 4.0;
        let boot_filetime = ((now - 3.0 * 3600.0 + 11_644_473_600.0) * 1e7) as u64;
        let mut sim = Simulator {
            rng: Rng(seed ^ 0x9E37_79B9_7F4A_7C15),
            start: Instant::now(),
            live_frames: 0,
            frame_count: 0,
            t0_unix,
            t0_continuous: 9_000.0 - prefill as f64 / 4.0,
            owners: vec![
                Owner {
                    pid: 0,
                    birth: 0,
                    kind: "idle",
                    name: "Idle".into(),
                },
                Owner {
                    pid: 4,
                    birth: 0,
                    kind: "system",
                    name: "System".into(),
                },
                Owner {
                    pid: 0,
                    birth: 0,
                    kind: "interrupt",
                    name: "Hardware interrupt".into(),
                },
                Owner {
                    pid: -1,
                    birth: 0,
                    kind: "unattributed",
                    name: "Unattributed".into(),
                },
                Owner {
                    pid: -2,
                    birth: 0,
                    kind: "other",
                    name: "Ostatní aplikace".into(),
                },
            ],
            procs: Vec::new(),
            frames: VecDeque::with_capacity(MAX_FRAMES + 1),
            bins: VecDeque::with_capacity(HISTORY_BINS + 1),
            trends: VecDeque::with_capacity(TREND_POINTS + 1),
            second: Second {
                frames: 0,
                cpu: 0.0,
                gpu: 0.0,
                mem: 0.0,
            },
            window: 10,
            hz: 4,
            selection: None,
            sequence: 0,
            session: String::new(),
            boot_filetime,
            edge: 52.0,
            next_job: 0,
            cached: 17.5 * GIB,
            disks: Vec::new(),
        };
        sim.session = sim.uuid();
        for (i, spec) in SPECS.iter().enumerate() {
            let birth = boot_filetime + (spec.1 as u64) * 1_000_003 + i as u64 * 7_919;
            sim.spawn(spec, birth, None);
        }
        sim.next_job = 90 * FRAMES_PER_SECOND;
        sim.disks = disks();
        for _ in 0..prefill {
            sim.frame();
        }
        sim
    }

    fn uuid(&mut self) -> String {
        let a = self.rng.next();
        let b = self.rng.next();
        format!(
            "{:08X}-{:04X}-4{:03X}-{:04X}-{:012X}",
            a >> 32,
            (a >> 16) & 0xFFFF,
            a & 0xFFF,
            ((b >> 48) & 0x3FFF) | 0x8000,
            b & 0xFFFF_FFFF_FFFF
        )
    }

    fn spawn(&mut self, spec: &Spec, birth: u64, ends_at: Option<u64>) {
        let (name, pid, base, vol, weights, ccd0, gpu, mem) = *spec;
        let owner = self.owners.len() as u32;
        self.owners.push(Owner {
            pid,
            birth,
            kind: "application",
            name: name.to_string(),
        });
        let threads = weights
            .iter()
            .map(|w| Thread {
                weight: *w,
                core: if ccd0 {
                    self.rng.below(12)
                } else {
                    self.rng.below(CORES)
                },
            })
            .collect();
        self.procs.push(Proc {
            owner,
            base,
            vol,
            tau: if base > 1.0 { 4.0 } else { 2.0 },
            ou: 0.0,
            burst: 0,
            burst_rate: if name == "MsMpEng.exe" || name == "SearchHost.exe" {
                1.0 / 600.0
            } else {
                1.0 / 12_000.0
            },
            gpu_base: gpu,
            gpu_ou: 0.0,
            mem: mem.unwrap_or(0.0) * 1_048_576.0,
            mem_readable: mem.is_some(),
            prefer_ccd0: ccd0,
            threads,
            ends_at,
        });
    }

    /// A build that starts every few minutes: new identities (PID + creation time), 6–8 cores for
    /// ~18 s, then exit. Exercises process churn, migration and the "process gone" focus state.
    fn maybe_spawn_job(&mut self) {
        if self.frame_count < self.next_job {
            return;
        }
        let pid = 20_000 + self.rng.below(30_000) as i64;
        let birth = self.boot_filetime + (self.frame_count as f64 * 2_500_000.0) as u64 + 13;
        let end = self.frame_count + 18 * FRAMES_PER_SECOND;
        self.spawn(
            &("cargo.exe", pid, 0.04, 0.5, &[1.0], false, 0.0, Some(38.0)),
            birth,
            Some(end),
        );
        self.spawn(
            &(
                "rustc.exe",
                pid + 8,
                6.8,
                0.25,
                &[0.11, 0.11, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.09, 0.09],
                false,
                0.0,
                Some(1450.0),
            ),
            birth + 40_000,
            Some(end),
        );
        self.next_job = self.frame_count + (150 + self.rng.below(90) as u64) * FRAMES_PER_SECOND;
    }

    /// One 250 ms scheduler frame.
    fn frame(&mut self) {
        let dt = 0.25;
        self.maybe_spawn_job();
        let frame_index = self.frame_count;
        self.procs
            .retain(|p| p.ends_at.is_none_or(|e| frame_index < e));

        let mut demand: Vec<Vec<(u32, f64)>> = vec![Vec::new(); CORES];
        let mut load_by_core = [0.0f64; CORES];
        let mut gpu = Vec::new();
        let mut gpu_sum = 0.0;
        for p in self.procs.iter_mut() {
            p.ou += -p.ou * dt / p.tau + 0.6 * dt.sqrt() * self.rng.normal();
            if p.burst > 0 {
                p.burst -= 1;
            } else if self.rng.unit() < p.burst_rate {
                p.burst = 8 + self.rng.below(40) as u32;
            }
            let mut load = (p.base * (1.0 + p.vol * p.ou)).max(0.0);
            if p.burst > 0 {
                load += 0.12 + p.base * 2.0;
            }
            for t in p.threads.iter_mut() {
                let heavy = t.weight * load > 0.3;
                if self.rng.unit() < if heavy { 0.02 } else { 0.08 } {
                    // Scheduler-ish choice: the least loaded of three candidates.
                    let range = if p.prefer_ccd0 { 12 } else { CORES };
                    let mut best = self.rng.below(range);
                    for _ in 0..2 {
                        let c = self.rng.below(range);
                        if load_by_core[c] < load_by_core[best] {
                            best = c;
                        }
                    }
                    t.core = best;
                }
                let share = (t.weight * load).min(1.0);
                if share > 0.0 {
                    load_by_core[t.core] += share;
                    demand[t.core].push((p.owner, share));
                }
            }
            if p.gpu_base > 0.0 {
                p.gpu_ou += -p.gpu_ou * dt / 3.0 + 0.5 * dt.sqrt() * self.rng.normal();
                let g = (p.gpu_base * (1.0 + 0.15 * p.gpu_ou)).max(0.0);
                gpu_sum += g;
                gpu.push((p.owner, g));
            }
        }
        if gpu_sum > 99.0 {
            let k = 99.0 / gpu_sum;
            gpu.iter_mut().for_each(|g| g.1 *= k);
            gpu_sum = 99.0;
        }
        let gpu_total = (gpu_sum + 0.4 * self.rng.normal().abs()).min(100.0);

        let lost = if self.rng.unit() < 1.0 / 360.0 {
            Some(self.rng.below(CORES))
        } else {
            None
        };
        let mut cores = Vec::with_capacity(CORES);
        let mut busy = Vec::with_capacity(CORES);
        for (c, apps) in demand.iter().enumerate() {
            let frame = FRAME_NS as f64;
            let system = frame * (0.004 + 0.008 * self.rng.unit());
            let irq = frame
                * match c {
                    0 => 0.006,
                    1..=3 => 0.0018,
                    _ => 0.0004,
                }
                * (1.0 + gpu_total / 100.0);
            // An injected loss is reserved before the apps are scaled (review round 2, finding
            // 13: it used to be added on top of a saturated core, more than 250 ms per frame).
            let lost_ns = if lost == Some(c) {
                (frame * (0.02 + 0.06 * self.rng.unit())).round()
            } else {
                0.0
            };
            let app_total: f64 = apps.iter().map(|a| a.1).sum::<f64>() * frame;
            let room = frame * 0.995 - system - irq - lost_ns;
            let scale = if app_total > room {
                room / app_total
            } else {
                1.0
            };
            let mut row: Vec<(u32, u64)> = Vec::with_capacity(apps.len() + 4);
            let mut merged: BTreeMap<u32, f64> = BTreeMap::new();
            for (o, s) in apps {
                *merged.entry(*o).or_default() += s * frame * scale;
            }
            for (o, ns) in merged {
                row.push((o, ns.round() as u64));
            }
            row.push((SYSTEM, system.round() as u64));
            row.push((INTERRUPT, irq.round() as u64));
            if lost_ns > 0.0 {
                row.push((UNATTRIBUTED, lost_ns as u64));
            }
            // Integer rows must sum to exactly one frame: rounding can still overshoot by a few ns,
            // which comes off the largest row.
            let mut used: u64 = row.iter().map(|r| r.1).sum();
            if used > FRAME_NS {
                if let Some(big) = row.iter_mut().max_by_key(|r| r.1) {
                    big.1 -= (used - FRAME_NS).min(big.1);
                }
                used = row.iter().map(|r| r.1).sum();
            }
            if used < FRAME_NS {
                row.push((IDLE, FRAME_NS - used));
            }
            busy.push((used as f64 / frame * 100.0).min(100.0));
            cores.push(row);
        }

        let target = 36.0 + 0.40 * gpu_total;
        self.edge += (target - self.edge) * dt / 18.0 + 0.12 * self.rng.normal();
        let hotspot = self.edge + 6.0 + 0.16 * gpu_total + 0.3 * self.rng.normal();
        for p in self.procs.iter_mut() {
            p.mem *= 1.0 + 0.0004 * self.rng.normal();
        }
        self.cached = (self.cached + 2e6 * self.rng.normal()).clamp(14.0 * GIB, 20.0 * GIB);

        let frame = Frame {
            cores,
            busy,
            gpu,
            gpu_total,
            edge: self.edge,
            hotspot,
        };
        self.account(&frame);
        self.frames.push_back(frame);
        if self.frames.len() > MAX_FRAMES {
            self.frames.pop_front();
        }
        self.frame_count += 1;
    }

    fn frame_end_unix(&self, frame: u64) -> f64 {
        self.t0_unix + (frame + 1) as f64 / 4.0
    }

    fn memory_used(&self) -> f64 {
        6.4 * GIB + self.procs.iter().map(|p| p.mem).sum::<f64>()
    }

    /// History bins, trend points and the one-second accumulator.
    fn account(&mut self, f: &Frame) {
        let end = self.frame_end_unix(self.frame_count);
        let bin_id = ((end - 0.125) / 10.0).floor() as u64;
        if self.bins.back().is_none_or(|b| b.id != bin_id) {
            if let Some(last) = self.bins.back_mut() {
                compact(last);
            }
            self.bins.push_back(Bin {
                id: bin_id,
                frames: 0,
                cpu: Stat::default(),
                gpu: Stat::default(),
                temp: Stat::default(),
                load: vec![Stat::default(); CORES],
                shares: vec![BTreeMap::new(); CORES],
                closed: false,
            });
            if self.bins.len() > HISTORY_BINS {
                self.bins.pop_front();
            }
        }
        let cpu = f.busy.iter().sum::<f64>() / CORES as f64;
        let bin = self.bins.back_mut().expect("bin");
        bin.frames += 1;
        bin.cpu.add(cpu);
        bin.gpu.add(f.gpu_total);
        bin.temp.add(f.edge);
        for (c, row) in f.cores.iter().enumerate() {
            bin.load[c].add(f.busy[c]);
            for (o, ns) in row {
                *bin.shares[c].entry(*o).or_default() += ns;
            }
        }
        if bin.frames >= BIN_FRAMES {
            compact(bin);
        }

        let mem = self.memory_used();
        self.second.frames += 1;
        self.second.cpu += cpu;
        self.second.gpu += f.gpu_total;
        self.second.mem += mem;
        if self.second.frames == FRAMES_PER_SECOND {
            let n = FRAMES_PER_SECOND as f64;
            let (c, g, m) = (
                self.second.cpu / n,
                self.second.gpu / n,
                self.second.mem / n,
            );
            self.second = Second {
                frames: 0,
                cpu: 0.0,
                gpu: 0.0,
                mem: 0.0,
            };
            let t = ((end - 0.5) / 10.0).floor() as u64 * 10;
            if self.trends.back().is_none_or(|p| p.t != t) {
                self.trends.push_back(TrendBin {
                    t,
                    seconds: 0,
                    cpu: Stat::default(),
                    gpu: Stat::default(),
                    mem: Stat::default(),
                });
                if self.trends.len() > TREND_POINTS {
                    self.trends.pop_front();
                }
            }
            let p = self.trends.back_mut().expect("trend");
            p.seconds = (p.seconds + 1).min(10);
            p.cpu.add(c);
            p.gpu.add(g);
            p.mem.add(m);
        }
    }

    /// Real time drives the frame clock: one frame per 250 ms since start.
    fn catch_up(&mut self) {
        let due = (self.start.elapsed().as_millis() / 250) as u64;
        let mut steps = due.saturating_sub(self.live_frames);
        if steps > MAX_FRAMES as u64 {
            // Long stall (sleep): skip ahead instead of replaying minutes of frames.
            let skip = steps - MAX_FRAMES as u64;
            self.t0_unix += skip as f64 / 4.0;
            self.t0_continuous += skip as f64 / 4.0;
            self.live_frames += skip;
            steps = MAX_FRAMES as u64;
        }
        for _ in 0..steps {
            self.frame();
            self.live_frames += 1;
        }
    }

    fn owner_json(&self, o: u32) -> Value {
        let w = &self.owners[o as usize];
        json!({"identity": {"pid": w.pid, "birth": w.birth, "kind": w.kind}, "name": w.name})
    }

    fn identity_json(&self, o: u32) -> Value {
        let w = &self.owners[o as usize];
        json!({"pid": w.pid, "birth": w.birth, "kind": w.kind})
    }

    fn selected_owner(&self) -> Option<u32> {
        let s = self.selection?;
        self.owners
            .iter()
            .position(|o| o.kind == "application" && o.pid == s.pid && o.birth == s.birth)
            .map(|i| i as u32)
    }

    fn gpu_window(&self, seconds: u32) -> (Vec<(u32, f64)>, f64) {
        let n = (seconds as usize * 4).min(self.frames.len()).max(1);
        let mut sums: HashMap<u32, f64> = HashMap::new();
        for f in self.frames.iter().rev().take(n) {
            for (o, g) in &f.gpu {
                *sums.entry(*o).or_default() += g;
            }
        }
        let mut rows: Vec<(u32, f64)> = sums
            .into_iter()
            .map(|(o, s)| (o, s / n as f64))
            .filter(|r| r.1 > 0.0)
            .collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let total = rows.iter().map(|r| r.1).sum();
        (rows, total)
    }

    fn snapshot(&mut self) -> Value {
        self.sequence += 1;
        let window = self.window;
        let n = (window as usize * 4).min(self.frames.len());
        let span = n as u64 * FRAME_NS;
        let recent: Vec<&Frame> = self.frames.iter().rev().take(n).collect();
        let last = self.frames.back().expect("prefilled");
        let per_sample = (4 / self.hz).max(1) as usize;
        let selected = self.selected_owner();
        let alive: HashMap<u32, &Proc> = self.procs.iter().map(|p| (p.owner, p)).collect();

        // Owner table in first-use order, like the Mac publisher.
        let mut index: HashMap<u32, usize> = HashMap::new();
        let mut owners: Vec<Value> = Vec::new();
        let mut owner = |o: u32, owners: &mut Vec<Value>| -> usize {
            *index.entry(o).or_insert_with(|| {
                owners.push(self.owner_json(o));
                owners.len() - 1
            })
        };

        // Window totals per core and per application.
        let mut per_core: Vec<BTreeMap<u32, u64>> = vec![BTreeMap::new(); CORES];
        let mut totals: HashMap<u32, u64> = HashMap::new();
        for f in &recent {
            for (c, row) in f.cores.iter().enumerate() {
                for (o, ns) in row {
                    *per_core[c].entry(*o).or_default() += ns;
                    if *o > OTHER {
                        *totals.entry(*o).or_default() += ns;
                    }
                }
            }
        }
        let mut live: HashMap<u32, u64> = HashMap::new();
        for row in &last.cores {
            for (o, ns) in row {
                if *o > OTHER {
                    *live.entry(*o).or_default() += ns;
                }
            }
        }
        let (gpu_rows, gpu_attributed) = self.gpu_window(window);
        let gpu_by_owner: HashMap<u32, f64> = gpu_rows.iter().copied().collect();

        let mut top: Vec<(u32, u64)> = totals.iter().map(|(o, ns)| (*o, *ns)).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        top.truncate(64);
        if let Some(s) = selected {
            if alive.contains_key(&s) && !top.iter().any(|t| t.0 == s) {
                top.push((s, totals.get(&s).copied().unwrap_or(0)));
            }
        }
        let mut processes = Vec::new();
        for (o, ns) in &top {
            let Some(p) = alive.get(o) else { continue };
            let mut row = Map::new();
            row.insert("owner".into(), owner(*o, &mut owners).into());
            row.insert(
                "live".into(),
                json!(live.get(o).copied().unwrap_or(0) as f64 / FRAME_NS as f64),
            );
            row.insert(
                "rolling".into(),
                json!(if span > 0 {
                    *ns as f64 / span as f64
                } else {
                    0.0
                }),
            );
            put(&mut row, "gpuPercent", gpu_by_owner.get(o).copied());
            put(
                &mut row,
                "memoryBytes",
                p.mem_readable.then_some(p.mem as u64),
            );
            processes.push(Value::Object(row));
        }

        let mut cores = Vec::with_capacity(CORES);
        for (c, window_rows) in per_core.iter().enumerate() {
            let mut rows: Vec<(u32, u64)> = window_rows.iter().map(|(o, ns)| (*o, *ns)).collect();
            rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let mut shares = Vec::new();
            let mut apps = 0;
            let mut other = 0u64;
            for (o, ns) in rows {
                if o <= OTHER || apps < 8 || Some(o) == selected {
                    shares.push(json!({"owner": owner(o, &mut owners), "ns": ns}));
                    if o > OTHER {
                        apps += 1;
                    }
                } else {
                    other += ns;
                }
            }
            if other > 0 {
                shares.push(json!({"owner": owner(OTHER, &mut owners), "ns": other}));
            }
            let live_busy = self
                .frames
                .iter()
                .rev()
                .take(per_sample)
                .map(|f| f.busy[c])
                .sum::<f64>()
                / per_sample as f64;
            let rolling =
                recent.iter().map(|f| f.busy[c]).sum::<f64>() / recent.len().max(1) as f64;
            cores.push(json!({"id": c, "live": live_busy, "rolling": rolling, "sampleCoverage": 1.0, "shares": shares}));
        }

        let continuous = self.t0_continuous + self.frame_count as f64 / 4.0;
        let unix = self.frame_end_unix(self.frame_count - 1);
        let gpu_now = self
            .frames
            .iter()
            .rev()
            .take(per_sample)
            .map(|f| f.gpu_total)
            .sum::<f64>()
            / per_sample as f64;
        let gpu_rolling = self
            .frames
            .iter()
            .rev()
            .take(20)
            .map(|f| f.gpu_total)
            .sum::<f64>()
            / 20.0;
        let temp_rolling = self
            .frames
            .iter()
            .rev()
            .take(20)
            .map(|f| f.edge)
            .sum::<f64>()
            / 20.0;
        let mut gpu_windows = Vec::new();
        for s in [1u32, 5, 10, 30] {
            let (rows, total) = if s == window {
                (gpu_rows.clone(), gpu_attributed)
            } else {
                self.gpu_window(s)
            };
            let consumers: Vec<Value> = rows
                .iter()
                .map(|(o, p)| json!({"owner": self.identity_json(*o), "name": self.owners[*o as usize].name, "percent": p}))
                .collect();
            gpu_windows
                .push(json!({"seconds": s, "consumers": consumers, "attributedPercent": total}));
        }
        let gpu_consumers: Vec<Value> = gpu_rows
            .iter()
            .map(|(o, p)| json!({"owner": self.identity_json(*o), "name": self.owners[*o as usize].name, "percent": p}))
            .collect();

        let total_mem: u64 = 68_634_877_952;
        let used = (self.memory_used() as u64).min(total_mem);
        let cached = (self.cached as u64).min(total_mem - used);
        let history: Vec<Value> = self
            .bins
            .iter()
            .map(|b| {
                let mut m = Map::new();
                m.insert("id".into(), b.id.into());
                put(&mut m, "cpu", b.cpu.mean());
                put(&mut m, "gpu", b.gpu.mean());
                put(&mut m, "temperature", b.temp.mean());
                Value::Object(m)
            })
            .collect();
        let trends: Vec<Value> = self
            .trends
            .iter()
            .filter(|p| p.seconds > 0)
            .map(|p| {
                json!({"t": p.t as f64, "seconds": p.seconds, "cpu": p.cpu.mean(), "cpuPeak": p.cpu.max,
                       "gpu": p.gpu.mean(), "gpuPeak": p.gpu.max, "memoryUsed": p.mem.mean().map(|m| m as u64)})
            })
            .collect();
        let selections: Vec<Value> = self
            .selection
            .map(|s| vec![json!({"pid": s.pid, "birth": s.birth, "kind": "application"})])
            .unwrap_or_default();

        let mut root = Map::new();
        root.insert("major".into(), 1.into());
        root.insert("minor".into(), 4.into());
        root.insert(
            "host".into(),
            json!({
                "id": HOST_ID, "name": HOST_NAME, "model": "AMD Ryzen 9 5900X 12-Core Processor",
                "os": "Windows 11 Pro 26200", "cores": CORES,
                "groups": [{"name": "CCD 0", "ids": (0..12).collect::<Vec<_>>()}, {"name": "CCD 1", "ids": (12..24).collect::<Vec<_>>()}],
                "traceCapability": "schedulerEvents", "gpuCoreCapability": "noSource",
                "gpuCoreReason": "Tento ověřený zdroj neposkytuje vytížení jednotlivých GPU jader."
            }),
        );
        root.insert("session".into(), self.session.clone().into());
        root.insert("sequence".into(), self.sequence.into());
        root.insert("sampleContinuous".into(), continuous.into());
        root.insert("sampleUnix".into(), unix.into());
        root.insert("windowSeconds".into(), window.into());
        root.insert("spanNS".into(), span.into());
        root.insert("traceCoveredNS".into(), span.into());
        root.insert("traceEndContinuous".into(), continuous.into());
        root.insert("attributionIncluded".into(), true.into());
        root.insert("traceAvailable".into(), true.into());
        root.insert("owners".into(), Value::Array(owners));
        root.insert("cores".into(), Value::Array(cores));
        root.insert("processes".into(), Value::Array(processes));
        root.insert("selections".into(), Value::Array(selections));
        root.insert("processLimit".into(), 64.into());
        root.insert("gpu".into(), gpu_now.into());
        root.insert("gpuRolling".into(), gpu_rolling.into());
        // cpuTemperature deliberately absent: no CPU sensor on this PC without a driver.
        root.insert("gpuTemperature".into(), last.edge.into());
        // Port extension (optional, ignored by the Mac decoder): GPU junction ("hotspot") sensor.
        root.insert("gpuHotspotTemperature".into(), last.hotspot.into());
        root.insert("temperatureRolling".into(), temp_rolling.into());
        root.insert("sensorCoverage".into(), 1.0.into());
        root.insert("sensorAge".into(), (0.08 + 0.1 * self.rng.unit()).into());
        root.insert("history".into(), Value::Array(history));
        root.insert(
            "memory".into(),
            json!({"usedBytes": used, "totalBytes": total_mem}),
        );
        root.insert(
            "memoryBreakdown".into(),
            json!({"total": total_mem, "used": used, "swapUsed": 1_288_490_188u64, "pressure": 0,
                   "compressed": 912_261_120u64, "wired": 1_181_116_006u64, "cached": cached,
                   "free": total_mem - used - cached}),
        );
        root.insert("trends".into(), Value::Array(trends));
        root.insert("gpuConsumers".into(), Value::Array(gpu_consumers));
        root.insert("gpuAttributedPercent".into(), gpu_attributed.into());
        root.insert("gpuWindowSeconds".into(), window.into());
        root.insert("gpuWindows".into(), Value::Array(gpu_windows));
        root.insert("disks".into(), Value::Array(self.disks.clone()));
        root.insert("thermal".into(), 0.into());
        root.insert("sampleHz".into(), self.hz.into());
        Value::Object(root)
    }
}

impl Default for Simulator {
    fn default() -> Self {
        Self::new()
    }
}

/// Closes a bin: keep idle/system/interrupt/unattributed, the 12 largest applications and fold
/// the rest into "other" — the sum stays exactly 10 s per core.
fn compact(bin: &mut Bin) {
    if bin.closed {
        return;
    }
    bin.closed = bin.frames >= BIN_FRAMES;
    if !bin.closed {
        return;
    }
    for map in bin.shares.iter_mut() {
        let mut apps: Vec<(u32, u64)> = map
            .iter()
            .filter(|(o, _)| **o > OTHER)
            .map(|(o, ns)| (*o, *ns))
            .collect();
        if apps.len() <= 12 {
            continue;
        }
        apps.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let folded: u64 = apps[12..].iter().map(|a| a.1).sum();
        for (o, _) in &apps[12..] {
            map.remove(o);
        }
        *map.entry(OTHER).or_default() += folded;
    }
}

fn disks() -> Vec<Value> {
    let d = |name: &str,
             mount: &str,
             fs: &str,
             device: &str,
             total: u64,
             free: u64,
             temp: Option<f64>| {
        let mut m = Map::new();
        m.insert("name".into(), name.into());
        m.insert("mount".into(), mount.into());
        m.insert("fs".into(), fs.into());
        m.insert("total".into(), total.into());
        m.insert("free".into(), free.into());
        m.insert("used".into(), (total - free).into());
        m.insert("physicalDevice".into(), device.into());
        put(&mut m, "temperature", temp);
        Value::Object(m)
    };
    vec![
        d(
            "Samsung SSD 980 PRO 1TB",
            "C:\\",
            "NTFS",
            "\\\\.\\PhysicalDrive0",
            1_000_186_310_656,
            384_512_000_000,
            Some(44.0),
        ),
        d(
            "WD_BLACK SN850X 2000GB",
            "D:\\",
            "NTFS",
            "\\\\.\\PhysicalDrive1",
            2_000_381_014_016,
            812_455_000_000,
            Some(39.0),
        ),
        d(
            "ST4000DM004-2CV104",
            "E:\\",
            "NTFS",
            "\\\\.\\PhysicalDrive2",
            4_000_768_323_584,
            1_904_222_000_000,
            Some(35.0),
        ),
        d(
            "Crucial MX500 1TB",
            "G:\\",
            "NTFS",
            "\\\\.\\PhysicalDrive3",
            1_000_186_310_656,
            655_017_000_000,
            None,
        ),
    ]
}

impl DataSource for Simulator {
    fn next(&mut self) -> Value {
        self.catch_up();
        self.snapshot()
    }

    fn core_history(&self, core: usize) -> Option<Value> {
        if core >= CORES {
            return None;
        }
        let bins: Vec<Value> = self
            .bins
            .iter()
            .map(|b| {
                let mut owners = Vec::new();
                let mut shares = Vec::new();
                if b.closed {
                    for (o, ns) in &b.shares[core] {
                        shares.push(json!({"owner": owners.len(), "ns": ns}));
                        owners.push(self.owner_json(*o));
                    }
                }
                let mut m = Map::new();
                m.insert("id".into(), b.id.into());
                put(&mut m, "load", b.load[core].mean());
                m.insert("coveredNS".into(), (b.frames * FRAME_NS).into());
                m.insert("owners".into(), Value::Array(owners));
                m.insert("shares".into(), Value::Array(shares));
                Value::Object(m)
            })
            .collect();
        Some(json!({"core": core, "bins": bins}))
    }

    fn set_window(&mut self, seconds: u32) {
        self.window = valid_window(seconds);
    }

    fn set_rate(&mut self, hz: u32) {
        self.hz = valid_rate(hz);
    }

    fn set_selection(&mut self, selection: Option<Selection>) {
        self.selection = selection;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_sum_to_span_and_shape_is_wire() {
        let mut sim = Simulator::new();
        for window in [1u32, 5, 10, 30] {
            sim.set_window(window);
            let s = sim.next();
            let span = s["spanNS"].as_u64().unwrap();
            assert_eq!(span, window as u64 * 1_000_000_000);
            for core in s["cores"].as_array().unwrap() {
                let sum: u64 = core["shares"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["ns"].as_u64().unwrap())
                    .sum();
                assert_eq!(sum, span, "per-core shares must sum to the span");
            }
            let owners = s["owners"].as_array().unwrap().len();
            for p in s["processes"].as_array().unwrap() {
                assert!((p["owner"].as_u64().unwrap() as usize) < owners);
                assert!(p["live"].as_f64().unwrap() <= 24.0);
            }
            assert!(s.get("cpuTemperature").is_none());
            assert_eq!(s["host"]["groups"][1]["ids"][0], 12);
            assert!(s["history"].as_array().unwrap().len() <= 30);
            assert!(s["trends"].as_array().unwrap().len() <= 60);
        }
    }

    #[test]
    fn closed_history_bins_sum_to_ten_seconds_deterministic() {
        // Review round 2, finding 13: this start time injects a loss on a saturated core; the
        // closed core-3 bin used to hold 10.017 s.
        let mut starts = vec![1_800_000_000.0 + 0.000_51];
        starts.extend((0..40).map(|i| 1_800_000_000.0 + i as f64 * 0.000_137));
        for now in starts {
            let sim = Simulator::at(now);
            for f in &sim.frames {
                for (c, row) in f.cores.iter().enumerate() {
                    let sum: u64 = row.iter().map(|r| r.1).sum();
                    assert_eq!(sum, FRAME_NS, "start {now}: core {c} frame sums to {sum}");
                }
            }
            for core in 0..CORES {
                let h = sim.core_history(core).unwrap();
                for b in h["bins"].as_array().unwrap() {
                    let sum: u64 = b["shares"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|r| r["ns"].as_u64().unwrap())
                        .sum();
                    assert!(
                        sum == 0 || sum == 10_000_000_000,
                        "start {now}: core {core} bin sum {sum}"
                    );
                }
            }
        }
    }

    #[test]
    fn closed_history_bins_sum_to_ten_seconds() {
        let sim = Simulator::new();
        let h = sim.core_history(3).unwrap();
        let bins = h["bins"].as_array().unwrap();
        assert!(bins.len() >= 29);
        for b in bins {
            let sum: u64 = b["shares"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["ns"].as_u64().unwrap())
                .sum();
            assert!(sum == 0 || sum == 10_000_000_000, "bin sum {sum}");
        }
    }

    /// Writes 60 consecutive snapshots (4 Hz) and every core's history as JSON strings for the
    /// browser preview (`npm run dev` without Tauri): THERMO_DEV_FIXTURE=ui/dev/frames.json.
    #[test]
    fn record_dev_fixture() {
        let Ok(path) = std::env::var("THERMO_DEV_FIXTURE") else {
            return;
        };
        let mut sim = Simulator::new();
        let mut frames = Vec::new();
        for _ in 0..60 {
            sim.frame();
            frames.push(serde_json::to_string(&sim.snapshot()).unwrap());
        }
        let history: Vec<String> = (0..CORES)
            .map(|c| serde_json::to_string(&sim.core_history(c).unwrap()).unwrap())
            .collect();
        std::fs::write(
            path,
            serde_json::to_string(&json!({"frames": frames, "history": history})).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn selection_is_kept_in_processes() {
        let mut sim = Simulator::new();
        let target = sim
            .owners
            .iter()
            .find(|o| o.name == "Registry")
            .unwrap()
            .clone();
        sim.set_selection(Some(Selection {
            pid: target.pid,
            birth: target.birth,
        }));
        let s = sim.next();
        assert_eq!(s["selections"][0]["birth"], target.birth);
        let owners = s["owners"].as_array().unwrap();
        assert!(s["processes"].as_array().unwrap().iter().any(|p| {
            let o = &owners[p["owner"].as_u64().unwrap() as usize];
            o["identity"]["pid"] == target.pid && o["identity"]["birth"] == target.birth
        }));
    }
}

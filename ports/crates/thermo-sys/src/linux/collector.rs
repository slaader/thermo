//! [`LinuxCollector`]: the [`Collector`] of the Linux back end. One `sample()` reads `/proc/stat`
//! every time and the slower sources on their own cadence (sample-and-hold between, with the age in
//! `ages_ms`), exactly like the Windows collector.
//!
//! Per-core load comes from the counters only (`/proc/stat`, `USER_HZ` ticks); the per-core
//! breakdown by app (the Mac's ktrace, Windows' ETW) is not available on Linux v1, so the snapshot
//! says `traceCapability: noSource` and the dashboard lists processes from their CPU counters.

use super::gpu::{self, Card};
use super::hwmon::{self, Cadence, Inventory};
use super::parse::{self, StatCpu};
use super::power::{self, Rapl};
use super::topology::{self, HostExtra};
use super::{boot_time_us, boottime_ns, clock_ticks, disks, page_size, unix_ns, Roots};
use crate::model::*;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

struct Held<T> {
    t: u64,
    value: T,
}

fn due<T>(h: &Option<Held<T>>, now: u64, every_ms: u64) -> bool {
    h.as_ref().is_none_or(|h| {
        now.saturating_sub(h.t) >= every_ms.saturating_mul(1_000_000).saturating_sub(5_000_000)
    })
}

fn age<T>(h: &Option<Held<T>>, now: u64) -> Option<f64> {
    h.as_ref().map(|h| now.saturating_sub(h.t) as f64 / 1e6)
}

fn mark(name: &str, t: Instant, timing: &mut BTreeMap<String, f64>) {
    timing.insert(name.to_string(), t.elapsed().as_secs_f64() * 1e6);
}

#[derive(Debug, Clone, Default)]
struct Details {
    /// The `comm` the name and executable were read for: `exec()` keeps (pid, starttime) — the
    /// identity — but changes it, so a new `comm` refreshes them (review round 1, finding 6).
    comm: String,
    name: String,
    exe: Option<String>,
    /// Owner of `/proc/<pid>` = the process's effective uid (what `ps` shows as USER).
    uid: Option<u32>,
    user: Option<String>,
    /// Executable and user were read (details were enabled).
    detailed: bool,
    /// When name and details were last read (sample clock, ns).
    refreshed_ns: u64,
}

/// Per-process CPU from `utime + stime` over the real interval between two scans.
struct ProcessTracker {
    roots: Roots,
    hz: u64,
    page: u64,
    boot_us: u64,
    prev: HashMap<(u32, u64), (u64, u64)>,
    details: HashMap<(u32, u64), Details>,
    users: HashMap<u32, Option<String>>,
    /// Name and details are read again at least this often (ns): an `exec()` that keeps `comm`
    /// (same basename, or a long name with the same first 15 bytes) and whose executable link is
    /// not readable is otherwise invisible (review round 2, residual of finding 6).
    refresh_ns: u64,
}

fn user_name(uid: u32) -> Option<String> {
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let r = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if r != 0 || out.is_null() || pw.pw_name.is_null() {
        return None;
    }
    Some(
        unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }
            .to_string_lossy()
            .into_owned(),
    )
}

impl ProcessTracker {
    /// The process name: `comm` (at most 15 characters), or the basename of `argv[0]` when `comm`
    /// is a truncated prefix of it.
    fn full_name(&self, pid: u32, comm: &str) -> String {
        if comm.len() < 15 {
            return comm.to_string();
        }
        let argv0 = std::fs::read(self.roots.proc_.join(format!("{pid}/cmdline")))
            .ok()
            .and_then(|b| {
                b.split(|c| *c == 0)
                    .next()
                    .map(|a| String::from_utf8_lossy(a).into_owned())
            })
            .unwrap_or_default();
        let base = argv0.rsplit('/').next().unwrap_or("").to_string();
        if base.starts_with(comm) && base.len() <= 128 {
            base
        } else {
            comm.to_string()
        }
    }

    fn scan(&mut self, t_ns: u64, details: bool) -> Result<Vec<ProcessInfo>, String> {
        let dir = std::fs::read_dir(&self.roots.proc_)
            .map_err(|e| format!("{}: {e}", self.roots.proc_.display()))?;
        let mut out = Vec::with_capacity(512);
        let mut seen = HashMap::with_capacity(self.prev.len() + 16);
        let tick_ns = 1_000_000_000 / self.hz.max(1);
        for e in dir.flatten() {
            let name = e.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let base = self.roots.proc_.join(name);
            let Some(st) = std::fs::read_to_string(base.join("stat"))
                .ok()
                .and_then(|t| parse::pid_stat(&t))
            else {
                continue; // exited meanwhile
            };
            let (resident, shared) = std::fs::read_to_string(base.join("statm"))
                .ok()
                .and_then(|t| parse::statm(&t))
                .unwrap_or((st.rss, 0));
            let birth = self.boot_us + st.starttime * 1_000_000 / self.hz.max(1);
            let key = (pid, birth);
            let ticks = st.utime + st.stime;
            let cpu_percent = self.prev.get(&key).and_then(|(pt, pticks)| {
                let dt = t_ns.saturating_sub(*pt);
                (dt > 0 && ticks >= *pticks)
                    .then(|| (ticks - pticks) as f64 * tick_ns as f64 / dt as f64 * 100.0)
            });
            seen.insert(key, (t_ns, ticks));
            let uid = if details {
                use std::os::unix::fs::MetadataExt;
                std::fs::metadata(&base).ok().map(|m| m.uid())
            } else {
                None
            };
            let refresh_ns = self.refresh_ns;
            let stale = self.details.get(&key).is_none_or(|d| {
                d.comm != st.comm
                    || (details && !d.detailed)
                    || t_ns.saturating_sub(d.refreshed_ns) >= refresh_ns
                    // A readable executable link that now names another file: an exec.
                    || (details
                        && d.exe.is_some()
                        && std::fs::read_link(base.join("exe"))
                            .ok()
                            .map(|p| p.to_string_lossy().into_owned())
                            != d.exe)
            });
            if stale {
                // The user is kept across a refresh and rechecked below against the current uid.
                let (old_uid, old_user) = self
                    .details
                    .get(&key)
                    .map(|d| (d.uid, d.user.clone()))
                    .unwrap_or_default();
                let mut d = Details {
                    comm: st.comm.clone(),
                    name: self.full_name(pid, &st.comm),
                    uid: old_uid,
                    user: old_user,
                    refreshed_ns: t_ns,
                    ..Default::default()
                };
                if details {
                    d.exe = std::fs::read_link(base.join("exe"))
                        .ok()
                        .map(|p| p.to_string_lossy().into_owned());
                    d.detailed = true;
                }
                self.details.insert(key, d);
            }
            if details {
                let d = self.details.get_mut(&key).expect("inserted above");
                if d.uid != uid || d.user.is_none() {
                    d.uid = uid;
                    d.user = uid.and_then(|u| {
                        self.users
                            .entry(u)
                            .or_insert_with(|| user_name(u))
                            .clone()
                            .or_else(|| Some(u.to_string()))
                    });
                }
            }
            let d = &self.details[&key];
            let private = resident.saturating_sub(shared) * self.page;
            out.push(ProcessInfo {
                pid,
                birth,
                parent_pid: st.ppid,
                session: 0,
                name: d.name.clone(),
                exe: d.exe.clone(),
                user: d.user.clone(),
                threads: st.threads,
                handles: 0,
                cpu_ns: ticks * tick_ns,
                user_ns: st.utime * tick_ns,
                kernel_ns: st.stime * tick_ns,
                cpu_percent,
                cycle_cpu_ns: None,
                cpu_source: "ticks".into(),
                private_working_set: private,
                working_set: resident * self.page,
                private_bytes: private,
            });
        }
        self.details.retain(|k, _| seen.contains_key(k));
        self.prev = seen;
        out.sort_by(|a, b| {
            b.cpu_percent
                .unwrap_or(0.0)
                .partial_cmp(&a.cpu_percent.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.pid.cmp(&b.pid))
        });
        Ok(out)
    }
}

/// Fast sensors (CPU, GPU, board), fans and power of one pass.
#[derive(Clone, Default)]
struct FastPass {
    sensors: Vec<Sensor>,
    fans: Vec<Fan>,
    cpu_power: Option<Avail<PowerReading>>,
    gpu_power: Option<Avail<PowerReading>>,
    extra_power: Vec<PowerReading>,
}

pub struct LinuxCollector {
    roots: Roots,
    topo: HostTopology,
    extra: HostExtra,
    opts: SampleOptions,
    boot_source: &'static str,
    procs: ProcessTracker,
    prev_cpu: Option<(u64, Vec<StatCpu>)>,
    seq: u64,
    hwmon: Inventory,
    hwmon_at: u64,
    cards: Vec<Card>,
    rapl: Rapl,
    held_procs: Option<Held<Avail<Vec<ProcessInfo>>>>,
    held_gpu: Option<Held<Avail<GpuSection>>>,
    held_fast: Option<Held<FastPass>>,
    held_slow: Option<Held<Vec<Sensor>>>,
    held_drive: Option<Held<Vec<Sensor>>>,
    held_disks: Option<Held<Avail<Vec<Disk>>>>,
    /// Drive (drivetemp) cadence, ms.
    pub drive_every_ms: u64,
    /// Time of the last `sample()` parts, µs (for `thermo doctor` / the overhead report).
    pub last_timing: BTreeMap<String, f64>,
    topology_changed: bool,
}

impl LinuxCollector {
    pub fn new() -> LinuxCollector {
        Self::with_roots(Roots::system())
    }

    pub fn with_roots(roots: Roots) -> LinuxCollector {
        let stat = std::fs::read_to_string(roots.proc_.join("stat")).unwrap_or_default();
        let (cpus, btime) = parse::proc_stat(&stat);
        let ids: Vec<u32> = cpus.iter().map(|c| c.cpu).collect();
        let (topo, extra) = topology::read(&roots, &ids);
        let (boot_us, boot_source) = boot_time_us(btime);
        let hz = clock_ticks();
        let hwmon = hwmon::discover(&roots.sys);
        let cards = gpu::discover(&roots.sys, &roots.share);
        let rapl = Rapl::discover(&roots.sys);
        LinuxCollector {
            procs: ProcessTracker {
                roots: roots.clone(),
                hz,
                page: page_size(),
                boot_us,
                prev: HashMap::new(),
                details: HashMap::new(),
                users: HashMap::new(),
                refresh_ns: 10_000_000_000,
            },
            roots,
            topo,
            extra,
            opts: SampleOptions::default(),
            boot_source,
            prev_cpu: None,
            seq: 0,
            hwmon,
            hwmon_at: boottime_ns(),
            cards,
            rapl,
            held_procs: None,
            held_gpu: None,
            held_fast: None,
            held_slow: None,
            held_drive: None,
            held_disks: None,
            drive_every_ms: 60_000,
            last_timing: BTreeMap::new(),
            topology_changed: false,
        }
    }

    pub fn host_extra(&self) -> &HostExtra {
        &self.extra
    }

    /// How often process names and details are read again at most (default 10 s); a readable
    /// executable link is compared every scan regardless.
    pub fn set_details_refresh(&mut self, every: std::time::Duration) {
        self.procs.refresh_ns = every.as_nanos() as u64;
    }

    /// True once after the set of online CPUs changed (hot-plug, offlining): the topology was
    /// rebuilt; the caller passes it on (`HostModel::set_topology`) before ingesting the sample.
    pub fn take_topology_change(&mut self) -> bool {
        std::mem::take(&mut self.topology_changed)
    }

    /// Per-core loads over the interval between two `/proc/stat` reads (matched by kernel CPU).
    fn loads(&self, prev: &[StatCpu], now: &[StatCpu]) -> Option<CpuLoad> {
        let mut cores = Vec::with_capacity(self.extra.kernel_ids.len());
        let mut sum = StatCpu::default();
        for (i, k) in self.extra.kernel_ids.iter().enumerate() {
            let a = prev.iter().find(|c| c.cpu == *k)?;
            let b = now.iter().find(|c| c.cpu == *k)?;
            let d = StatCpu {
                cpu: *k,
                user: b.user.saturating_sub(a.user),
                nice: b.nice.saturating_sub(a.nice),
                system: b.system.saturating_sub(a.system),
                idle: b.idle.saturating_sub(a.idle),
                iowait: b.iowait.saturating_sub(a.iowait),
                irq: b.irq.saturating_sub(a.irq),
                softirq: b.softirq.saturating_sub(a.softirq),
                steal: b.steal.saturating_sub(a.steal),
            };
            let total = d.total();
            if total == 0 {
                return None; // no counter progress: never a measured 0 %
            }
            for (s, v) in [
                (&mut sum.user, d.user),
                (&mut sum.nice, d.nice),
                (&mut sum.system, d.system),
                (&mut sum.idle, d.idle),
                (&mut sum.iowait, d.iowait),
                (&mut sum.irq, d.irq),
                (&mut sum.softirq, d.softirq),
                (&mut sum.steal, d.steal),
            ] {
                *s += v;
            }
            cores.push(Self::load(i as u32, &d));
        }
        let total = Self::load(0, &sum);
        let busiest = cores
            .iter()
            .max_by(|a, b| {
                a.busy
                    .partial_cmp(&b.busy)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|c| c.id);
        Some(CpuLoad {
            total,
            cores,
            busiest,
        })
    }

    /// Steal time (the hypervisor ran someone else) is neither this host's work nor idle.
    fn load(id: u32, d: &StatCpu) -> CoreLoad {
        let t = d.total().max(1) as f64;
        let pct = |v: u64| v as f64 / t * 100.0;
        CoreLoad {
            id,
            busy: pct(d.user + d.nice + d.system + d.irq + d.softirq),
            user: pct(d.user + d.nice),
            kernel: pct(d.system),
            dpc: pct(d.softirq),
            interrupt: pct(d.irq),
            idle: pct(d.idle + d.iowait),
        }
    }

    fn cpu_times(&self, now: &[StatCpu]) -> Vec<CpuTimes> {
        let tick = 1_000_000_000 / clock_ticks().max(1);
        self.extra
            .kernel_ids
            .iter()
            .filter_map(|k| now.iter().find(|c| c.cpu == *k))
            .map(|c| CpuTimes {
                idle_ns: (c.idle + c.iowait) * tick,
                kernel_ns: (c.system + c.irq + c.softirq) * tick,
                user_ns: (c.user + c.nice) * tick,
                dpc_ns: c.softirq * tick,
                interrupt_ns: c.irq * tick,
                interrupts: 0,
            })
            .collect()
    }

    fn read_temps(&self, cadence: Cadence) -> Vec<Sensor> {
        self.hwmon
            .temps
            .iter()
            .filter(|i| i.cadence == cadence)
            .filter_map(hwmon::read_temp)
            .collect()
    }

    /// °C by whole-disk block device from the newest NVMe / drive passes.
    fn disk_temps(&self) -> HashMap<String, f64> {
        let mut m = HashMap::new();
        for held in [&self.held_slow, &self.held_drive].into_iter().flatten() {
            for s in held.value.iter().filter(|s| s.kind == SensorKind::Disk) {
                if let Some(i) = self.hwmon.temps.iter().find(|i| i.id == s.id) {
                    if let Some(d) = &i.disk {
                        m.insert(d.clone(), s.celsius);
                    }
                }
            }
        }
        m
    }
}

impl Default for LinuxCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for LinuxCollector {
    fn topology(&self) -> &HostTopology {
        &self.topo
    }

    fn set_options(&mut self, options: SampleOptions) {
        self.opts = options;
    }

    fn sample(&mut self) -> Sample {
        let mut timing = BTreeMap::new();
        let t = Instant::now();
        let t_ns = boottime_ns();
        let unix_ms = unix_ns() / 1_000_000;
        let stat = std::fs::read_to_string(self.roots.proc_.join("stat")).unwrap_or_default();
        let (now_cpu, _) = parse::proc_stat(&stat);
        // `/proc/stat` lists online CPUs only: a CPU going offline or coming online changes the
        // measured set. Rebuild the topology for the new set and start a new baseline instead of
        // losing every CPU reading (review round 1, finding 5).
        let ids: Vec<u32> = now_cpu.iter().map(|c| c.cpu).collect();
        if !ids.is_empty() && ids != self.extra.kernel_ids {
            let (topo, extra) = topology::read(&self.roots, &ids);
            self.topo = topo;
            self.extra = extra;
            self.prev_cpu = None;
            self.topology_changed = true;
        }
        let cpu_times = self.cpu_times(&now_cpu);
        let (interval_ns, cpu) = match self.prev_cpu.take() {
            Some((pt, prev)) => (Some(t_ns.saturating_sub(pt)), self.loads(&prev, &now_cpu)),
            None => (None, None),
        };
        self.prev_cpu = Some((t_ns, now_cpu));
        mark("cpu", t, &mut timing);

        // hwmon devices come and go rarely (module load, hot plug): rediscover every 5 minutes.
        if t_ns.saturating_sub(self.hwmon_at) >= 300_000_000_000 {
            self.hwmon = hwmon::discover(&self.roots.sys);
            self.hwmon_at = t_ns;
        }
        if self.opts.processes && due(&self.held_procs, t_ns, self.opts.processes_every_ms) {
            let t = Instant::now();
            let v = self.procs.scan(t_ns, self.opts.process_details).into();
            self.held_procs = Some(Held { t: t_ns, value: v });
            mark("processes", t, &mut timing);
        }
        if due(&self.held_gpu, t_ns, self.opts.gpu_every_ms) {
            let t = Instant::now();
            let interval = self
                .held_gpu
                .as_ref()
                .map(|h| t_ns.saturating_sub(h.t) as f64 / 1e6);
            let v = if self.cards.iter().any(|c| c.driver == "amdgpu") {
                Avail::Ok(gpu::read(&self.cards, interval))
            } else if self.cards.is_empty() {
                Avail::unavailable("no GPU (no DRM card in /sys/class/drm)")
            } else {
                Avail::unavailable(format!(
                    "GPU driver {} is not read by Thermo for Linux v1 (amdgpu only)",
                    self.cards
                        .iter()
                        .map(|c| c.driver.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            };
            self.held_gpu = Some(Held { t: t_ns, value: v });
            mark("gpu", t, &mut timing);
        }
        if due(&self.held_fast, t_ns, self.opts.sensors_every_ms) {
            let t = Instant::now();
            let (cpu_power, mut extra) = self.rapl.read(t_ns);
            let (gpu_power, more) = power::amdgpu(&self.cards);
            extra.extend(more);
            let pass = FastPass {
                sensors: self.read_temps(Cadence::Fast),
                fans: self.hwmon.fans.iter().filter_map(hwmon::read_fan).collect(),
                cpu_power: Some(cpu_power),
                gpu_power: Some(gpu_power),
                extra_power: extra,
            };
            self.held_fast = Some(Held {
                t: t_ns,
                value: pass,
            });
            mark("sensors", t, &mut timing);
        }
        if due(&self.held_slow, t_ns, self.opts.nvme_every_ms) {
            let t = Instant::now();
            let v = self.read_temps(Cadence::Slow);
            self.held_slow = Some(Held { t: t_ns, value: v });
            mark("sensors_slow", t, &mut timing);
        }
        if due(&self.held_drive, t_ns, self.drive_every_ms) {
            let t = Instant::now();
            let v = self.read_temps(Cadence::Drive);
            self.held_drive = Some(Held { t: t_ns, value: v });
            mark("sensors_drive", t, &mut timing);
        }
        if due(&self.held_disks, t_ns, self.opts.disks_every_ms) {
            let t = Instant::now();
            let temps = self.disk_temps();
            let v = disks::volumes(&self.roots, &temps).into();
            self.held_disks = Some(Held { t: t_ns, value: v });
            mark("disks", t, &mut timing);
        }
        let t = Instant::now();
        let memory: Avail<Memory> = std::fs::read_to_string(self.roots.proc_.join("meminfo"))
            .map_err(|e| format!("meminfo: {e}"))
            .map(|text| memory(&parse::meminfo(&text)))
            .into();
        mark("memory", t, &mut timing);

        let mut ages = BTreeMap::new();
        for (k, v) in [
            ("processes", age(&self.held_procs, t_ns)),
            ("gpu", age(&self.held_gpu, t_ns)),
            ("sensors", age(&self.held_fast, t_ns)),
            ("nvme", age(&self.held_slow, t_ns)),
            ("disks", age(&self.held_disks, t_ns)),
        ] {
            if let Some(v) = v {
                ages.insert(k.to_string(), v);
            }
        }
        let fast = self
            .held_fast
            .as_ref()
            .map(|h| h.value.clone())
            .unwrap_or_default();
        let mut sensors = fast.sensors;
        for h in [&self.held_slow, &self.held_drive].into_iter().flatten() {
            sensors.extend(h.value.iter().cloned());
        }
        let mut gaps = vec![];
        if !sensors.iter().any(|s| s.kind == SensorKind::Cpu) {
            gaps.push(SensorGap {
                kind: SensorKind::Cpu,
                label: "CPU".into(),
                reason: if self.hwmon.temps.iter().any(|i| i.kind == SensorKind::Cpu) {
                    "the CPU temperature sensor did not answer".into()
                } else {
                    "no CPU temperature sensor (hwmon k10temp / coretemp / cpu_thermal not present)"
                        .into()
                },
            });
        }
        if !sensors.iter().any(|s| s.kind == SensorKind::Gpu) {
            gaps.push(SensorGap {
                kind: SensorKind::Gpu,
                label: "GPU".into(),
                reason: "no GPU temperature sensor (amdgpu hwmon)".into(),
            });
        }
        self.seq += 1;
        self.last_timing = timing.clone();
        Sample {
            seq: self.seq,
            t_ns,
            unix_ms,
            interval_ns,
            cpu_times,
            cpu,
            processes: self
                .held_procs
                .as_ref()
                .map(|h| h.value.clone())
                .unwrap_or_else(|| Avail::unavailable("process scan disabled")),
            gpu: self
                .held_gpu
                .as_ref()
                .map(|h| h.value.clone())
                .unwrap_or_else(|| Avail::unavailable("not sampled")),
            memory,
            disks: self
                .held_disks
                .as_ref()
                .map(|h| h.value.clone())
                .unwrap_or_else(|| Avail::unavailable("not sampled")),
            sensors,
            sensor_gaps: gaps,
            fans: fast.fans,
            power: Power {
                cpu: fast
                    .cpu_power
                    .unwrap_or_else(|| Avail::unavailable("not sampled")),
                gpu: fast
                    .gpu_power
                    .unwrap_or_else(|| Avail::unavailable("not sampled")),
                extra: fast.extra_power,
            },
            ages_ms: ages,
            timing_us: timing,
        }
    }

    fn diagnostics(&mut self) -> serde_json::Value {
        let lxcfs = std::fs::read_to_string(self.roots.proc_.join("self/mountinfo"))
            .map(|t| t.contains("fuse.lxcfs"))
            .unwrap_or(false);
        json!({
            "backend": "linux",
            "kernel": self.extra.kernel,
            "os": self.topo.os_name,
            "osId": self.extra.os_id,
            "osVersionId": self.extra.os_version_id,
            "measuredCpus": self.extra.kernel_ids,
            "possibleCpus": self.extra.possible_cpus,
            "lxcfs": lxcfs,
            "bootTimeSource": self.boot_source,
            "clockTicks": clock_ticks(),
            "hwmon": self.hwmon.chips,
            "temperatureInputs": self.hwmon.temps.iter().map(|t| json!({
                "id": t.id, "label": t.label, "kind": t.kind, "disk": t.disk,
                "cadence": format!("{:?}", t.cadence).to_lowercase()})).collect::<Vec<_>>(),
            "gpus": self.cards.iter().map(|c| json!({
                "card": c.card, "driver": c.driver, "pci": c.pci, "name": c.name,
                "integrated": c.integrated(), "gpuMetricsRevision": c.metrics_revision})).collect::<Vec<_>>(),
            "rapl": self.rapl.problem.clone().unwrap_or_else(|| "readable".into()),
            "perCoreAttribution": "counters only (no scheduler trace on Linux v1)",
            "timingUs": self.last_timing,
        })
    }
}

/// `/proc/meminfo` (kB) → the model. "In use" = total − available (what is not reclaimable without
/// swapping, the Linux counterpart of the Mac "Memory Used"); cached = page cache + buffers +
/// reclaimable slab − shmem (shared memory lives in the page cache but cannot be dropped).
pub fn memory(m: &BTreeMap<String, u64>) -> Memory {
    let kb = |k: &str| m.get(k).map(|v| v * 1024);
    let total = kb("MemTotal").unwrap_or(0);
    let available = kb("MemAvailable")
        .or_else(|| Some(kb("MemFree")? + kb("Cached")? + kb("Buffers")?))
        .unwrap_or(0)
        .min(total);
    let cached = match (kb("Cached"), kb("Buffers")) {
        (Some(c), Some(b)) => Some(
            (c + b + kb("SReclaimable").unwrap_or(0))
                .saturating_sub(kb("Shmem").unwrap_or(0))
                .min(total),
        ),
        _ => None,
    };
    let swap_total = kb("SwapTotal");
    let swap_used = swap_total
        .zip(kb("SwapFree"))
        .map(|(t, f)| t.saturating_sub(f));
    let in_use = total.saturating_sub(available);
    Memory {
        total,
        available,
        in_use: Some(in_use),
        modified: kb("Dirty"),
        standby: None,
        free: kb("MemFree").map(|f| f.min(total)),
        cached,
        compressed: kb("Zswap").filter(|z| *z > 0),
        committed: kb("Committed_AS").unwrap_or(0),
        commit_limit: kb("CommitLimit").unwrap_or(0),
        page_file_total: swap_total,
        page_file_used: swap_used,
        kernel_paged: 0,
        kernel_nonpaged: 0,
        load_percent: if total > 0 {
            (in_use as f64 / total as f64 * 100.0).round() as u32
        } else {
            0
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A temporary directory removed on drop.
    pub struct TempDir(pub PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn w(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    fn link(target: &Path, at: &Path) {
        std::fs::create_dir_all(target).unwrap();
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    /// A tree shaped like the Incus test container (Ryzen 9 7900, 4 of 24 CPUs visible through
    /// lxcfs, k10temp, two NVMe, DDR5 SPD hub, Raphael iGPU, one SATA drive, RAPL root-only).
    pub fn fixture(tag: &str) -> (TempDir, Roots) {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "thermo-linux-fx-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let p = root.join("proc");
        let s = root.join("sys");
        w(
            &p.join("stat"),
            "cpu  38206 233 47084 37263085 39977 0 33784 0 0 0\n\
             cpu0 13746 136 13708 9291385 22532 0 33006 0 0 0\n\
             cpu6 11123 68 13077 9309406 12016 0 284 0 0 0\n\
             cpu11 7833 20 11635 9327026 3788 0 78 0 0 0\n\
             cpu21 5504 9 8664 9335268 1641 0 416 0 0 0\n\
             intr 1\nctxt 2\nbtime 1794476944\n",
        );
        w(
            &p.join("meminfo"),
            "MemTotal:        4194304 kB\nMemFree:         4028420 kB\nMemAvailable:    4121992 kB\n\
             Buffers:               0 kB\nCached:            93572 kB\nSwapTotal:             0 kB\n\
             SwapFree:              0 kB\nShmem:              1000 kB\nSReclaimable:      2000 kB\n\
             Committed_AS:     200000 kB\nCommitLimit:     2097152 kB\nDirty:               12 kB\n",
        );
        w(
            &p.join("cpuinfo"),
            "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7900 12-Core Processor\n",
        );
        w(&p.join("sys/kernel/hostname"), "thermo-debian\n");
        w(
            &p.join("sys/kernel/osrelease"),
            "6.12.113-production+truenas\n",
        );
        w(
            &p.join("self/mountinfo"),
            "2156 1551 0:161 / / rw,relatime shared:1005 - zfs HDDs/.ix-virt/containers/thermo-debian rw,xattr\n\
             2158 2156 0:164 / /proc rw - proc proc rw\n",
        );
        w(
            &p.join("1/stat"),
            "1 (systemd) S 0 1 1 0 -1 4194560 17321 212181 1954 1267 52 38 85 61 20 0 1 0 9299197 24145920 2497 18446744073709551615",
        );
        w(&p.join("1/statm"), "5895 2699 1808 14 0 792 0\n");
        w(&p.join("1/status"), "Name:\tsystemd\nUid:\t0\t0\t0\t0\n");
        w(
            &p.join("4242/stat"),
            "4242 (thermo-collecto) R 1 4242 4242 0 -1 0 0 0 0 0 100 20 0 0 20 0 3 0 9300000 1000 300 0",
        );
        w(&p.join("4242/statm"), "1000 300 100 1 0 200 0\n");
        w(
            &p.join("4242/cmdline"),
            "/usr/libexec/thermo/thermo-collector-long\0--x\0",
        );
        w(&root.join("etc/os-release"), "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nNAME=\"Debian GNU/Linux\"\nVERSION_ID=\"13\"\nID=debian\n");
        let cpu = s.join("devices/system/cpu");
        w(&cpu.join("possible"), "0-23\n");
        for (k, core, l3) in [
            (0u32, 0u32, "0-5,12-17"),
            (6, 8, "6-11,18-23"),
            (11, 13, "6-11,18-23"),
            (21, 11, "6-11,18-23"),
        ] {
            w(
                &cpu.join(format!("cpu{k}/topology/core_id")),
                &format!("{core}\n"),
            );
            w(
                &cpu.join(format!("cpu{k}/topology/physical_package_id")),
                "0\n",
            );
            w(
                &cpu.join(format!("cpu{k}/topology/thread_siblings_list")),
                &format!("{k},{}\n", if k < 12 { k + 12 } else { k - 12 }),
            );
            w(&cpu.join(format!("cpu{k}/cache/index3/level")), "3\n");
            w(
                &cpu.join(format!("cpu{k}/cache/index3/shared_cpu_list")),
                &format!("{l3}\n"),
            );
            w(&cpu.join(format!("cpu{k}/cache/index3/size")), "32768K\n");
        }
        w(
            &s.join("class/dmi/id/sys_vendor"),
            "Micro-Star International Co., Ltd.\n",
        );
        w(&s.join("class/dmi/id/product_name"), "MS-7E26\n");
        w(
            &s.join("class/dmi/id/board_name"),
            "MPG B650I EDGE WIFI (MS-7D73)\n",
        );
        // hwmon chips with their devices.
        let dev = s.join("devices/pci0000:00");
        let chip = |n: u32, name: &str, device: &Path, files: &[(&str, &str)]| {
            let d = s.join(format!("class/hwmon/hwmon{n}"));
            w(&d.join("name"), &format!("{name}\n"));
            for (f, v) in files {
                w(&d.join(f), &format!("{v}\n"));
            }
            link(device, &d.join("device"));
        };
        let nvme0 = dev.join("0000:00:01.2/0000:02:00.0/nvme/nvme0");
        chip(
            0,
            "nvme",
            &nvme0,
            &[
                ("temp1_label", "Composite"),
                ("temp1_input", "43850"),
                ("temp2_label", "Sensor 1"),
                ("temp2_input", "43850"),
            ],
        );
        std::fs::create_dir_all(s.join("block/nvme0n1")).unwrap();
        std::fs::create_dir_all(s.join("block/sda")).unwrap();
        chip(
            3,
            "k10temp",
            &dev.join("0000:00:18.3"),
            &[
                ("temp1_label", "Tctl"),
                ("temp1_input", "54375"),
                ("temp3_label", "Tccd1"),
                ("temp3_input", "42000"),
                ("temp4_label", "Tccd2"),
                ("temp4_input", "46875"),
            ],
        );
        chip(
            4,
            "spd5118",
            &dev.join("0000:00:14.0/i2c-0/0-0050"),
            &[("temp1_input", "36750")],
        );
        let gpu_dev = dev.join("0000:00:08.1/0000:10:00.0");
        chip(
            5,
            "amdgpu",
            &gpu_dev,
            &[
                ("temp1_label", "edge"),
                ("temp1_input", "45000"),
                ("power1_label", "PPT"),
                ("power1_input", "53086000"),
            ],
        );
        let ata = dev.join("0000:00:02.1/0000:0f:00.0/ata1/host0/target0:0:0/0:0:0:0");
        std::fs::create_dir_all(ata.join("block/sda")).unwrap();
        chip(6, "drivetemp", &ata, &[("temp1_input", "33000")]);
        // The iGPU as DRM card0 (driver link, sysfs files, gpu_metrics v2.1 header, its hwmon).
        let drivers = s.join("bus/pci/drivers/amdgpu");
        std::fs::create_dir_all(&drivers).unwrap();
        std::os::unix::fs::symlink(&drivers, gpu_dev.join("driver")).unwrap();
        for (f, v) in [
            ("vendor", "0x1002"),
            ("device", "0x164e"),
            ("gpu_busy_percent", "7"),
            ("mem_info_vram_used", "16551936"),
            ("mem_info_vram_total", "536870912"),
            ("mem_info_gtt_used", "14139392"),
            ("mem_info_gtt_total", "50194051072"),
        ] {
            w(&gpu_dev.join(f), &format!("{v}\n"));
        }
        std::fs::write(
            gpu_dev.join("gpu_metrics"),
            [0x78u8, 0x00, 0x02, 0x01, 0xad, 0x11],
        )
        .unwrap();
        link(&s.join("class/hwmon/hwmon5"), &gpu_dev.join("hwmon/hwmon5"));
        link(&gpu_dev, &s.join("class/drm/card0/device"));
        std::fs::create_dir_all(s.join("class/drm/card0-DP-1")).unwrap();
        w(&root.join("usr/share/misc/pci.ids"), "# x\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t164e  Raphael\n\t\t1462 7d73  sub\n10de  NVIDIA Corporation\n");
        let z = s.join("class/powercap/intel-rapl:0");
        w(&z.join("name"), "package-0\n");
        w(&z.join("max_energy_range_uj"), "100000000\n");
        w(&z.join("energy_uj"), "0\n");
        (TempDir(root.clone()), Roots::under(&root))
    }

    #[test]
    fn collector_samples_the_fixture() {
        let (dir, roots) = fixture("collector");
        let mut c = LinuxCollector::with_roots(roots.clone());
        assert_eq!(c.topology().logical_cpus, 4);
        assert_eq!(c.topology().groups.len(), 2);
        let s0 = c.sample();
        assert!(s0.cpu.is_none() && s0.interval_ns.is_none(), "baseline");
        // Advance the counters: cpu0 50 % busy, others idle.
        w(
            &roots.proc_.join("stat"),
            "cpu  0 0 0 0 0 0 0 0 0 0\n\
             cpu0 13771 136 13708 9291410 22532 0 33006 0 0 0\n\
             cpu6 11123 68 13077 9309456 12016 0 284 0 0 0\n\
             cpu11 7833 20 11635 9327076 3788 0 78 0 0 0\n\
             cpu21 5504 9 8664 9335318 1641 0 416 0 0 0\n",
        );
        w(
            &roots.proc_.join("4242/stat"),
            "4242 (thermo-collecto) R 1 4242 4242 0 -1 0 0 0 0 0 150 20 0 0 20 0 3 0 9300000 1000 300 0",
        );
        c.set_options(SampleOptions {
            processes_every_ms: 0,
            ..SampleOptions::default()
        });
        let s1 = c.sample();
        let cpu = s1.cpu.as_ref().unwrap();
        assert_eq!(cpu.cores.len(), 4);
        assert!(
            (cpu.cores[0].busy - 50.0).abs() < 1e-9,
            "{:?}",
            cpu.cores[0]
        );
        assert_eq!(cpu.cores[1].busy, 0.0);
        assert_eq!(cpu.busiest, Some(0));
        assert!((cpu.total.busy - 12.5).abs() < 1e-9);
        let procs = s1.processes.ok().unwrap();
        let p = procs.iter().find(|p| p.pid == 4242).unwrap();
        assert_eq!(p.name, "thermo-collector-long", "full name from argv[0]");
        assert!(p.cpu_percent.unwrap() > 0.0, "{p:?}");
        assert_eq!(p.private_working_set, 200 * page_size());
        // Birth = boot time + starttime / USER_HZ, in µs; stable across scans.
        let b0 = procs.iter().find(|p| p.pid == 1).unwrap().birth;
        let s2 = c.sample();
        let b1 = s2
            .processes
            .ok()
            .unwrap()
            .iter()
            .find(|p| p.pid == 1)
            .unwrap()
            .birth;
        assert_eq!(b0, b1);
        assert_eq!(b0 % 10_000, c.procs.boot_us % 10_000);
        // Sensors, GPU, power, memory, disks.
        assert!(s1
            .sensors
            .iter()
            .any(|s| s.kind == SensorKind::Cpu && s.celsius == 54.375));
        assert!(s1
            .sensors
            .iter()
            .any(|s| s.kind == SensorKind::Disk && s.label.contains("nvme0n1")));
        assert!(s1.sensor_gaps.iter().all(|g| g.kind != SensorKind::Cpu));
        assert_eq!(s1.gpu.ok().unwrap().total_percent, Some(7.0));
        assert!(s1.power.gpu.reason().unwrap().contains("APU package"));
        let m = s1.memory.ok().unwrap();
        assert_eq!(m.total, 4 << 30);
        assert_eq!(m.in_use, Some((4194304 - 4121992) * 1024));
        let d = s1.disks.ok().unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].mount, "/");
        assert_eq!(d[0].label, "HDDs/.ix-virt/containers/thermo-debian");
        assert!(c.diagnostics()["hwmon"].as_array().unwrap().len() >= 5);
        drop(dir);
    }

    /// Review round 1, finding 6: `exec()` keeps (pid, starttime) — the identity and the CPU
    /// baseline survive — but replaces the command name and executable; the scan must show the
    /// current ones. Details first disabled, then enabled, are fetched once enabled.
    #[test]
    fn exec_refreshes_name_and_details_but_keeps_identity() {
        let (dir, roots) = fixture("exec");
        let p = roots.proc_.join("4242");
        let stat = |comm: &str, utime: u32| {
            format!("4242 ({comm}) R 1 4242 4242 0 -1 0 0 0 0 0 {utime} 20 0 0 20 0 3 0 9300000 1000 300 0")
        };
        std::fs::write(p.join("stat"), stat("sh", 100)).unwrap();
        std::fs::remove_file(p.join("cmdline")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", p.join("exe")).unwrap();
        let mut c = LinuxCollector::with_roots(roots.clone());
        c.set_options(SampleOptions {
            processes_every_ms: 0,
            process_details: false,
            ..SampleOptions::default()
        });
        let find = |s: &Sample| {
            s.processes
                .ok()
                .unwrap()
                .iter()
                .find(|p| p.pid == 4242)
                .cloned()
                .unwrap()
        };
        let a = find(&c.sample());
        assert_eq!(
            (a.name.as_str(), a.exe.as_deref()),
            ("sh", None),
            "details off"
        );
        c.set_options(SampleOptions {
            processes_every_ms: 0,
            ..SampleOptions::default()
        });
        let b = find(&c.sample());
        assert_eq!(
            b.exe.as_deref(),
            Some("/bin/sh"),
            "details fetched once enabled"
        );
        // exec: same pid and starttime, new comm, new executable, CPU keeps counting.
        std::fs::write(p.join("stat"), stat("database", 160)).unwrap();
        std::fs::remove_file(p.join("exe")).unwrap();
        std::os::unix::fs::symlink("/usr/lib/db/database", p.join("exe")).unwrap();
        let x = find(&c.sample());
        assert_eq!(x.name, "database");
        assert_eq!(x.exe.as_deref(), Some("/usr/lib/db/database"));
        assert_eq!(x.birth, a.birth, "same identity across exec");
        assert!(
            x.cpu_percent.is_some_and(|p| p > 0.0),
            "CPU baseline kept: {x:?}"
        );
        drop(dir);
    }

    /// Review round 2, residual of finding 6: an exec that keeps `comm` (same basename in another
    /// directory, or two long names sharing the first 15 bytes) still refreshes the executable and
    /// the full name; identity and CPU baseline survive.
    #[test]
    fn exec_with_the_same_comm_refreshes_exe_and_name() {
        let (dir, roots) = fixture("exec-samecomm");
        let p = roots.proc_.join("4242");
        let stat = |utime: u32| {
            format!("4242 (abcdefghijklmno) R 1 4242 4242 0 -1 0 0 0 0 0 {utime} 20 0 0 20 0 3 0 9300000 1000 300 0")
        };
        let exec = |path: &str, utime: u32| {
            std::fs::write(p.join("stat"), stat(utime)).unwrap();
            std::fs::write(p.join("cmdline"), format!("{path}\0--x\0")).unwrap();
            let _ = std::fs::remove_file(p.join("exe"));
            std::os::unix::fs::symlink(path, p.join("exe")).unwrap();
        };
        exec("/opt/a/abcdefghijklmno_A", 100);
        let mut c = LinuxCollector::with_roots(roots.clone());
        c.set_options(SampleOptions {
            processes_every_ms: 0,
            ..SampleOptions::default()
        });
        let find = |s: &Sample| {
            s.processes
                .ok()
                .unwrap()
                .iter()
                .find(|p| p.pid == 4242)
                .cloned()
                .unwrap()
        };
        let a = find(&c.sample());
        assert_eq!(a.name, "abcdefghijklmno_A");
        // Long names sharing the 15-byte comm prefix.
        exec("/opt/b/abcdefghijklmno_B", 150);
        let b = find(&c.sample());
        assert_eq!(b.exe.as_deref(), Some("/opt/b/abcdefghijklmno_B"));
        assert_eq!(b.name, "abcdefghijklmno_B");
        assert_eq!(b.birth, a.birth);
        assert!(
            b.cpu_percent.is_some_and(|x| x > 0.0),
            "CPU baseline kept: {b:?}"
        );
        // The same basename in another directory.
        exec("/opt/c/abcdefghijklmno_B", 200);
        let x = find(&c.sample());
        assert_eq!(x.exe.as_deref(), Some("/opt/c/abcdefghijklmno_B"));
        assert!(x.cpu_percent.is_some_and(|x| x > 0.0));
        // An executable link the collector cannot read (another user's process): the name
        // follows the command line within the bounded refresh interval.
        std::fs::remove_file(p.join("exe")).unwrap();
        std::fs::write(p.join("cmdline"), "/opt/d/abcdefghijklmno_D\0").unwrap();
        std::fs::write(p.join("stat"), stat(250)).unwrap();
        c.set_details_refresh(std::time::Duration::ZERO);
        let y = find(&c.sample());
        assert_eq!(
            (y.name.as_str(), y.exe.as_deref()),
            ("abcdefghijklmno_D", None)
        );
        assert_eq!(y.birth, a.birth);
        drop(dir);
    }

    /// Review round 1, finding 5: `/proc/stat` lists online CPUs only. Offlining one must not
    /// suppress the others, and the topology must follow the set (0,6,11,21 → 0,11,21 → 0,6,11,21).
    #[test]
    fn cpu_offline_and_online_rebuild_the_topology() {
        let (dir, roots) = fixture("hotplug");
        let mut c = LinuxCollector::with_roots(roots.clone());
        // (cpu, cumulative busy ticks, cumulative idle ticks)
        let stat = |rows: &[(u32, u64, u64)]| {
            let mut t = String::from("cpu  0 0 0 0 0 0 0 0 0 0\n");
            for (k, busy, idle) in rows {
                t += &format!("cpu{k} {busy} 0 0 {idle} 0 0 0 0 0 0\n");
            }
            std::fs::write(roots.proc_.join("stat"), t).unwrap();
        };
        stat(&[(0, 0, 0), (6, 0, 0), (11, 0, 0), (21, 0, 0)]);
        c.sample();
        stat(&[(0, 50, 950), (6, 10, 990), (11, 20, 980), (21, 30, 970)]);
        assert_eq!(c.sample().cpu.unwrap().cores.len(), 4);
        assert!(!c.take_topology_change());
        // cpu6 goes offline.
        stat(&[(0, 100, 1900), (11, 40, 1960), (21, 60, 1940)]);
        let s = c.sample();
        assert!(c.take_topology_change(), "the CPU set changed");
        assert_eq!(c.topology().logical_cpus, 3);
        assert_eq!(c.host_extra().kernel_ids, vec![0, 11, 21]);
        let ids: Vec<Vec<u32>> = c.topology().groups.iter().map(|g| g.ids.clone()).collect();
        assert_eq!(
            ids,
            vec![vec![0], vec![1, 2]],
            "groups follow the dense ids"
        );
        assert!(
            s.cpu.is_none(),
            "a new baseline for the new set, never zero-filled"
        );
        assert_eq!(s.cpu_times.len(), 3);
        stat(&[(0, 150, 2850), (11, 60, 2940), (21, 90, 2910)]);
        let s = c.sample();
        let cpu = s.cpu.expect("the remaining CPUs are measured again");
        let busy: Vec<f64> = cpu.cores.iter().map(|x| x.busy.round()).collect();
        assert_eq!(busy, vec![5.0, 2.0, 3.0]);
        // cpu6 comes back.
        stat(&[
            (0, 200, 3800),
            (6, 10, 990),
            (11, 80, 3920),
            (21, 120, 3880),
        ]);
        c.sample();
        assert!(c.take_topology_change());
        assert_eq!(c.topology().logical_cpus, 4);
        stat(&[
            (0, 250, 4750),
            (6, 20, 1980),
            (11, 100, 4900),
            (21, 150, 4850),
        ]);
        assert_eq!(c.sample().cpu.unwrap().cores.len(), 4);
        drop(dir);
    }

    #[test]
    fn meminfo_mapping() {
        let m = parse::meminfo(
            "MemTotal: 1000 kB\nMemAvailable: 600 kB\nMemFree: 100 kB\nCached: 400 kB\nBuffers: 50 kB\n\
             SReclaimable: 30 kB\nShmem: 80 kB\nSwapTotal: 200 kB\nSwapFree: 150 kB\nZswap: 0 kB\n",
        );
        let x = memory(&m);
        assert_eq!(x.in_use, Some(400 * 1024));
        assert_eq!(x.cached, Some(400 * 1024));
        assert_eq!(x.page_file_used, Some(50 * 1024));
        assert_eq!(x.compressed, None);
        assert_eq!(x.load_percent, 40);
    }
}

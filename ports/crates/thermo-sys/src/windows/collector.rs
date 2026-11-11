//! `Collector` implementation for Windows. One `sample()` reads the fast sources every time
//! (per-CPU times, processes, memory, RAPL) and the slower ones on their own cadence with
//! sample-and-hold (GPU engines 1 Hz, NVMe temperature 5 s, volumes 15 s), reporting their age.

use super::adl::{Adl, AdlReading};
use super::counters::FastCounters;
use super::cputemp::{self, CpuTempDetection};
use super::d3dkmt;
use super::disks::{self, PhysicalDisk};
use super::gpu::GpuReader;
use super::nt::NtReader;
use super::nvml::Nvml;
use super::process::ProcessTracker;
use super::topology::read_topology;
use super::util::{now_ns, unix_ms};
use crate::model::*;
use crate::ntinfo;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// NVMe temperature queries go to the drive firmware (~8 ms per disk measured): they run on their own
/// thread so they never delay a 250 ms sample.
struct NvmePoller {
    latest: Arc<Mutex<Option<Held<Vec<PhysicalDisk>>>>>,
    every_ms: Arc<AtomicU64>,
    last_cost_us: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NvmePoller {
    fn start(every_ms: u64) -> NvmePoller {
        let latest = Arc::new(Mutex::new(None));
        let every = Arc::new(AtomicU64::new(every_ms));
        let cost = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (l, e, c, s) = (latest.clone(), every.clone(), cost.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("thermo-nvme".into())
            .spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    let t = Instant::now();
                    let v = disks::physical_disks(true);
                    c.store(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                    if let Ok(mut g) = l.lock() {
                        *g = Some(Held {
                            t: now_ns(),
                            value: v,
                        });
                    }
                    let mut waited = 0;
                    while waited < e.load(Ordering::Relaxed) && !s.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                        waited += 50;
                    }
                }
            })
            .ok();
        NvmePoller {
            latest,
            every_ms: every,
            last_cost_us: cost,
            stop,
            thread,
        }
    }
}

impl Drop for NvmePoller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Sensors, fans, GPU power, gaps and the raw ADL readings of one sensor pass.
type SensorPass = (
    Vec<Sensor>,
    Vec<Fan>,
    Avail<PowerReading>,
    Vec<SensorGap>,
    Vec<AdlReading>,
);

struct Held<T> {
    t: u64,
    value: T,
}

pub struct WindowsCollector {
    topo: HostTopology,
    opts: SampleOptions,
    nt: NtReader,
    procs: ProcessTracker,
    fast: Result<FastCounters, String>,
    gpu: Result<GpuReader, String>,
    adl: Result<Adl, String>,
    nvml: Result<Nvml, String>,
    cpu_temp: CpuTempDetection,
    prev_cpu: Option<(u64, Vec<CpuTimes>)>,
    seq: u64,
    names: HashMap<u32, (u64, String)>,
    held_gpu: Option<Held<Avail<GpuSection>>>,
    held_procs: Option<Held<Avail<Vec<ProcessInfo>>>>,
    compressed: Option<u64>,
    held_sensors: Option<Held<SensorPass>>,
    nvme: NvmePoller,
    held_disks: Option<Held<Avail<Vec<Disk>>>>,
    pub init_ms: BTreeMap<String, f64>,
}

fn due<T>(h: &Option<Held<T>>, now: u64, every_ms: u64) -> bool {
    h.as_ref().is_none_or(|h| {
        now.saturating_sub(h.t) >= every_ms.saturating_mul(1_000_000).saturating_sub(5_000_000)
    })
}

fn mark(name: &str, t: Instant, timing: &mut BTreeMap<String, f64>) {
    timing.insert(name.to_string(), t.elapsed().as_secs_f64() * 1e6);
}

fn age(h: &Option<Held<impl Sized>>, now: u64) -> Option<f64> {
    h.as_ref().map(|h| now.saturating_sub(h.t) as f64 / 1e6)
}

impl WindowsCollector {
    pub fn new() -> Result<Self, String> {
        let mut init_ms = BTreeMap::new();
        let mut timed = |name: &str, t: Instant| {
            init_ms.insert(name.to_string(), t.elapsed().as_secs_f64() * 1e3);
        };
        let t = Instant::now();
        let topo = read_topology()?;
        timed("topology", t);
        let t = Instant::now();
        let fast = FastCounters::new();
        timed("pdh_fast", t);
        let t = Instant::now();
        let gpu = GpuReader::new();
        timed("pdh_gpu", t);
        let t = Instant::now();
        let adl = Adl::load();
        timed("adl", t);
        let t = Instant::now();
        let nvml = Nvml::load();
        timed("nvml", t);
        let t = Instant::now();
        let cpu_temp = cputemp::detect();
        timed("cpu_temp_detection", t);
        let nt = NtReader::new(topo.processor_groups as usize);
        Ok(WindowsCollector {
            topo,
            opts: SampleOptions::default(),
            nt,
            procs: ProcessTracker::default(),
            fast,
            gpu,
            adl,
            nvml,
            cpu_temp,
            prev_cpu: None,
            seq: 0,
            names: HashMap::new(),
            held_gpu: None,
            held_procs: None,
            compressed: None,
            held_sensors: None,
            nvme: NvmePoller::start(SampleOptions::default().nvme_every_ms),
            held_disks: None,
            init_ms,
        })
    }

    fn read_sensors(&mut self) -> SensorPass {
        let mut sensors = Vec::new();
        let mut fans = Vec::new();
        let mut gaps = Vec::new();
        let mut gpu_power: Avail<PowerReading> =
            Avail::unavailable("no GPU power source (ADL/NVML absent)");
        let mut readings = Vec::new();
        let mut vendor_temp = false;
        match &self.adl {
            Ok(adl) => {
                for (n, a) in adl.adapters.iter().enumerate() {
                    match adl.read(a) {
                        Ok(r) => {
                            for (id, label, kind, c) in &r.temperatures {
                                sensors.push(Sensor {
                                    id: format!("adl{n}.{id}"),
                                    label: label.clone(),
                                    kind: *kind,
                                    celsius: *c,
                                    source: "AMD ADL PMLog".into(),
                                });
                                vendor_temp |= *kind == SensorKind::Gpu;
                            }
                            if r.fan_rpm.is_some() || r.fan_percent.is_some() {
                                fans.push(Fan {
                                    id: format!("adl{n}.fan"),
                                    label: "GPU fan".into(),
                                    rpm: r.fan_rpm,
                                    percent: r.fan_percent,
                                    source: "AMD ADL PMLog".into(),
                                });
                            }
                            if let Some(w) = r.asic_power_w {
                                gpu_power = Avail::Ok(PowerReading {
                                    watts: w,
                                    label: format!("{} ASIC", r.adapter),
                                    source: "AMD ADL PMLog ASIC_POWER".into(),
                                });
                            }
                            readings.push(r);
                        }
                        Err(e) => gaps.push(SensorGap {
                            kind: SensorKind::Gpu,
                            label: a.name.clone(),
                            reason: e,
                        }),
                    }
                }
            }
            Err(e) => {
                if self
                    .gpu
                    .as_ref()
                    .is_ok_and(|g| g.dxgi.iter().any(|d| d.vendor_id == 0x1002))
                {
                    gaps.push(SensorGap {
                        kind: SensorKind::Gpu,
                        label: "AMD GPU".into(),
                        reason: e.clone(),
                    });
                }
            }
        }
        if let Ok(nv) = &self.nvml {
            for r in nv.read() {
                if let Some(c) = r.celsius {
                    sensors.push(Sensor {
                        id: format!("nvml{}.gpu", r.index),
                        label: format!("{} GPU", r.name),
                        kind: SensorKind::Gpu,
                        celsius: c,
                        source: "NVIDIA NVML".into(),
                    });
                    vendor_temp = true;
                }
                if let Some(p) = r.fan_percent {
                    fans.push(Fan {
                        id: format!("nvml{}.fan", r.index),
                        label: format!("{} fan", r.name),
                        rpm: None,
                        percent: Some(p),
                        source: "NVIDIA NVML".into(),
                    });
                }
                if let Some(w) = r.power_w {
                    gpu_power = Avail::Ok(PowerReading {
                        watts: w,
                        label: r.name.clone(),
                        source: "NVIDIA NVML power usage".into(),
                    });
                }
            }
        }
        // Vendor-neutral fallback: the WDDM perf data Task Manager shows.
        if !vendor_temp {
            if let Ok(g) = &self.gpu {
                for d in g.dxgi.iter().filter(|d| !d.software) {
                    let (hi, lo) = parse_luid(&d.luid);
                    match d3dkmt::perf_data(hi, lo) {
                        Ok(p) => {
                            if let Some(c) = p.celsius {
                                sensors.push(Sensor {
                                    id: format!("wddm.{}", d.luid),
                                    label: format!("{} GPU", d.name),
                                    kind: SensorKind::Gpu,
                                    celsius: c,
                                    source: "D3DKMT adapter perf data".into(),
                                });
                            }
                        }
                        Err(e) => gaps.push(SensorGap {
                            kind: SensorKind::Gpu,
                            label: d.name.clone(),
                            reason: e,
                        }),
                    }
                }
            }
        }
        if !self.cpu_temp.usable || !sensors.iter().any(|s| s.kind == SensorKind::Cpu) {
            gaps.push(SensorGap {
                kind: SensorKind::Cpu,
                label: "CPU".into(),
                reason: self.cpu_temp.verdict.clone(),
            });
        }
        (sensors, fans, gpu_power, gaps, readings)
    }

    pub fn cpu_temp_detection(&self) -> &CpuTempDetection {
        &self.cpu_temp
    }
}

pub fn parse_luid(s: &str) -> (i32, u32) {
    let mut parts = s.split('_');
    let hi = parts
        .next()
        .and_then(|p| u32::from_str_radix(p.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    let lo = parts
        .next()
        .and_then(|p| u32::from_str_radix(p.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0);
    (hi as i32, lo)
}

impl Collector for WindowsCollector {
    fn topology(&self) -> &HostTopology {
        &self.topo
    }

    fn set_options(&mut self, options: SampleOptions) {
        self.nvme
            .every_ms
            .store(options.nvme_every_ms, Ordering::Relaxed);
        self.opts = options;
    }

    fn sample(&mut self) -> Sample {
        let mut timing = BTreeMap::new();
        let mut ages = BTreeMap::new();
        let t = Instant::now();
        let cpu_times = self.nt.cpu_times().unwrap_or_default();
        let t_ns = now_ns();
        let (interval_ns, cpu) = match &self.prev_cpu {
            Some((pt, prev)) => (
                Some(t_ns.saturating_sub(*pt)),
                ntinfo::cpu_load(prev, &cpu_times),
            ),
            None => (None, None),
        };
        if !cpu_times.is_empty() {
            self.prev_cpu = Some((t_ns, cpu_times.clone()));
        }
        mark("cpu", t, &mut timing);

        if self.opts.processes && due(&self.held_procs, t_ns, self.opts.processes_every_ms) {
            let t = Instant::now();
            let v = match self.nt.processes(false) {
                Ok(raw) => {
                    mark("processes_query", t, &mut timing);
                    self.compressed = raw
                        .iter()
                        .find(|p| p.name == "Memory Compression")
                        .map(|p| p.working_set);
                    let list = self.procs.update(&raw, t_ns, self.opts.process_details);
                    self.names = list
                        .iter()
                        .map(|p| (p.pid, (p.birth, p.name.clone())))
                        .collect();
                    Avail::Ok(list)
                }
                Err(e) => Avail::unavailable(e),
            };
            self.held_procs = Some(Held { t: t_ns, value: v });
            mark("processes", t, &mut timing);
        }
        let processes = match (&self.held_procs, self.opts.processes) {
            (Some(h), true) => h.value.clone(),
            (_, false) => Avail::unavailable("disabled by options"),
            (None, true) => Avail::unavailable("not sampled"),
        };
        let compressed = self.compressed;
        let t = Instant::now();
        let pagefiles = self.nt.pagefiles();
        let page = self.topo.page_size.max(4096);
        let (memory, cpu_power, extra_power) = match &mut self.fast {
            Ok(f) => {
                let _ = f.collect();
                let m = f.memory(&pagefiles, compressed, page);
                let (p, x) = f.cpu_power();
                (m, p, x)
            }
            Err(e) => (
                Avail::unavailable(e.clone()),
                Avail::unavailable(e.clone()),
                Vec::new(),
            ),
        };
        mark("memory_power", t, &mut timing);

        let now = now_ns();
        if due(&self.held_gpu, now, self.opts.gpu_every_ms) {
            let t = Instant::now();
            let v = match &mut self.gpu {
                Ok(g) => g.sample(&self.names).into(),
                Err(e) => Avail::unavailable(e.clone()),
            };
            self.held_gpu = Some(Held { t: now, value: v });
            mark("gpu", t, &mut timing);
        }
        if due(&self.held_sensors, now, self.opts.sensors_every_ms) {
            let t = Instant::now();
            let v = self.read_sensors();
            self.held_sensors = Some(Held { t: now, value: v });
            mark("sensors", t, &mut timing);
        }
        if due(&self.held_disks, now, self.opts.disks_every_ms) {
            let t = Instant::now();
            self.held_disks = Some(Held {
                t: now,
                value: disks::volumes().into(),
            });
            mark("disks", t, &mut timing);
        }
        for (k, v) in [
            ("processes", age(&self.held_procs, now)),
            ("gpu", age(&self.held_gpu, now)),
            ("sensors", age(&self.held_sensors, now)),
            ("disks", age(&self.held_disks, now)),
        ] {
            if let Some(v) = v {
                ages.insert(k.to_string(), v);
            }
        }

        let (mut sensors, fans, gpu_power, mut gaps) = match &self.held_sensors {
            Some(h) => (
                h.value.0.clone(),
                h.value.1.clone(),
                h.value.2.clone(),
                h.value.3.clone(),
            ),
            None => (
                Vec::new(),
                Vec::new(),
                Avail::unavailable("not sampled"),
                Vec::new(),
            ),
        };
        let nvme = match self.nvme.latest.lock() {
            Ok(g) => match g.as_ref() {
                Some(h) => {
                    ages.insert("nvme".into(), now.saturating_sub(h.t) as f64 / 1e6);
                    h.value.clone()
                }
                None => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        for d in &nvme {
            match (d.temperatures.first(), &d.temperature_error) {
                (Some(&(_, c)), _) => sensors.push(Sensor {
                    id: format!("disk{}", d.number),
                    label: d
                        .product
                        .clone()
                        .unwrap_or_else(|| format!("Disk {}", d.number)),
                    kind: SensorKind::Disk,
                    celsius: c,
                    source: "IOCTL_STORAGE_QUERY_PROPERTY StorageDeviceTemperatureProperty".into(),
                }),
                (None, Some(e)) => gaps.push(SensorGap {
                    kind: SensorKind::Disk,
                    label: d
                        .product
                        .clone()
                        .unwrap_or_else(|| format!("Disk {}", d.number)),
                    reason: e.clone(),
                }),
                _ => {}
            }
        }
        let disks = match self.held_disks.as_ref().map(|h| h.value.clone()) {
            Some(Avail::Ok(mut list)) => {
                for v in list.iter_mut() {
                    if let Some(p) = v
                        .physical_disk
                        .and_then(|n| nvme.iter().find(|d| d.number == n))
                    {
                        v.device = p.product.clone();
                        v.bus = p.bus.clone();
                        v.temperature = p.temperatures.first().map(|t| t.1);
                    }
                }
                Avail::Ok(list)
            }
            Some(other) => other,
            None => Avail::unavailable("not sampled"),
        };
        let seq = self.seq;
        self.seq += 1;
        Sample {
            seq,
            t_ns,
            unix_ms: unix_ms(),
            interval_ns,
            cpu_times,
            cpu,
            processes,
            gpu: self
                .held_gpu
                .as_ref()
                .map(|h| h.value.clone())
                .unwrap_or_else(|| Avail::unavailable("not sampled")),
            memory,
            disks,
            sensors,
            sensor_gaps: gaps,
            fans,
            power: Power {
                cpu: cpu_power,
                gpu: gpu_power,
                extra: extra_power,
            },
            ages_ms: ages,
            timing_us: timing,
        }
    }

    fn diagnostics(&mut self) -> serde_json::Value {
        let thermal = match &mut self.fast {
            Ok(f) => f.thermal_zones().map_err(|e| e.to_string()),
            Err(e) => Err(e.clone()),
        };
        let wddm: Vec<_> = match &self.gpu {
            Ok(g) => g
                .dxgi
                .iter()
                .map(|d| {
                    let (hi, lo) = parse_luid(&d.luid);
                    json!({"adapter": d.name, "luid": d.luid, "vendor": format!("0x{:04x}", d.vendor_id), "device": format!("0x{:04x}", d.device_id),
                           "software": d.software, "dedicated": d.dedicated, "shared": d.shared, "perf_data": d3dkmt::perf_data(hi, lo).map_err(|e| e.to_string())})
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        let adl = match &self.adl {
            Ok(a) => {
                json!({"loaded": true, "notes": a.notes, "adapters": a.adapters, "readings": a.adapters.iter().map(|x| a.read(x).map_err(|e| e.to_string())).collect::<Vec<_>>()})
            }
            Err(e) => json!({"loaded": false, "reason": e}),
        };
        let nvml = match &self.nvml {
            Ok(n) => json!({"loaded": true, "devices": n.read()}),
            Err(e) => json!({"loaded": false, "reason": e}),
        };
        json!({
            "init_ms": self.init_ms,
            "pdh_fast": match &self.fast { Ok(f) => json!({"ok": true, "add_errors": f.errors}), Err(e) => json!({"ok": false, "reason": e}) },
            "pdh_gpu": match &self.gpu { Ok(g) => json!({"ok": true, "last_collect_us": g.last_collect_cost_us}), Err(e) => json!({"ok": false, "reason": e}) },
            "thermal_zones": thermal,
            "cpu_temperature": self.cpu_temp,
            "adl": adl,
            "nvml": nvml,
            "wddm_adapters": wddm,
            "physical_disks": disks::physical_disks(true),
            "nvme_poll_cost_us": self.nvme.last_cost_us.load(Ordering::Relaxed),
        })
    }
}

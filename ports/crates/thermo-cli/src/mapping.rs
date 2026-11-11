//! thermo-sys model → Mac wire/JSON shapes. OS-neutral (thermo-sys' model compiles everywhere),
//! so the golden tests run on every OS.
//!
//! TODO(move to thermo-core): [`disk_space`] and [`memory_breakdown`] are what the app's
//! `ShareSource::disks` / snapshot memory need too; one shared mapping keeps `thermo disks` and the
//! pull API identical.

use serde_json::{json, Map, Value};
use thermo_sys::model::{Avail, Disk, PowerReading, Sample, SensorKind};
use thermo_wire::{DiskSpace, MemoryBreakdown};

/// One volume as Home Hub receives it (Mac `DiskSampler`: name = device model, else the volume
/// label, else the mount). Windows reports per fixed volume (`C:\`, `D:\`); `physicalDevice` names
/// the backing disk (`PhysicalDrive1`) when the volume maps to exactly one, and the NVMe temperature
/// is that disk's own sensor. Invalid rows are dropped, at most 32.
pub fn disk_space(d: &Disk) -> Option<DiskSpace> {
    let name = [d.device.as_deref(), Some(d.label.as_str())]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(d.mount.as_str());
    let name: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    let mut row = DiskSpace::new(&name, &d.mount, &d.fs, d.total, d.free);
    row.physical_device = d.physical_disk.map(|n| format!("PhysicalDrive{n}"));
    row.temperature = d
        .temperature
        .filter(|t| d.physical_disk.is_some() && (-30.0..=150.0).contains(t));
    (row.total > 0 && row.validate().is_ok()).then_some(row)
}

pub fn disk_spaces(disks: &[Disk]) -> Vec<DiskSpace> {
    disks.iter().filter_map(disk_space).take(32).collect()
}

/// "Memory used" as the Mac means it: Task Manager's In use (total − available − modified), else
/// total − available.
pub fn mem_used(m: &thermo_sys::model::Memory) -> u64 {
    m.in_use
        .unwrap_or(m.total.saturating_sub(m.available))
        .min(m.total)
}

/// `MemoryBreakdown` for Windows: no GPU split (dedicated VRAM is not system memory), no pressure
/// level (Windows has none — never guessed), swap = page file in use.
pub fn memory_breakdown(m: &thermo_sys::model::Memory) -> Option<MemoryBreakdown> {
    if m.total == 0 {
        return None;
    }
    let mut b = MemoryBreakdown::new(m.total, mem_used(m));
    b.swap_used = m.page_file_used;
    b.compressed = m.compressed.filter(|c| *c <= m.total);
    b.cached = m.cached.filter(|c| *c <= m.total);
    b.free = m.free.filter(|c| *c <= m.total);
    b.validate().ok().map(|_| b)
}

fn hardware_gpus(s: &Sample) -> Vec<&thermo_sys::model::GpuAdapter> {
    s.gpu
        .ok()
        .map(|g| g.adapters.iter().filter(|a| !a.software).collect())
        .unwrap_or_default()
}

fn sum(v: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    let mut any = false;
    let mut total = 0u64;
    for x in v.flatten() {
        any = true;
        total = total.saturating_add(x);
    }
    any.then_some(total)
}

pub fn hottest(s: &Sample, kind: SensorKind) -> Option<f64> {
    s.sensors
        .iter()
        .filter(|x| x.kind == kind && x.celsius.is_finite())
        .map(|x| x.celsius)
        .reduce(f64::max)
}

/// The summary both outputs share.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SensorSummary {
    pub gpu_percent: Option<f64>,
    pub gpu_mem: Option<u64>,
    pub gpu_mem_total: Option<u64>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    pub swap_used: Option<u64>,
    pub cpu_percent: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub gpu_hotspot: Option<f64>,
    pub cpu_power: Option<f64>,
    pub gpu_power: Option<f64>,
}

pub fn summary(s: &Sample) -> SensorSummary {
    let gpus = hardware_gpus(s);
    let m = s.memory.ok();
    SensorSummary {
        gpu_percent: s.gpu.ok().and_then(|g| g.total_percent),
        gpu_mem: sum(gpus.iter().map(|a| a.dedicated_used)),
        gpu_mem_total: sum(gpus.iter().map(|a| a.dedicated_total)),
        mem_used: m.map(mem_used),
        mem_total: m.map(|m| m.total),
        swap_used: m.and_then(|m| m.page_file_used),
        cpu_percent: s.cpu.as_ref().map(|c| c.total.busy),
        cpu_temp: hottest(s, SensorKind::Cpu),
        gpu_temp: hottest(s, SensorKind::Gpu),
        gpu_hotspot: hottest(s, SensorKind::GpuHotspot),
        cpu_power: s.power.cpu.ok().map(|p| p.watts),
        gpu_power: s.power.gpu.ok().map(|p| p.watts),
    }
}

fn power(p: &Avail<PowerReading>) -> Value {
    match p {
        Avail::Ok(r) => json!({"watts": r.watts, "label": r.label, "source": r.source}),
        Avail::Unavailable(why) => json!({"unavailable": why}),
    }
}

/// What a plain (unelevated, service-less) read cannot show, with the reason.
pub fn needs_service(s: &Sample, elevated: Option<bool>) -> Map<String, Value> {
    let mut m = Map::new();
    if let Some(g) = s.sensor_gaps.iter().find(|g| g.kind == SensorKind::Cpu) {
        m.insert(
            "cpuTemperature".into(),
            json!(if g.reason.contains("PawnIO") {
                format!("{}; read by the ThermoCollector service", g.reason)
            } else {
                format!(
                    "{} (needs the PawnIO driver; read by the ThermoCollector service)",
                    g.reason
                )
            }),
        );
    }
    m.insert(
        "perCoreAttribution".into(),
        json!("per-core breakdown by app = ETW CSwitch trace, run on demand by the ThermoCollector service (administrator)"),
    );
    if elevated != Some(true) {
        m.insert(
            "otherUsersProcesses".into(),
            json!("executable path and user of other users' and system processes need an elevated console or the service"),
        );
    }
    m
}

/// `thermo sensors --json`: the Mac's `--sensors` keys plus a `windows` object.
pub fn sensors_json(s: &Sample, elevated: Option<bool>) -> Value {
    let x = summary(s);
    let breakdown = s.memory.ok().and_then(memory_breakdown);
    let mut o = Map::new();
    o.insert("gpuPercent".into(), json!(x.gpu_percent));
    o.insert("gpuMem".into(), json!(x.gpu_mem));
    // Mac: memory the GPU driver allocated in unified memory. No Windows counterpart.
    o.insert("gpuMemAlloc".into(), Value::Null);
    o.insert("memPressure".into(), Value::Null);
    o.insert("memPressureKernel".into(), Value::Null);
    o.insert("swapUsed".into(), json!(x.swap_used));
    o.insert("memUsed".into(), json!(x.mem_used.unwrap_or(0)));
    o.insert("memTotal".into(), json!(x.mem_total.unwrap_or(0)));
    if let Some(b) = &breakdown {
        o.insert("memoryBreakdown".into(), crate::out::to_value(b));
        o.insert(
            "memoryBreakdownDerived".into(),
            json!({"appsAndSystem": null, "available": b.total - b.used, "gpuAvailable": null, "pressureName": null}),
        );
    }
    let gpus: Vec<Value> = hardware_gpus(s)
        .iter()
        .map(|a| {
            json!({"name": a.name, "utilization": a.utilization, "busiestEngine": a.busiest_engine,
                   "dedicatedUsed": a.dedicated_used, "dedicatedTotal": a.dedicated_total,
                   "sharedUsed": a.shared_used, "sharedTotal": a.shared_total})
        })
        .collect();
    let mem = s.memory.ok().map(|m| {
        json!({"available": m.available, "inUse": m.in_use, "modified": m.modified, "standby": m.standby,
               "free": m.free, "cached": m.cached, "compressed": m.compressed, "committed": m.committed,
               "commitLimit": m.commit_limit, "pageFileTotal": m.page_file_total, "pageFileUsed": m.page_file_used})
    });
    let sensors: Vec<Value> = s
        .sensors
        .iter()
        .map(|x| json!({"id": x.id, "label": x.label, "kind": x.kind, "celsius": x.celsius, "source": x.source}))
        .collect();
    let gaps: Vec<Value> = s
        .sensor_gaps
        .iter()
        .map(|g| json!({"kind": g.kind, "label": g.label, "reason": g.reason}))
        .collect();
    let fans: Vec<Value> = s
        .fans
        .iter()
        .map(|f| json!({"id": f.id, "label": f.label, "rpm": f.rpm, "percent": f.percent, "source": f.source}))
        .collect();
    o.insert(
        "windows".into(),
        json!({
            "cpuPercent": x.cpu_percent,
            "cpuTemperature": x.cpu_temp,
            "gpuTemperature": x.gpu_temp,
            "gpuHotspot": x.gpu_hotspot,
            "gpuMemTotal": x.gpu_mem_total,
            "gpuAdapters": gpus,
            "gpuSource": s.gpu.ok().map(|g| g.source.clone()),
            "gpuUnavailable": s.gpu.reason(),
            "memory": mem,
            "memoryUnavailable": s.memory.reason(),
            "sensors": sensors,
            "sensorGaps": gaps,
            "fans": fans,
            "power": {"cpu": power(&s.power.cpu), "gpu": power(&s.power.gpu)},
            "elevated": elevated,
            "needsService": Value::Object(needs_service(s, elevated)),
        }),
    );
    Value::Object(o)
}

/// Human rows (Mac `sensors` table + Windows rows).
pub fn sensors_rows(s: &Sample) -> Vec<Vec<String>> {
    use crate::out::{mem, pct, temp, watts, DASH};
    let x = summary(s);
    let cpu_gap = s
        .sensor_gaps
        .iter()
        .find(|g| g.kind == SensorKind::Cpu)
        .map(|_| format!("{DASH} (needs the PawnIO driver + service)"));
    let gpu_mem = match (x.gpu_mem, x.gpu_mem_total) {
        (Some(u), Some(t)) => format!("{} / {}", mem(Some(u)), mem(Some(t))),
        (u, _) => mem(u),
    };
    vec![
        vec!["CPU".into(), pct(x.cpu_percent)],
        vec!["GPU".into(), pct(x.gpu_percent)],
        vec!["GPU memory".into(), gpu_mem],
        vec![
            "Memory".into(),
            format!("{} / {}", mem(x.mem_used), mem(x.mem_total)),
        ],
        vec![
            "Memory pressure".into(),
            format!("{DASH} (no Windows equivalent)"),
        ],
        vec!["Page file in use".into(), mem(x.swap_used)],
        vec![
            "CPU temperature".into(),
            if x.cpu_temp.is_some() {
                temp(x.cpu_temp)
            } else {
                cpu_gap.unwrap_or_else(|| DASH.into())
            },
        ],
        vec!["GPU temperature".into(), temp(x.gpu_temp)],
        vec!["GPU hotspot".into(), temp(x.gpu_hotspot)],
        vec!["CPU power".into(), watts(x.cpu_power)],
        vec!["GPU power".into(), watts(x.gpu_power)],
    ]
}

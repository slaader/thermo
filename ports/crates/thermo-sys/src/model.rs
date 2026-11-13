//! Platform-neutral data model of one host. Compiles on every OS; only the back ends are cfg-gated.
//!
//! Rules carried over from the Mac collectors (Docs/SPEC.md, Docs/DATA-0.8.md):
//! * a missing measurement is `None` / [`Avail::Unavailable`] **with a reason**, never a substituted number;
//! * rates come from two cumulative reads over a real, measured interval; the first read is a baseline;
//! * a process is identified by `(pid, birth)`, birth = creation time in Unix microseconds, exactly the
//!   unit of the Mac `OwnerIdentity.birth`, so a reused PID is never merged with its predecessor.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A measured value or the reason it is not available. Serialises as `{"ok":…}` / `{"unavailable":"…"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Avail<T> {
    Ok(T),
    Unavailable(String),
}

impl<T> Avail<T> {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Avail::Unavailable(reason.into())
    }
    pub fn ok(&self) -> Option<&T> {
        match self {
            Avail::Ok(v) => Some(v),
            Avail::Unavailable(_) => None,
        }
    }
    pub fn into_ok(self) -> Option<T> {
        match self {
            Avail::Ok(v) => Some(v),
            Avail::Unavailable(_) => None,
        }
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            Avail::Ok(_) => None,
            Avail::Unavailable(r) => Some(r),
        }
    }
    pub fn is_ok(&self) -> bool {
        matches!(self, Avail::Ok(_))
    }
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Avail<U> {
        match self {
            Avail::Ok(v) => Avail::Ok(f(v)),
            Avail::Unavailable(r) => Avail::Unavailable(r),
        }
    }
}

impl<T, E: std::fmt::Display> From<Result<T, E>> for Avail<T> {
    fn from(r: Result<T, E>) -> Self {
        match r {
            Ok(v) => Avail::Ok(v),
            Err(e) => Avail::Unavailable(e.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Topology
// ---------------------------------------------------------------------------------------------

/// Static description of the host, read once.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HostTopology {
    pub host_name: String,
    /// Machine model, e.g. "Micro-Star International Co., Ltd. MS-7C35".
    pub model: Option<String>,
    /// Main board, e.g. "MEG X570 UNIFY (MS-7C35)".
    pub board: Option<String>,
    pub cpu_name: String,
    pub cpu_vendor: Option<String>,
    /// "Windows 11 Pro"
    pub os_name: String,
    /// "25H2 (OS build 26200.9974)"
    pub os_version: String,
    pub os_build: u32,
    pub logical_cpus: u32,
    pub physical_cores: u32,
    pub processor_groups: u32,
    pub memory_total: u64,
    pub page_size: u64,
    /// One entry per logical CPU, indexed by `id` (the dense, system-wide processor index that the
    /// per-CPU counters and ETW `ProcessorIndex` use).
    pub cpus: Vec<LogicalCpu>,
    /// Display groups, like the Mac `CoreGroupInfo` (name + ids): one per CCD / L3 domain on Ryzen.
    pub groups: Vec<CoreGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogicalCpu {
    pub id: u32,
    /// Windows processor group and number inside it.
    pub group: u16,
    pub number: u8,
    /// Physical core index (dense, 0-based).
    pub core: u32,
    /// Logical CPUs sharing this physical core (including this one), ascending.
    pub smt_siblings: Vec<u32>,
    /// Higher = faster core class (hybrid CPUs); 0 on homogeneous CPUs.
    pub efficiency_class: u8,
    /// Index of the L3 domain (CCD on Ryzen), if the cache topology was reported.
    pub l3_domain: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreGroup {
    /// "CCD 0", "Cluster 1", "Performance", "Efficiency" or "CPU".
    pub name: String,
    /// "ccd" | "l3" | "performance" | "efficiency" | "all".
    pub kind: String,
    pub ids: Vec<u32>,
    pub physical_cores: u32,
    pub l3_bytes: Option<u64>,
}

// ---------------------------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------------------------

/// Cumulative per-logical-CPU times in nanoseconds since boot. `kernel_ns` **excludes** idle
/// (Windows reports KernelTime including IdleTime; the back end subtracts it). DPC and interrupt
/// time are subsets of kernel time (Windows documents both as components of % Privileged Time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CpuTimes {
    pub idle_ns: u64,
    pub kernel_ns: u64,
    pub user_ns: u64,
    pub dpc_ns: u64,
    pub interrupt_ns: u64,
    pub interrupts: u32,
}

/// Load of one logical CPU over one real interval, percent of that interval (0–100).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct CoreLoad {
    pub id: u32,
    /// user + kernel (kernel includes DPC and interrupt).
    pub busy: f64,
    pub user: f64,
    /// Kernel time excluding DPC and interrupt.
    pub kernel: f64,
    pub dpc: f64,
    pub interrupt: f64,
    pub idle: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CpuLoad {
    /// Time-weighted mean of all logical CPUs (same definition as the Mac total CPU).
    pub total: CoreLoad,
    pub cores: Vec<CoreLoad>,
    /// The busiest logical CPU — a low average must never hide one saturated core.
    pub busiest: Option<u32>,
}

// ---------------------------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------------------------

/// Stable process identity, like the Mac `OwnerIdentity` (pid + birth in Unix µs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OwnerId {
    pub pid: u32,
    pub birth: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProcessInfo {
    pub pid: u32,
    /// Creation time, Unix microseconds (0 for the Idle process, whose creation time is 0).
    pub birth: u64,
    pub parent_pid: u32,
    pub session: u32,
    pub name: String,
    /// Full image path where readable (protected processes and some system processes are not).
    pub exe: Option<String>,
    /// DOMAIN\user of the primary token where readable.
    pub user: Option<String>,
    pub threads: u32,
    pub handles: u32,
    /// Cumulative CPU (user + kernel), ns.
    pub cpu_ns: u64,
    pub user_ns: u64,
    pub kernel_ns: u64,
    /// CPU over the last interval, 100 = one logical CPU fully used (Mac convention). `None` for a
    /// process first seen in this sample or on the baseline read. Computed from the process cycle
    /// time (TSC cycles, exact) when the TSC rate is calibrated, else from `cpu_ns` (Windows charges
    /// user/kernel time per 15.6 ms clock tick, so short bursts can read as 0) — see `cpu_source`.
    pub cpu_percent: Option<f64>,
    /// Cumulative CPU from the cycle counter, ns (`None` when no calibrated TSC).
    pub cycle_cpu_ns: Option<u64>,
    /// "cycles" or "ticks".
    pub cpu_source: String,
    /// Private working set — what Task Manager shows as "Memory".
    pub private_working_set: u64,
    pub working_set: u64,
    /// Private commit (PagefileUsage / "Commit size").
    pub private_bytes: u64,
}

// ---------------------------------------------------------------------------------------------
// GPU
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GpuSection {
    /// Max over adapters with engine data of the adapter utilisation, percent. `None` until two
    /// collections exist (rate counter baseline).
    pub total_percent: Option<f64>,
    pub adapters: Vec<GpuAdapter>,
    /// Processes with GPU engine use or GPU memory, sorted by `percent` descending.
    pub processes: Vec<GpuProcess>,
    /// Real interval of the engine counters, ms.
    pub interval_ms: Option<f64>,
    pub source: String,
    pub formula: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GpuAdapter {
    /// PDH form "0x00000000_0x00012AF9".
    pub luid: String,
    pub phys: u32,
    pub name: Option<String>,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub software: bool,
    /// Task-Manager formula: max over engines of the per-engine sum over processes, capped at 100.
    pub utilization: Option<f64>,
    pub busiest_engine: Option<String>,
    /// Per engine type: max over the engines of that type (each engine = sum over processes).
    pub engine_types: BTreeMap<String, f64>,
    pub dedicated_used: Option<u64>,
    pub shared_used: Option<u64>,
    pub dedicated_total: Option<u64>,
    pub shared_total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GpuProcess {
    pub pid: u32,
    pub birth: Option<u64>,
    pub name: Option<String>,
    /// Task-Manager "GPU" column: max over engines of this process's utilisation of that engine.
    pub percent: f64,
    pub busiest_engine: Option<String>,
    /// Per engine type: max over that type's engines of this process's utilisation.
    pub engine_types: BTreeMap<String, f64>,
    pub dedicated_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
}

// ---------------------------------------------------------------------------------------------
// Memory, disks
// ---------------------------------------------------------------------------------------------

/// Physical memory in Task Manager terms. `in_use` is the closest analogue of the Mac "Memory Used"
/// (it contains the compression store, kernel and driver memory, but not standby/modified cache).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Memory {
    pub total: u64,
    /// Standby + free + zero (GlobalMemoryStatusEx ullAvailPhys).
    pub available: u64,
    /// total − available − modified: the "In use" segment of the Task Manager composition bar.
    pub in_use: Option<u64>,
    pub modified: Option<u64>,
    pub standby: Option<u64>,
    pub free: Option<u64>,
    /// standby + modified — Task Manager "Cached".
    pub cached: Option<u64>,
    /// Physical memory held by the compression store (working set of "Memory Compression").
    pub compressed: Option<u64>,
    /// Commit charge and limit.
    pub committed: u64,
    pub commit_limit: u64,
    pub page_file_total: Option<u64>,
    pub page_file_used: Option<u64>,
    pub kernel_paged: u64,
    pub kernel_nonpaged: u64,
    pub load_percent: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Disk {
    /// "C:\"
    pub mount: String,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    pub used: u64,
    pub physical_disk: Option<u32>,
    /// Whole-disk block device on Linux (`nvme0n1`, `sda`); `physical_disk` is Windows' number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_name: Option<String>,
    pub device: Option<String>,
    pub bus: Option<String>,
    pub temperature: Option<f64>,
}

// ---------------------------------------------------------------------------------------------
// Sensors, fans, power
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    /// The CPU temperature the wire carries as `cpuTemperature` (AMD Tctl, Intel package).
    Cpu,
    /// Additional CPU die sensors (AMD Tccd per CCD, Tdie where Tctl is offset) — never folded
    /// into `cpuTemperature`.
    CpuDie,
    Gpu,
    GpuHotspot,
    GpuMemory,
    GpuVrm,
    Disk,
    Board,
    Liquid,
    /// Memory modules (DDR5 SPD hub `spd5118`, `jc42`) — Linux hwmon.
    Dram,
    /// Also what an unknown kind from a newer collector deserialises as.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sensor {
    pub id: String,
    pub label: String,
    pub kind: SensorKind,
    pub celsius: f64,
    pub source: String,
}

/// A sensor class that could not be read, and why. Lets the UI say "unavailable" honestly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SensorGap {
    pub kind: SensorKind,
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fan {
    pub id: String,
    pub label: String,
    pub rpm: Option<f64>,
    pub percent: Option<f64>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerReading {
    pub watts: f64,
    pub label: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Power {
    pub cpu: Avail<PowerReading>,
    pub gpu: Avail<PowerReading>,
    /// Additional rails (per-core RAPL, GPU chip/SoC) for diagnostics.
    pub extra: Vec<PowerReading>,
}

impl Default for Power {
    fn default() -> Self {
        Power {
            cpu: Avail::unavailable("not sampled yet"),
            gpu: Avail::unavailable("not sampled yet"),
            extra: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// One sample
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub seq: u64,
    /// Monotonic end of the sample, ns (QueryPerformanceCounter on Windows).
    pub t_ns: u64,
    /// Wall-clock end of the sample, Unix ms.
    pub unix_ms: u64,
    /// Real interval since the previous sample, `None` on the baseline read.
    pub interval_ns: Option<u64>,
    pub cpu_times: Vec<CpuTimes>,
    /// `None` on the baseline read (no zero-filling).
    pub cpu: Option<CpuLoad>,
    pub processes: Avail<Vec<ProcessInfo>>,
    pub gpu: Avail<GpuSection>,
    pub memory: Avail<Memory>,
    pub disks: Avail<Vec<Disk>>,
    pub sensors: Vec<Sensor>,
    pub sensor_gaps: Vec<SensorGap>,
    pub fans: Vec<Fan>,
    pub power: Power,
    /// Age of the slower sources (sample-and-hold), ms.
    pub ages_ms: BTreeMap<String, f64>,
    /// Wall time spent per part of this sample, µs.
    pub timing_us: BTreeMap<String, f64>,
}

/// What a sample should contain and how often the slower parts refresh (sample-and-hold between).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleOptions {
    pub processes: bool,
    /// Process snapshot cadence (sample-and-hold between; CPU % is over the real scan interval).
    pub processes_every_ms: u64,
    /// Resolve exe path and user once per new (pid, birth).
    pub process_details: bool,
    pub gpu_every_ms: u64,
    pub sensors_every_ms: u64,
    pub nvme_every_ms: u64,
    pub disks_every_ms: u64,
}

impl Default for SampleOptions {
    fn default() -> Self {
        SampleOptions {
            processes: true,
            processes_every_ms: 1000,
            process_details: true,
            gpu_every_ms: 1000,
            sensors_every_ms: 250,
            nvme_every_ms: 5000,
            disks_every_ms: 15000,
        }
    }
}

/// The sampling API every back end implements.
pub trait Collector: Send {
    fn topology(&self) -> &HostTopology;
    fn set_options(&mut self, options: SampleOptions);
    /// Reads all sources once. Never fails as a whole: each part carries its own availability.
    fn sample(&mut self) -> Sample;
    /// Free-form source inventory and detection results (sensor sources found, DLLs, reasons).
    fn diagnostics(&mut self) -> serde_json::Value;
}

// ---------------------------------------------------------------------------------------------
// Scheduler trace frames (ETW CSwitch on Windows; ktrace on the Mac)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    Application,
    /// Threads of the System process (PID 4): kernel worker threads.
    System,
    Idle,
    Interrupt,
    Dpc,
    /// Unknown thread, lost events, discontinuity or before the first switch on a CPU.
    Unassigned,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TraceOwner {
    pub kind: OwnerKind,
    pub pid: u32,
    pub birth: u64,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceShare {
    /// Index into `TraceFrame::owners`.
    pub owner: u32,
    pub ns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceCpu {
    pub cpu: u32,
    pub shares: Vec<TraceShare>,
}

/// One 250 ms accounting frame. For every CPU the shares sum to exactly `end_ns - start_ns`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceFrame {
    pub seq: u64,
    /// Monotonic ns (QPC on Windows), real boundaries.
    pub start_ns: u64,
    pub end_ns: u64,
    /// Owners referenced by this frame (interned per frame, like the Mac binary protocol).
    pub owners: Vec<TraceOwner>,
    pub cpus: Vec<TraceCpu>,
    /// Events consumed while this frame was open.
    pub events: u64,
    /// Cumulative quality counters of the session at the time the frame was closed.
    pub lost_events: u64,
    pub late_events: u64,
    pub discontinuities: u64,
    pub unknown_threads: u64,
}

impl TraceFrame {
    pub fn length_ns(&self) -> u64 {
        self.end_ns - self.start_ns
    }
    /// Sum of all shares of one CPU (must equal `length_ns`).
    pub fn cpu_total(&self, index: usize) -> u64 {
        self.cpus[index].shares.iter().map(|s| s.ns).sum()
    }
}

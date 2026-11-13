//! CPU temperature (and a CPU package power cross-check) through the PawnIO driver.
//!
//! Ryzen and Intel CPUs have **no driver-free temperature source** on Windows: the AMD SMN thermal
//! registers sit behind PCI configuration space and the Intel digital thermal sensor behind MSRs,
//! both of which need a kernel driver, and the test board has no ACPI thermal zone. Thermo uses the
//! signed PawnIO driver when the user has installed it, with the official signed modules
//! `AMDFamily17` (AMD families 17h–1Ah) or `IntelMSR`, pinned by hash. The device is restricted to
//! Administrators and SYSTEM, so in normal use this runs inside the ThermoCollector service; an
//! unprivileged process gets "unavailable" with the reason.
//!
//! Decoding is in [`crate::cputhermal`] (OS-neutral, unit-tested); this file does detection, CPUID,
//! the IOCTL calls under the `Global\Access_PCI` mutex, retry and sample-and-hold.

use super::pawnio::{self, GlobalMutex, Lock, PawnIo, PawnIoError, PCI_MUTEX};
use super::util::{now_ns, reg_string};
use crate::cputhermal::*;
use crate::pawnio_proto::{self as proto, PawnIoFailure, PinnedModule};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;
use windows::core::BSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Wmi::{IWbemContext, IWbemLocator, WbemLocator};

// ---------------------------------------------------------------------------------------------
// Detection of the providers present on the machine (diagnostics only)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
pub struct CpuTempDetection {
    pub pawnio_service: Option<String>,
    pub pawnio_library: bool,
    pub winring0_service: bool,
    pub lhm_wmi_namespace: Result<(), String>,
    pub ohm_wmi_namespace: Result<(), String>,
    /// Human-readable conclusion.
    pub verdict: String,
    pub usable: bool,
}

fn wmi_namespace(ns: &str) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("WbemLocator: {e}"))?;
        match loc.ConnectServer(
            &BSTR::from(ns),
            &BSTR::new(),
            &BSTR::new(),
            &BSTR::new(),
            0,
            &BSTR::new(),
            None::<&IWbemContext>,
        ) {
            Ok(_) => Ok(()),
            Err(e) if e.code().0 as u32 == 0x8004100E => Err("namespace not present".into()),
            Err(e) => Err(format!("{e}")),
        }
    }
}

pub fn detect() -> CpuTempDetection {
    let svc = |name: &str| {
        reg_string(
            HKEY_LOCAL_MACHINE,
            &format!(r"SYSTEM\CurrentControlSet\Services\{name}"),
            "ImagePath",
        )
    };
    let pawnio_service = svc("PawnIO");
    let pawnio_library = std::path::Path::new(r"C:\Program Files\PawnIO\PawnIOLib.dll").exists();
    let winring0_service = svc("WinRing0_1_2_0").is_some() || svc("WinRing0x64").is_some();
    let lhm = wmi_namespace(r"ROOT\LibreHardwareMonitor");
    let ohm = wmi_namespace(r"ROOT\OpenHardwareMonitor");
    let (usable, verdict) = if pawnio_service.is_some() {
        (true, "PawnIO driver installed: CPU temperature read through it (by the ThermoCollector service)".to_string())
    } else if lhm.is_ok() || ohm.is_ok() {
        (false, "needs the PawnIO driver (a LibreHardwareMonitor/OpenHardwareMonitor WMI namespace is present, but Thermo does not read it)".to_string())
    } else {
        (false, NOT_INSTALLED.to_string())
    };
    CpuTempDetection {
        pawnio_service,
        pawnio_library,
        winring0_service,
        lhm_wmi_namespace: lhm,
        ohm_wmi_namespace: ohm,
        verdict,
        usable,
    }
}

/// Starts with [`crate::pawnio_proto::NEEDS_PAWNIO_DRIVER`] (the app links to pawnio.eu for it).
const NOT_INSTALLED: &str =
    "needs the PawnIO driver (not installed or not running): this CPU's temperature has no driver-free source on Windows";
const _: () = assert!(starts_with(
    NOT_INSTALLED.as_bytes(),
    crate::pawnio_proto::NEEDS_PAWNIO_DRIVER.as_bytes()
));
const fn starts_with(s: &[u8], prefix: &[u8]) -> bool {
    if s.len() < prefix.len() {
        return false;
    }
    let mut i = 0;
    while i < prefix.len() {
        if s[i] != prefix[i] {
            return false;
        }
        i += 1;
    }
    true
}
const NEEDS_SERVICE: &str =
    "unavailable (needs the Thermo service and PawnIO): the PawnIO device is restricted to Administrators and SYSTEM";

// ---------------------------------------------------------------------------------------------
// CPU identification
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CpuIdent {
    pub vendor: String,
    pub brand: String,
    /// CPUID(1).EAX
    pub signature: u32,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    /// Intel CPUID.06H:EAX[6] — package thermal management (IA32_PACKAGE_THERM_STATUS).
    pub package_thermal: bool,
}

#[cfg(target_arch = "x86_64")]
fn cpuid(leaf: u32) -> [u32; 4] {
    #[allow(unused_unsafe)]
    let r = unsafe { core::arch::x86_64::__cpuid(leaf) };
    [r.eax, r.ebx, r.ecx, r.edx]
}

#[cfg(target_arch = "x86_64")]
pub fn cpu_ident() -> Option<CpuIdent> {
    let l0 = cpuid(0);
    let mut v = Vec::with_capacity(12);
    for r in [l0[1], l0[3], l0[2]] {
        v.extend_from_slice(&r.to_le_bytes());
    }
    let vendor = String::from_utf8_lossy(&v).to_string();
    let intel = vendor == "GenuineIntel";
    let l1 = cpuid(1);
    let (family, model) = cpu_family_model(l1[0], intel);
    let mut brand = String::new();
    if cpuid(0x8000_0000)[0] >= 0x8000_0004 {
        let mut b = Vec::with_capacity(48);
        for leaf in 0x8000_0002..=0x8000_0004u32 {
            for r in cpuid(leaf) {
                b.extend_from_slice(&r.to_le_bytes());
            }
        }
        brand = String::from_utf8_lossy(&b)
            .trim_matches(char::from(0))
            .trim()
            .to_string();
    }
    let package_thermal = intel && l0[0] >= 6 && cpuid(6)[0] & (1 << 6) != 0;
    Some(CpuIdent {
        vendor,
        brand,
        signature: l1[0],
        family,
        model,
        stepping: l1[0] & 0xF,
        package_thermal,
    })
}

#[cfg(not(target_arch = "x86_64"))]
pub fn cpu_ident() -> Option<CpuIdent> {
    None
}

// ---------------------------------------------------------------------------------------------
// The reader
// ---------------------------------------------------------------------------------------------

/// One pass over the CPU thermal registers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CpuThermalReading {
    /// Monotonic ns of the read.
    pub t_ns: u64,
    /// The CPU temperature (`cpuTemperature` on the wire): AMD Tctl, Intel package.
    pub cpu: f64,
    /// Label of `cpu`, e.g. "CPU (Tctl)".
    pub cpu_label: &'static str,
    /// AMD Tdie where the model's Tctl is offset.
    pub tdie: Option<f64>,
    /// (CCD index, °C) for every CCD whose sensor reported valid at start-up and now.
    pub ccds: Vec<(u32, f64)>,
    /// Package power from the RAPL energy MSR over the interval since the previous read.
    pub package_watts: Option<f64>,
    pub source: &'static str,
    /// Wall time of this pass (IOCTLs + mutex), µs.
    pub cost_us: f64,
    /// True when this is the previous reading, held because `Global\Access_PCI` was busy.
    pub held: bool,
}

enum Backend {
    Amd {
        dev: PawnIo,
        pci: GlobalMutex,
        layout: Option<ZenCcdLayout>,
        ccds: Vec<u32>,
        tctl_offset: Option<f64>,
        energy_unit: Option<f64>,
    },
    Intel {
        dev: PawnIo,
        tjmax: f64,
        energy_unit: Option<f64>,
    },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ReaderStats {
    pub passes: u64,
    pub errors: u64,
    pub mutex_timeouts: u64,
    pub reopen_attempts: u64,
    pub last_error: Option<String>,
    pub max_cost_us: f64,
    pub total_cost_us: f64,
}

/// Mutex wait per pass. Short so a stuck holder never delays a 250 ms sample; LibreHardwareMonitor
/// uses the same 10 ms for this mutex.
const PCI_MUTEX_TIMEOUT_MS: u32 = 10;
/// A busy mutex may serve the previous reading this long.
const HOLD_MAX_NS: u64 = 2_000_000_000;
/// Consecutive failed passes before the handle is dropped and re-opened later.
const MAX_CONSECUTIVE_ERRORS: u32 = 3;

pub struct CpuThermalReader {
    enabled: bool,
    module_dir: Option<PathBuf>,
    ident: Option<CpuIdent>,
    backend: Option<Backend>,
    /// Reason while there is no backend.
    reason: String,
    failure: Option<PawnIoFailure>,
    next_attempt: Option<Instant>,
    driver_version: Option<String>,
    device_path: Option<&'static str>,
    module: Option<PinnedModule>,
    module_path: Option<PathBuf>,
    mutex_created: Option<bool>,
    last_energy: Option<(u64, u64)>,
    held: Option<CpuThermalReading>,
    consecutive_errors: u32,
    pub stats: ReaderStats,
}

impl CpuThermalReader {
    /// `enabled = false` never touches the device (used to measure the overhead without PawnIO).
    pub fn new(enabled: bool, module_dir: Option<PathBuf>) -> CpuThermalReader {
        let mut r = CpuThermalReader {
            enabled,
            module_dir,
            ident: cpu_ident(),
            backend: None,
            reason: "disabled by configuration (PawnIO not used)".into(),
            failure: None,
            next_attempt: None,
            driver_version: None,
            device_path: None,
            module: None,
            module_path: None,
            mutex_created: None,
            last_energy: None,
            held: None,
            consecutive_errors: 0,
            stats: ReaderStats::default(),
        };
        if enabled {
            r.try_open();
        }
        r
    }

    /// Why there is no reading right now (`None` while the backend is up).
    pub fn reason(&self) -> Option<&str> {
        self.backend.is_none().then_some(self.reason.as_str())
    }

    fn fail(&mut self, failure: Option<PawnIoFailure>, reason: String) {
        // Re-try later only where something can change while we run: the driver being installed or
        // started, or the module files appearing. A refused CPU or access stays refused.
        let retry_s = match failure {
            Some(PawnIoFailure::NotInstalled) => Some(30),
            Some(PawnIoFailure::ModuleFile) | Some(PawnIoFailure::Other) | None => Some(60),
            Some(PawnIoFailure::AccessDenied)
            | Some(PawnIoFailure::UnsupportedCpu)
            | Some(PawnIoFailure::SignatureRejected) => None,
        };
        self.next_attempt = retry_s.map(|s| Instant::now() + std::time::Duration::from_secs(s));
        self.failure = failure;
        self.reason = reason;
        self.backend = None;
    }

    fn try_open(&mut self) {
        self.stats.reopen_attempts += 1;
        let Some(id) = self.ident.clone() else {
            return self.fail(
                Some(PawnIoFailure::UnsupportedCpu),
                "PawnIO CPU temperature: not an x86-64 CPU".into(),
            );
        };
        let amd = id.vendor == "AuthenticAMD";
        let intel = id.vendor == "GenuineIntel";
        if amd && !is_zen_family(id.family) {
            return self.fail(
                Some(PawnIoFailure::UnsupportedCpu),
                format!(
                    "PawnIO CPU temperature: AMD family {:X}h is not Zen (the AMDFamily17 module covers 17h–1Ah)",
                    id.family
                ),
            );
        }
        if !amd && !intel {
            return self.fail(
                Some(PawnIoFailure::UnsupportedCpu),
                format!(
                    "PawnIO CPU temperature: no module for CPU vendor {}",
                    id.vendor
                ),
            );
        }
        let mut dev = match PawnIo::open() {
            Ok(d) => d,
            Err(e) => return self.fail_open(e),
        };
        self.device_path = Some(dev.path);
        self.driver_version = dev.version().ok().map(proto::version_string);
        let module = if amd {
            proto::AMD_FAMILY_17
        } else {
            proto::INTEL_MSR
        };
        if let Err(e) = dev.load_pinned(module, &pawnio::module_dirs(self.module_dir.as_deref())) {
            let reason = match e.failure {
                PawnIoFailure::UnsupportedCpu => format!(
                    "PawnIO module {} does not support this CPU (family {:X}h model {:X}h): {}",
                    module.file, id.family, id.model, e.message
                ),
                PawnIoFailure::SignatureRejected => format!(
                    "PawnIO rejected the signature of {} (is the unrestricted/test edition installed?): {}",
                    module.file, e.message
                ),
                _ => e.message.clone(),
            };
            return self.fail(Some(e.failure), reason);
        }
        self.module = dev.module;
        self.module_path = dev.module_path.clone();
        let backend = if amd {
            let pci = match GlobalMutex::open_or_create(PCI_MUTEX) {
                Ok(m) => m,
                Err(e) => {
                    return self.fail(
                        None,
                        format!("PawnIO SMN reads need the {PCI_MUTEX} mutex: {e}"),
                    )
                }
            };
            self.mutex_created = Some(pci.created);
            let layout = zen_ccd_layout(id.family, id.model);
            // Probe the CCD slots once, like k10temp: keep those whose valid bit is set.
            let mut ccds = Vec::new();
            if let Some(l) = layout {
                match pci.lock(PCI_MUTEX_TIMEOUT_MS * 10) {
                    Ok(Lock::Held(_g)) => {
                        for ccd in 0..l.max_ccds {
                            if let Ok(v) =
                                dev.execute("ioctl_read_smn", &[l.ccd_address(ccd) as u64], 1)
                            {
                                if zen_ccd_celsius(v[0] as u32).is_some() {
                                    ccds.push(ccd);
                                }
                            }
                        }
                    }
                    Ok(Lock::TimedOut) => {
                        return self.fail(None, format!("PawnIO CCD probe: {PCI_MUTEX} busy"))
                    }
                    Err(e) => return self.fail(None, e),
                }
            }
            let energy_unit = dev
                .execute("ioctl_read_msr", &[AMD_MSR_RAPL_PWR_UNIT as u64], 1)
                .ok()
                .map(|v| rapl_energy_unit_joules(v[0]));
            Backend::Amd {
                dev,
                pci,
                layout,
                ccds,
                tctl_offset: zen_tctl_offset(id.family, &id.brand),
                energy_unit,
            }
        } else {
            let tjmax = match dev
                .execute("ioctl_read_msr", &[INTEL_MSR_TEMPERATURE_TARGET as u64], 1)
                .map(|v| intel_tjmax(v[0]))
            {
                Ok(Some(t)) => t,
                Ok(None) => {
                    return self.fail(
                        Some(PawnIoFailure::UnsupportedCpu),
                        "PawnIO IntelMSR: IA32_TEMPERATURE_TARGET reports no usable TjMax".into(),
                    )
                }
                Err(e) => return self.fail(None, e),
            };
            if !id.package_thermal {
                return self.fail(
                    Some(PawnIoFailure::UnsupportedCpu),
                    "PawnIO IntelMSR: no package thermal sensor (CPUID.06H:EAX[6] clear)".into(),
                );
            }
            let energy_unit = dev
                .execute("ioctl_read_msr", &[INTEL_MSR_RAPL_POWER_UNIT as u64], 1)
                .ok()
                .map(|v| rapl_energy_unit_joules(v[0]));
            Backend::Intel {
                dev,
                tjmax,
                energy_unit,
            }
        };
        self.backend = Some(backend);
        self.failure = None;
        self.next_attempt = None;
        self.consecutive_errors = 0;
        self.last_energy = None;
    }

    fn fail_open(&mut self, e: PawnIoError) {
        let reason = match e.failure {
            PawnIoFailure::NotInstalled => format!("{NOT_INSTALLED} ({})", e.message),
            PawnIoFailure::AccessDenied => NEEDS_SERVICE.to_string(),
            _ => format!("PawnIO: {}", e.message),
        };
        self.fail(Some(e.failure), reason);
    }

    /// One pass. `Err` carries the reason the UI shows (always mentions PawnIO).
    pub fn read(&mut self) -> Result<CpuThermalReading, String> {
        if !self.enabled {
            return Err(self.reason.clone());
        }
        if self.backend.is_none() {
            match self.next_attempt {
                Some(t) if Instant::now() >= t => self.try_open(),
                _ => {}
            }
        }
        if self.backend.is_none() {
            return Err(self.reason.clone());
        }
        let t0 = Instant::now();
        let r = self.pass();
        let cost = t0.elapsed().as_secs_f64() * 1e6;
        self.stats.passes += 1;
        self.stats.total_cost_us += cost;
        self.stats.max_cost_us = self.stats.max_cost_us.max(cost);
        match r {
            Ok(Some(mut reading)) => {
                reading.cost_us = cost;
                self.consecutive_errors = 0;
                self.held = Some(reading.clone());
                Ok(reading)
            }
            Ok(None) => {
                // Mutex busy: hold the last reading for a while, then say why it is missing.
                self.stats.mutex_timeouts += 1;
                let now = now_ns();
                match &self.held {
                    Some(h) if now.saturating_sub(h.t_ns) <= HOLD_MAX_NS => {
                        let mut h = h.clone();
                        h.held = true;
                        h.package_watts = None;
                        Ok(h)
                    }
                    _ => Err(format!(
                        "PawnIO SMN read skipped: {PCI_MUTEX} held by another monitoring program for over {PCI_MUTEX_TIMEOUT_MS} ms"
                    )),
                }
            }
            Err(e) => {
                self.stats.errors += 1;
                self.stats.last_error = Some(e.clone());
                self.consecutive_errors += 1;
                if self.consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    self.fail(None, format!("PawnIO reads failing, re-opening later: {e}"));
                }
                Err(e)
            }
        }
    }

    fn energy(&mut self, raw: Option<u64>, unit: Option<f64>, t: u64) -> Option<f64> {
        let (raw, unit) = (raw?, unit?);
        let prev = self.last_energy.replace((t, raw));
        let (pt, praw) = prev?;
        let w = rapl_watts(praw, raw, unit, t.saturating_sub(pt))?;
        // A gap longer than one wrap (≥ 2^32 counts) cannot be told apart; RAPL wraps after
        // minutes at desktop power, so only trust intervals under 60 s.
        (t.saturating_sub(pt) < 60_000_000_000 && w.is_finite() && w >= 0.0).then_some(w)
    }

    /// `Ok(None)` = the PCI mutex was busy.
    fn pass(&mut self) -> Result<Option<CpuThermalReading>, String> {
        match self.backend.as_ref() {
            Some(Backend::Amd {
                dev,
                pci,
                layout,
                ccds,
                tctl_offset,
                energy_unit,
            }) => {
                let (tctl_raw, ccd_raw) = match pci.lock(PCI_MUTEX_TIMEOUT_MS)? {
                    Lock::TimedOut => return Ok(None),
                    Lock::Held(_g) => {
                        let tctl =
                            dev.execute("ioctl_read_smn", &[ZEN_TCTL_SMN as u64], 1)?[0] as u32;
                        let mut v = Vec::with_capacity(ccds.len());
                        if let Some(l) = layout {
                            for &c in ccds {
                                let raw =
                                    dev.execute("ioctl_read_smn", &[l.ccd_address(c) as u64], 1)?
                                        [0];
                                v.push((c, raw as u32));
                            }
                        }
                        (tctl, v)
                    }
                };
                let t = now_ns();
                let energy = dev
                    .execute("ioctl_read_msr", &[AMD_MSR_PKG_ENERGY_STAT as u64], 1)
                    .ok()
                    .map(|v| v[0]);
                let (offset, unit) = (*tctl_offset, *energy_unit);
                if tctl_raw == 0 || tctl_raw == u32::MAX {
                    return Err(format!(
                        "PawnIO SMN THM_TCON_CUR_TMP read 0x{tctl_raw:08X} (no data)"
                    ));
                }
                let tctl = zen_tctl_celsius(tctl_raw);
                if !plausible_cpu_celsius(tctl) {
                    return Err(format!(
                        "PawnIO Tctl {tctl:.3} °C (raw 0x{tctl_raw:08X}) outside the plausible range"
                    ));
                }
                let ccds = ccd_raw
                    .into_iter()
                    .filter_map(|(c, raw)| zen_ccd_celsius(raw).map(|v| (c, v)))
                    .filter(|(_, v)| plausible_cpu_celsius(*v))
                    .collect();
                let package_watts = self.energy(energy, unit, t);
                Ok(Some(CpuThermalReading {
                    t_ns: t,
                    cpu: tctl,
                    cpu_label: "CPU (Tctl)",
                    tdie: offset.map(|o| tctl - o),
                    ccds,
                    package_watts,
                    source: "PawnIO AMDFamily17 (SMN THM_TCON_CUR_TMP)",
                    cost_us: 0.0,
                    held: false,
                }))
            }
            Some(Backend::Intel {
                dev,
                tjmax,
                energy_unit,
            }) => {
                let pkg = dev.execute(
                    "ioctl_read_msr",
                    &[INTEL_MSR_PACKAGE_THERM_STATUS as u64],
                    1,
                )?[0];
                let t = now_ns();
                let energy = dev
                    .execute("ioctl_read_msr", &[INTEL_MSR_PKG_ENERGY_STATUS as u64], 1)
                    .ok()
                    .map(|v| v[0]);
                let (tj, unit) = (*tjmax, *energy_unit);
                let c = intel_package_celsius(pkg, tj);
                if !plausible_cpu_celsius(c) {
                    return Err(format!(
                        "PawnIO Intel package temperature {c} °C implausible"
                    ));
                }
                let package_watts = self.energy(energy, unit, t);
                Ok(Some(CpuThermalReading {
                    t_ns: t,
                    cpu: c,
                    cpu_label: "CPU package",
                    tdie: None,
                    ccds: Vec::new(),
                    package_watts,
                    source: "PawnIO IntelMSR (IA32_PACKAGE_THERM_STATUS)",
                    cost_us: 0.0,
                    held: false,
                }))
            }
            None => Err(self.reason.clone()),
        }
    }

    pub fn diagnostics(&self) -> serde_json::Value {
        let (layout, ccds, tctl_offset, energy_unit, tjmax) = match &self.backend {
            Some(Backend::Amd {
                layout,
                ccds,
                tctl_offset,
                energy_unit,
                ..
            }) => (
                serde_json::to_value(layout).ok(),
                Some(ccds.clone()),
                *tctl_offset,
                *energy_unit,
                None,
            ),
            Some(Backend::Intel {
                tjmax, energy_unit, ..
            }) => (None, None, None, *energy_unit, Some(*tjmax)),
            None => (None, None, None, None, None),
        };
        serde_json::json!({
            "enabled": self.enabled,
            "ready": self.backend.is_some(),
            "reason": self.reason(),
            "failure": self.failure,
            "cpu": self.ident,
            "device_path": self.device_path,
            "driver_version": self.driver_version,
            "module": self.module,
            "module_path": self.module_path,
            "pci_mutex": PCI_MUTEX,
            "pci_mutex_created_by_us": self.mutex_created,
            "ccd_layout": layout,
            "ccds_present": ccds,
            "tctl_offset": tctl_offset,
            "rapl_energy_unit_joules": energy_unit,
            "intel_tjmax": tjmax,
            "verified_on_hardware": matches!(&self.ident, Some(i) if i.vendor == "AuthenticAMD" && i.family == 0x19 && i.model == 0x21),
            "stats": self.stats,
            "last": self.held,
        })
    }
}

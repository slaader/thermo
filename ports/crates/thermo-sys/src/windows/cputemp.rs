//! CPU temperature on Ryzen has **no driver-free source**: the SMU/thermal registers are read through
//! PCI config space / SMN, which needs a kernel driver. This module only *detects* whether a usable
//! provider is already present (PawnIO driver, or a running LibreHardwareMonitor/OpenHardwareMonitor
//! publishing to WMI). It never installs anything and never reports a number from here.

use super::util::reg_string;
use windows::core::BSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Wmi::{IWbemContext, IWbemLocator, WbemLocator};

#[derive(Debug, Clone, serde::Serialize)]
pub struct CpuTempDetection {
    pub pawnio_service: Option<String>,
    pub pawnio_library: bool,
    pub winring0_service: bool,
    pub lhm_wmi_namespace: Result<(), String>,
    pub ohm_wmi_namespace: Result<(), String>,
    /// Human-readable conclusion (also used as the SensorGap reason).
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
    let (usable, verdict) = if lhm.is_ok() {
        (true, "LibreHardwareMonitor WMI namespace present: CPU temperature could be read from it (not implemented in phase 1)".to_string())
    } else if ohm.is_ok() {
        (true, "OpenHardwareMonitor WMI namespace present: CPU temperature could be read from it (not implemented in phase 1)".to_string())
    } else if pawnio_service.is_some() || pawnio_library {
        (true, "PawnIO driver present: Ryzen SMN temperature module could be used (not implemented in phase 1)".to_string())
    } else {
        (false, "needs PawnIO driver (Ryzen CPU temperature has no driver-free source; ACPI thermal zones absent)".to_string())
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

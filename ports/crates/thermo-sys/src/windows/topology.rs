//! Host topology: CPU/core/CCD layout from `GetLogicalProcessorInformationEx`, names from the
//! registry, OS version from `RtlGetVersion` + the CurrentVersion key.

use super::util::{from_wide, reg_dword, reg_string};
use crate::model::HostTopology;
use crate::ntinfo;
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW, GetLogicalProcessorInformationEx,
    GetSystemInfo, GlobalMemoryStatusEx, RelationAll, MEMORYSTATUSEX, OSVERSIONINFOW, SYSTEM_INFO,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};

pub fn read_slpi() -> Result<Vec<u8>, String> {
    let mut len = 0u32;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut len);
        if len == 0 {
            return Err("GetLogicalProcessorInformationEx size query failed".into());
        }
        let mut words = vec![0u64; (len as usize).div_ceil(8)];
        GetLogicalProcessorInformationEx(
            RelationAll,
            Some(words.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX),
            &mut len,
        )
        .map_err(|e| format!("GetLogicalProcessorInformationEx: {e}"))?;
        let bytes = std::slice::from_raw_parts(words.as_ptr() as *const u8, len as usize).to_vec();
        Ok(bytes)
    }
}

const CPU_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
const BIOS_KEY: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
const NT_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

fn join(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) if b.starts_with(&a) => Some(b),
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (a, b) => a.or(b),
    }
}

pub fn read_topology() -> Result<HostTopology, String> {
    let raw = ntinfo::parse_slpi(&read_slpi()?)?;
    let cpu_name = reg_string(HKEY_LOCAL_MACHINE, CPU_KEY, "ProcessorNameString")
        .unwrap_or_else(|| "Unknown CPU".into());
    let (cpus, groups) = ntinfo::build_topology(&raw, &cpu_name);
    let mut os = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = RtlGetVersion(&mut os);
    }
    let build = os.dwBuildNumber;
    let mut product =
        reg_string(HKEY_LOCAL_MACHINE, NT_KEY, "ProductName").unwrap_or_else(|| "Windows".into());
    // The registry still says "Windows 10" on Windows 11; the build number is authoritative.
    if build >= 22000 && product.starts_with("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }
    let display = reg_string(HKEY_LOCAL_MACHINE, NT_KEY, "DisplayVersion");
    let ubr = reg_dword(HKEY_LOCAL_MACHINE, NT_KEY, "UBR");
    let build_text = match ubr {
        Some(u) => format!("{build}.{u}"),
        None => build.to_string(),
    };
    let os_version = match display {
        Some(d) => format!("{d} (OS build {build_text})"),
        None => format!(
            "{}.{} (OS build {build_text})",
            os.dwMajorVersion, os.dwMinorVersion
        ),
    };
    let mut host = [0u16; 256];
    let mut n = host.len() as u32;
    let host_name = unsafe {
        if GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            Some(windows::core::PWSTR(host.as_mut_ptr())),
            &mut n,
        )
        .is_ok()
        {
            from_wide(&host[..n as usize])
        } else {
            std::env::var("COMPUTERNAME").unwrap_or_default()
        }
    };
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let mut si = SYSTEM_INFO::default();
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut mem);
        GetSystemInfo(&mut si);
    }
    let physical_cores = raw.cores.len() as u32;
    Ok(HostTopology {
        host_name,
        model: join(
            reg_string(HKEY_LOCAL_MACHINE, BIOS_KEY, "SystemManufacturer"),
            reg_string(HKEY_LOCAL_MACHINE, BIOS_KEY, "SystemProductName"),
        ),
        board: join(
            reg_string(HKEY_LOCAL_MACHINE, BIOS_KEY, "BaseBoardManufacturer"),
            reg_string(HKEY_LOCAL_MACHINE, BIOS_KEY, "BaseBoardProduct"),
        ),
        cpu_vendor: reg_string(HKEY_LOCAL_MACHINE, CPU_KEY, "VendorIdentifier"),
        cpu_name,
        os_name: product,
        os_version,
        os_build: build,
        logical_cpus: cpus.len() as u32,
        physical_cores,
        processor_groups: raw.groups.len().max(1) as u32,
        memory_total: mem.ullTotalPhys,
        page_size: si.dwPageSize as u64,
        cpus,
        groups,
    })
}

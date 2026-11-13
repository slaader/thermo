//! Small Win32 helpers: owned handles, wide strings, clocks, registry reads.

use std::sync::OnceLock;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};

/// Closes the handle on drop.
pub struct OwnedHandle(pub HANDLE);

impl OwnedHandle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// SAFETY: kernel handles are process-wide and may be used from any thread.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn qpc_frequency() -> u64 {
    static F: OnceLock<u64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1) as u64
    })
}

pub fn qpc_ticks() -> u64 {
    let mut t = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut t);
    }
    t as u64
}

/// QPC ticks to ns; exact for the usual 10 MHz QPC.
pub fn qpc_to_ns(ticks: u64) -> u64 {
    let f = qpc_frequency();
    if f == 10_000_000 {
        ticks.saturating_mul(100)
    } else {
        ((ticks as u128 * 1_000_000_000u128) / f as u128) as u64
    }
}

pub fn now_ns() -> u64 {
    qpc_to_ns(qpc_ticks())
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let k = HSTRING::from(key);
    let v = HSTRING::from(value);
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(root, &k, &v, RRF_RT_REG_SZ, None, None, Some(&mut size)).is_err()
            || size == 0
        {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        let mut bytes = (buf.len() * 2) as u32;
        if RegGetValueW(
            root,
            &k,
            &v,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        )
        .is_err()
        {
            return None;
        }
        let s = from_wide(&buf).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

pub fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let k = HSTRING::from(key);
    let v = HSTRING::from(value);
    let mut data = 0u32;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            root,
            &k,
            &v,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    Some(data)
}

pub fn pcwstr(w: &[u16]) -> PCWSTR {
    PCWSTR(w.as_ptr())
}

/// TSC rate, calibrated once against QPC (50 ms). Thread/process cycle times count TSC cycles.
pub fn tsc_hz() -> Option<f64> {
    #[cfg(target_arch = "x86_64")]
    {
        static HZ: OnceLock<f64> = OnceLock::new();
        Some(*HZ.get_or_init(|| {
            let (q0, c0) = (qpc_ticks(), unsafe { core::arch::x86_64::_rdtsc() });
            std::thread::sleep(std::time::Duration::from_millis(50));
            let (q1, c1) = (qpc_ticks(), unsafe { core::arch::x86_64::_rdtsc() });
            (c1 - c0) as f64 / ((q1 - q0) as f64 / qpc_frequency() as f64)
        }))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        None
    }
}

/// CPU and memory of this process — for the overhead measurements.
///
/// `cpu_ns` is GetProcessTimes (charged per clock tick, 15.6 ms granularity: short bursts can be
/// missed entirely); `cycle_cpu_ns` is QueryProcessCycleTime converted with the calibrated TSC rate
/// and is the precise figure used in reports.
#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct SelfUsage {
    pub cpu_ns: u64,
    pub cycles: u64,
    pub cycle_cpu_ns: Option<u64>,
    pub working_set: u64,
    pub private_bytes: u64,
    pub peak_working_set: u64,
}

impl SelfUsage {
    /// Best available CPU time: cycle-based when calibrated, tick-based otherwise.
    pub fn best_cpu_ns(&self) -> u64 {
        self.cycle_cpu_ns.unwrap_or(self.cpu_ns)
    }
}

pub fn self_usage() -> SelfUsage {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    use windows::Win32::System::WindowsProgramming::QueryProcessCycleTime;
    let mut u = SelfUsage::default();
    unsafe {
        let p = GetCurrentProcess();
        let (mut c, mut e, mut k, mut us) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        if GetProcessTimes(p, &mut c, &mut e, &mut k, &mut us).is_ok() {
            let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) * 100;
            u.cpu_ns = f(k) + f(us);
        }
        let mut cycles = 0u64;
        if QueryProcessCycleTime(p, &mut cycles).is_ok() {
            u.cycles = cycles;
            u.cycle_cpu_ns = tsc_hz().map(|hz| (cycles as f64 / hz * 1e9) as u64);
        }
        let mut m = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(p, &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb).is_ok() {
            u.working_set = m.WorkingSetSize as u64;
            u.private_bytes = m.PrivateUsage as u64;
            u.peak_working_set = m.PeakWorkingSetSize as u64;
        }
    }
    u
}

/// A self-relative security descriptor from SDDL, freed on drop.
pub struct SecurityDescriptor(windows::Win32::Security::PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> Result<SecurityDescriptor, String> {
        use windows::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        let w = wide(sddl);
        let mut sd = windows::Win32::Security::PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(w.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(|e| format!("security descriptor {sddl}: {e}"))?;
        }
        Ok(SecurityDescriptor(sd))
    }

    /// Valid while `self` lives.
    pub fn attributes(&self) -> windows::Win32::Security::SECURITY_ATTRIBUTES {
        windows::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(self.0 .0),
            ));
        }
    }
}

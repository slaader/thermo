//! Per-process CPU and memory from one `SystemProcessInformation` snapshot per sample, CPU rates
//! from the delta per `(pid, birth)`; exe path and user resolved once per new process.

use super::util::{from_wide, OwnedHandle};
use crate::model::{OwnerId, ProcessInfo};
use crate::ntinfo::{filetime_to_unix_us, RawProcess};
use std::collections::HashMap;
use windows::core::PWSTR;
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, TokenUser, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Debug, Clone, Default)]
struct Details {
    exe: Option<String>,
    user: Option<String>,
}

#[derive(Default)]
pub struct ProcessTracker {
    prev: HashMap<OwnerId, u64>,
    prev_t: Option<u64>,
    details: HashMap<OwnerId, Details>,
    accounts: HashMap<String, Option<String>>,
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

/// Opens a process and verifies it is still the same `(pid, birth)` (PID reuse guard).
pub fn open_verified(pid: u32, create_time: u64) -> Option<OwnedHandle> {
    unsafe {
        let h = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(h.raw(), &mut c, &mut e, &mut k, &mut u).ok()?;
        (create_time == 0 || ft(c) == create_time).then_some(h)
    }
}

/// Creation time (FILETIME) of a live process, for identities resolved outside a snapshot.
pub fn creation_time(pid: u32) -> Option<u64> {
    unsafe {
        let h = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(h.raw(), &mut c, &mut e, &mut k, &mut u).ok()?;
        Some(ft(c))
    }
}

pub fn image_path(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut n = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
    }
    Some(from_wide(&buf[..n as usize]))
}

fn token_user(h: HANDLE, accounts: &mut HashMap<String, Option<String>>) -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(h, TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle(token);
        let mut len = 0u32;
        let _ = GetTokenInformation(token.raw(), TokenUser, None, 0, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(
            token.raw(),
            TokenUser,
            Some(buf.as_mut_ptr() as *mut _),
            len,
            &mut len,
        )
        .ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let sid = user.User.Sid;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text).ok()?;
        let key = text.to_string().unwrap_or_default();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(
            text.0 as *mut _,
        )));
        if let Some(v) = accounts.get(&key) {
            return v.clone();
        }
        let mut name = vec![0u16; 256];
        let mut domain = vec![0u16; 256];
        let (mut nn, mut dn) = (name.len() as u32, domain.len() as u32);
        let mut use_ = SID_NAME_USE::default();
        let resolved = if LookupAccountSidW(
            None,
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut nn,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dn,
            &mut use_,
        )
        .is_ok()
        {
            let d = from_wide(&domain);
            let n = from_wide(&name);
            Some(if d.is_empty() { n } else { format!("{d}\\{n}") })
        } else {
            Some(key.clone())
        };
        accounts.insert(key, resolved.clone());
        resolved
    }
}

impl ProcessTracker {
    pub fn update(&mut self, raw: &[RawProcess], t_ns: u64, details: bool) -> Vec<ProcessInfo> {
        let dt = self
            .prev_t
            .map(|p| t_ns.saturating_sub(p))
            .filter(|&d| d > 0);
        let tsc = super::util::tsc_hz();
        let mut next = HashMap::with_capacity(raw.len());
        let mut out = Vec::with_capacity(raw.len());
        for p in raw {
            let id = OwnerId {
                pid: p.pid,
                birth: filetime_to_unix_us(p.create_time),
            };
            let user_ns = p.user_100ns * 100;
            let kernel_ns = p.kernel_100ns * 100;
            let cpu_ns = user_ns + kernel_ns;
            let cycle_cpu_ns = tsc.map(|hz| (p.cycle_time as f64 / hz * 1e9) as u64);
            let basis = cycle_cpu_ns.unwrap_or(cpu_ns);
            // pid 0 is the Idle process: its "CPU" is idle time, never a load.
            let cpu_percent = match (dt, self.prev.get(&id)) {
                (Some(dt), Some(&prev)) if p.pid != 0 && basis >= prev => {
                    Some((basis - prev) as f64 * 100.0 / dt as f64)
                }
                _ => None,
            };
            next.insert(id, basis);
            let d = if details && p.pid > 4 {
                if !self.details.contains_key(&id) {
                    let mut d = Details::default();
                    if let Some(h) = open_verified(p.pid, p.create_time) {
                        d.exe = image_path(h.raw());
                        d.user = token_user(h.raw(), &mut self.accounts);
                    }
                    self.details.insert(id, d);
                }
                self.details.get(&id).cloned().unwrap_or_default()
            } else if p.pid == 4 || p.pid == 0 {
                Details {
                    exe: None,
                    user: Some("NT AUTHORITY\\SYSTEM".into()),
                }
            } else {
                Details::default()
            };
            out.push(ProcessInfo {
                pid: p.pid,
                birth: id.birth,
                parent_pid: p.parent_pid,
                session: p.session,
                name: p.name.clone(),
                exe: d.exe,
                user: d.user,
                threads: p.threads,
                handles: p.handles,
                cpu_ns,
                user_ns,
                kernel_ns,
                cpu_percent,
                cycle_cpu_ns,
                cpu_source: if cycle_cpu_ns.is_some() {
                    "cycles".into()
                } else {
                    "ticks".into()
                },
                private_working_set: p.private_working_set,
                working_set: p.working_set,
                private_bytes: p.private_bytes,
            });
        }
        self.details.retain(|k, _| next.contains_key(k));
        self.prev = next;
        self.prev_t = Some(t_ns);
        out
    }
}

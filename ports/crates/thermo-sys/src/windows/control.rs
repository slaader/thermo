//! Process control on Windows for the process menu (Mac 0.16) and the "signal" request (Mac 0.17).
//!
//! Every action names the process by `(pid, birth)` — birth = creation time in Unix µs, exactly the
//! `OwnerIdentity.birth` of the snapshot rows (`filetime_to_unix_us`). The process is opened first and
//! its creation time compared on **that handle**; an open handle keeps the process object (and so the
//! PID) from being reused while the action runs, so a recycled PID is never hit.
//!
//! * [`Op::Close`] = what Task Manager's *End task* tries first: `WM_CLOSE` posted to the process's
//!   visible, unowned top-level windows (the app may ask to save). A process without such a window
//!   gets [`Failure::NoWindow`] — it is never force-ended instead.
//! * [`Op::Terminate`] = `TerminateProcess` (exit code 1).
//! * [`Op::Suspend`] / [`Op::Resume`] = `NtSuspendProcess` / `NtResumeProcess`.
//! * [`Failure::Denied`]: Windows refused (another user's, an elevated or a protected process, or
//!   UIPI for windows of an elevated app). The app then offers the same action through a UAC prompt
//!   ([`run_elevated`] starts the installed, admin-protected `Thermo.exe --process-action …` — never
//!   a development or copied build — which checks the creation time again); the ThermoCollector
//!   service is never used for it.
//!
//! Nothing here decides *whether* to act; that is `thermo_core::process_control`.

use super::nt::NtReader;
use super::process::image_path;
use super::util::{from_wide, wide, OwnedHandle};
use crate::ntinfo::{filetime_to_unix_us, RawProcess};
use std::ffi::c_void;
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HLOCAL, HWND,
    LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LookupAccountSidW,
    TokenElevation, TokenIntegrityLevel, TokenUser, SID_NAME_USE, TOKEN_ELEVATION,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    TerminateProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_UNICODE, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    PostMessageW, SetForegroundWindow, ShowWindow, GWL_EXSTYLE, GW_OWNER, SW_HIDE, SW_RESTORE,
    SW_SHOWNORMAL, WM_CLOSE, WS_EX_TOOLWINDOW,
};

const STATUS_ACCESS_DENIED: i32 = 0xC0000022u32 as i32;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC0000004u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC0000023u32 as i32;
const STATUS_BUFFER_OVERFLOW: i32 = 0x80000005u32 as i32;
/// `PROCESSINFOCLASS::ProcessCommandLineInformation` (Windows 8.1+, works with
/// `PROCESS_QUERY_LIMITED_INFORMATION`).
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        info: *mut c_void,
        len: u32,
        ret: *mut u32,
    ) -> i32;
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// What to do to a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Close,
    Terminate,
    Suspend,
    Resume,
}

impl Op {
    pub fn raw(self) -> &'static str {
        match self {
            Op::Close => "close",
            Op::Terminate => "terminate",
            Op::Suspend => "suspend",
            Op::Resume => "resume",
        }
    }
}

/// Why an action did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// No process with this PID and creation time any more.
    Gone,
    /// Windows refused: needs elevation (or is impossible, for a protected process).
    Denied,
    /// [`Op::Close`] only: the process has no window to close.
    NoWindow,
    /// Windows marks it critical (ending it stops the system), or that could not be checked.
    Critical,
    /// The caller's name policy refuses the image this handle runs (Thermo itself, a protected name).
    Refused,
    /// The image name could not be read on the action's handle: nothing is done (fail closed).
    Unverified,
    Other(String),
}

/// The caller's name policy, applied to the image name read **on the action's own handle** just
/// before the action (review round 2, finding 10); an unreadable name refuses.
fn allowed_image(h: HANDLE, allow: &dyn Fn(&str) -> bool) -> Result<(), Failure> {
    let name = image_path(h)
        .and_then(|p| p.rsplit(['\\', '/']).next().map(str::to_string))
        .filter(|n| !n.trim().is_empty())
        .ok_or(Failure::Unverified)?;
    if allow(&name) {
        Ok(())
    } else {
        Err(Failure::Refused)
    }
}

/// Refuses an action on a critical process, checked on the action's own handle; fails closed.
fn not_critical(h: HANDLE) -> Result<(), Failure> {
    let mut critical = BOOL(0);
    let known = unsafe { windows::Win32::System::Threading::IsProcessCritical(h, &mut critical) }
        .ok()
        .map(|()| critical.as_bool());
    if crate::ntinfo::refuse_as_critical(known) {
        Err(Failure::Critical)
    } else {
        Ok(())
    }
}

/// Result of [`enable_debug_privilege`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Privilege {
    Enabled,
    /// The token does not hold SeDebugPrivilege (the "Debug programs" policy excludes this account).
    NotHeld,
    Failed(String),
}

/// Enables SeDebugPrivilege in this process's token — **only for the one-action elevated helper**
/// (`Thermo.exe --process-action`), after its refusal checks, so that an administrator's approval
/// reaches another user's process whose DACL admits only that user and SYSTEM (review round 1,
/// finding 6). Never called by the app itself or the service.
pub fn enable_debug_privilege() -> Privilege {
    use windows::Win32::Foundation::{GetLastError, ERROR_NOT_ALL_ASSIGNED, LUID};
    use windows::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_DEBUG_NAME,
        SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
    };
    unsafe {
        let mut t = HANDLE::default();
        if let Err(e) = OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut t,
        ) {
            return Privilege::Failed(e.message());
        }
        let t = OwnedHandle(t);
        let mut luid = LUID::default();
        if let Err(e) = LookupPrivilegeValueW(None, SE_DEBUG_NAME, &mut luid) {
            return Privilege::Failed(e.message());
        }
        let tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        if let Err(e) = AdjustTokenPrivileges(
            t.raw(),
            false,
            Some(&tp as *const TOKEN_PRIVILEGES),
            0,
            None,
            None,
        ) {
            return Privilege::Failed(e.message());
        }
        // Success with ERROR_NOT_ALL_ASSIGNED = the token does not have the privilege at all.
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            Privilege::NotHeld
        } else {
            Privilege::Enabled
        }
    }
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

fn hresult_is(e: &windows::core::Error, code: windows::Win32::Foundation::WIN32_ERROR) -> bool {
    e.code() == code.to_hresult()
}

/// One `SystemProcessInformation` snapshot with thread states (for `suspended`).
pub fn snapshot() -> Result<Vec<RawProcess>, String> {
    NtReader::new(1).processes(true)
}

/// The snapshot entry of `pid`, if that process exists.
pub fn entry(pid: u32) -> Option<RawProcess> {
    snapshot().ok()?.into_iter().find(|p| p.pid == pid)
}

/// Creation time of the process behind `h`, Unix µs.
fn birth_of(h: HANDLE) -> Option<u64> {
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) }.ok()?;
    Some(filetime_to_unix_us(ft(c)))
}

/// Whether the process behind `h` has exited although its object is still open (a parent or
/// debugger keeps a handle; review round 1, finding 4). With `SYNCHRONIZE` the handle's signal
/// decides; a query-only handle falls back to the exit code, and `STILL_ACTIVE` (259) counts as
/// running only while the live process list still has this PID and creation time (a process may
/// exit with 259, and an exited one is no longer listed).
fn exited(h: HANDLE, synchronize: bool, pid: u32, birth: u64) -> Result<bool, Failure> {
    if synchronize {
        return match unsafe { WaitForSingleObject(h, 0) } {
            WAIT_TIMEOUT => Ok(false),
            WAIT_OBJECT_0 => Ok(true),
            _ => Err(Failure::Other("WaitForSingleObject failed".into())),
        };
    }
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(h, &mut code) }.map_err(|e| Failure::Other(e.message()))?;
    Ok(crate::ntinfo::exited_by_code(code, listed(pid, birth)))
}

/// The live process list (`SystemProcessInformation`) has this PID with this creation time.
fn listed(pid: u32, birth: u64) -> bool {
    entry(pid).is_some_and(|p| filetime_to_unix_us(p.create_time) == birth)
}

/// Opens `pid` with `access` (plus query rights and `SYNCHRONIZE`) and checks on that handle that it
/// is still the process born at `birth` **and still running** (an exited process whose object is
/// still open is [`Failure::Gone`]). A process that exists but may not be opened is
/// [`Failure::Denied`] when the live list still shows the same creation time, `Gone` otherwise.
/// A query (`access` empty) that may not synchronize falls back to a query-only handle.
pub fn open_same(
    pid: u32,
    birth: u64,
    access: PROCESS_ACCESS_RIGHTS,
) -> Result<OwnedHandle, Failure> {
    if pid <= 4 || birth == 0 {
        return Err(Failure::Other(
            "not a process with a known start time".into(),
        ));
    }
    let open = |rights: PROCESS_ACCESS_RIGHTS| unsafe {
        OpenProcess(rights | PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
    };
    let mut synchronize = true;
    let opened = match open(access | PROCESS_SYNCHRONIZE) {
        Err(e) if hresult_is(&e, ERROR_ACCESS_DENIED) && access.0 == 0 => {
            synchronize = false;
            open(access)
        }
        other => other,
    };
    match opened {
        Ok(h) => {
            let h = OwnedHandle(h);
            match birth_of(h.raw()) {
                Some(b) if b == birth => {}
                Some(_) => return Err(Failure::Gone),
                None => return Err(Failure::Other("GetProcessTimes failed".into())),
            }
            if exited(h.raw(), synchronize, pid, birth)? {
                return Err(Failure::Gone);
            }
            Ok(h)
        }
        Err(e) if hresult_is(&e, ERROR_ACCESS_DENIED) => {
            if listed(pid, birth) {
                Err(Failure::Denied)
            } else {
                Err(Failure::Gone)
            }
        }
        // No such PID.
        Err(e) if hresult_is(&e, ERROR_INVALID_PARAMETER) => Err(Failure::Gone),
        Err(e) => Err(Failure::Other(e.message())),
    }
}

/// An action that Windows refused on a handle that was running when opened: if the process exited
/// meanwhile, that is [`Failure::Gone`], not a reason to offer UAC.
fn refused_or_gone(h: HANDLE, pid: u32, birth: u64) -> Failure {
    match exited(h, true, pid, birth) {
        Ok(true) => Failure::Gone,
        _ => Failure::Denied,
    }
}

/// Whether the process `(pid, birth)` still runs.
pub fn alive(pid: u32, birth: u64) -> bool {
    match open_same(pid, birth, PROCESS_ACCESS_RIGHTS(0)) {
        Ok(_) => true,
        // Not ours to open, or no answer: the live process list decides (an exited process is not
        // listed even while its object is still open).
        Err(Failure::Denied | Failure::Other(_)) => listed(pid, birth),
        Err(_) => false,
    }
}

/// The process's visible, unowned, non-tool top-level windows on this desktop (what Task Manager's
/// Apps group and *End task* use).
pub fn windows_of(pid: u32) -> Vec<HWND> {
    struct Ctx {
        pid: u32,
        out: Vec<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner as *mut u32)) };
        if owner == ctx.pid
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && unsafe { GetWindow(hwnd, GW_OWNER) }.map_or(true, |o| o.is_invalid())
            && (unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOOLWINDOW.0) == 0
        {
            ctx.out.push(hwnd);
        }
        BOOL(1)
    }
    let mut ctx = Ctx { pid, out: vec![] };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.out
}

fn nt_failure(status: i32, what: &str) -> Failure {
    if status == STATUS_ACCESS_DENIED {
        Failure::Denied
    } else {
        Failure::Other(format!("{what} failed: 0x{:08X}", status as u32))
    }
}

/// Does `op` to the process `(pid, birth)` if `allow` accepts the image name read on the action's
/// handle. Ok = the number of windows asked to close ([`Op::Close`]) or 1.
pub fn act(pid: u32, birth: u64, op: Op, allow: &dyn Fn(&str) -> bool) -> Result<usize, Failure> {
    match op {
        Op::Close => {
            // The handle pins the process (and its PID) while the windows are found and asked.
            let pinned = open_same(pid, birth, PROCESS_SYNCHRONIZE)?;
            allowed_image(pinned.raw(), allow)?;
            not_critical(pinned.raw())?;
            let windows = windows_of(pid);
            if windows.is_empty() {
                return Err(Failure::NoWindow);
            }
            let (mut posted, mut denied) = (0, false);
            for w in windows {
                match unsafe { PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)) } {
                    Ok(()) => posted += 1,
                    // UIPI: a window of an elevated app does not take messages from this one.
                    Err(e) if hresult_is(&e, ERROR_ACCESS_DENIED) => denied = true,
                    Err(_) => {}
                }
            }
            match (posted, denied) {
                (0, true) => Err(refused_or_gone(pinned.raw(), pid, birth)),
                (0, false) => Err(Failure::Other("PostMessage(WM_CLOSE) failed".into())),
                (n, _) => Ok(n),
            }
        }
        Op::Terminate => {
            let h = open_same(pid, birth, PROCESS_TERMINATE)?;
            allowed_image(h.raw(), allow)?;
            not_critical(h.raw())?;
            unsafe { TerminateProcess(h.raw(), 1) }.map_err(|e| {
                if hresult_is(&e, ERROR_ACCESS_DENIED) {
                    // TerminateProcess also answers "access denied" once the process has exited.
                    refused_or_gone(h.raw(), pid, birth)
                } else {
                    Failure::Other(e.message())
                }
            })?;
            Ok(1)
        }
        Op::Suspend | Op::Resume => {
            let h = open_same(pid, birth, PROCESS_SUSPEND_RESUME)?;
            allowed_image(h.raw(), allow)?;
            // Resuming is always safe; stopping a critical process is not.
            if op == Op::Suspend {
                not_critical(h.raw())?;
            }
            let status = unsafe {
                if op == Op::Suspend {
                    NtSuspendProcess(h.raw())
                } else {
                    NtResumeProcess(h.raw())
                }
            };
            if status == STATUS_ACCESS_DENIED {
                return Err(refused_or_gone(h.raw(), pid, birth));
            }
            if status < 0 {
                return Err(nt_failure(
                    status,
                    if op == Op::Suspend {
                        "NtSuspendProcess"
                    } else {
                        "NtResumeProcess"
                    },
                ));
            }
            Ok(1)
        }
    }
}

/// Restores and activates the process's first window ("Bring to front").
pub fn bring_to_front(pid: u32, birth: u64) -> Result<(), Failure> {
    let _pinned = open_same(pid, birth, PROCESS_ACCESS_RIGHTS(0))?;
    let w = *windows_of(pid).first().ok_or(Failure::NoWindow)?;
    unsafe {
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        if !SetForegroundWindow(w).as_bool() {
            return Err(Failure::Other("SetForegroundWindow refused".into()));
        }
    }
    Ok(())
}

fn token_of(h: HANDLE) -> Option<OwnedHandle> {
    let mut t = HANDLE::default();
    unsafe { OpenProcessToken(h, TOKEN_QUERY, &mut t) }.ok()?;
    Some(OwnedHandle(t))
}

/// (SID string, "DOMAIN\\user") of a token's user.
fn token_user(t: HANDLE) -> Option<(String, Option<String>)> {
    unsafe {
        let mut len = 0u32;
        let _ = GetTokenInformation(t, TokenUser, None, 0, &mut len);
        if len == 0 || len > 4096 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(
            t,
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
        let sid_text = text.to_string().unwrap_or_default();
        let _ = windows::Win32::Foundation::LocalFree(Some(HLOCAL(text.0 as *mut _)));
        if sid_text.is_empty() {
            return None;
        }
        let mut name = vec![0u16; 256];
        let mut domain = vec![0u16; 256];
        let (mut nn, mut dn) = (name.len() as u32, domain.len() as u32);
        let mut use_ = SID_NAME_USE::default();
        let account = LookupAccountSidW(
            None,
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut nn,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dn,
            &mut use_,
        )
        .is_ok()
        .then(|| {
            let (d, n) = (from_wide(&domain), from_wide(&name));
            if d.is_empty() {
                n
            } else {
                format!("{d}\\{n}")
            }
        });
        Some((sid_text, account))
    }
}

fn token_elevated(t: HANDLE) -> Option<bool> {
    let mut e = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    unsafe {
        GetTokenInformation(
            t,
            TokenElevation,
            Some(&mut e as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    }
    .ok()?;
    Some(e.TokenIsElevated != 0)
}

/// This process's user SID (the owner every remote request is checked against).
pub fn own_sid() -> Option<String> {
    let t = token_of(unsafe { GetCurrentProcess() })?;
    token_user(t.raw()).map(|u| u.0)
}

/// Whether this process runs elevated.
pub fn own_elevated() -> bool {
    token_of(unsafe { GetCurrentProcess() })
        .and_then(|t| token_elevated(t.raw()))
        .unwrap_or(false)
}

/// `SECURITY_MANDATORY_MEDIUM_RID`: a normal, unelevated user process.
pub const MEDIUM_INTEGRITY: u32 = 0x2000;

/// Who runs a process: its user SID and its token's integrity level (RID of the mandatory label,
/// None when unreadable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub sid: String,
    pub integrity: Option<u32>,
}

impl Owner {
    /// Above medium integrity (elevated, or a service's high/system level); None = unknown.
    pub fn elevated(&self) -> Option<bool> {
        self.integrity.map(|rid| rid > MEDIUM_INTEGRITY)
    }
}

fn token_integrity(t: HANDLE) -> Option<u32> {
    unsafe {
        let mut len = 0u32;
        let _ = GetTokenInformation(t, TokenIntegrityLevel, None, 0, &mut len);
        if len == 0 || len > 1024 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        GetTokenInformation(
            t,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut _),
            len,
            &mut len,
        )
        .ok()?;
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(sid, count as u32 - 1))
    }
}

/// The owner of `pid` if it is still the process born at `birth` and its token can be read; read on
/// the verified handle, independently of this process's own token.
pub fn owner(pid: u32, birth: u64) -> Option<Owner> {
    let h = open_same(pid, birth, PROCESS_ACCESS_RIGHTS(0)).ok()?;
    let t = token_of(h.raw())?;
    let (sid, _) = token_user(t.raw())?;
    Some(Owner {
        sid,
        integrity: token_integrity(t.raw()),
    })
}

/// The owner SID of `pid` if it is still the process born at `birth` and its token can be read.
pub fn owner_sid(pid: u32, birth: u64) -> Option<String> {
    owner(pid, birth).map(|o| o.sid)
}

fn command_line(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u64; 1024];
    let mut ok = false;
    for _ in 0..4 {
        let mut ret = 0u32;
        let status = unsafe {
            NtQueryInformationProcess(
                h,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * 8) as u32,
                &mut ret,
            )
        };
        if status >= 0 {
            ok = true;
            break;
        }
        if matches!(
            status,
            STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW
        ) && (ret as usize) <= 1 << 20
            && (ret as usize).div_ceil(8) > buf.len()
        {
            buf.resize((ret as usize).div_ceil(8) + 1, 0);
            continue;
        }
        return None;
    }
    if !ok {
        return None;
    }
    // UNICODE_STRING { Length u16, MaximumLength u16, (pad), Buffer *u16 @8 }, text in the same buffer.
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) };
    let length = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    let ptr = u64::from_le_bytes(bytes[8..16].try_into().ok()?) as usize;
    if length == 0 || ptr == 0 {
        return Some(String::new());
    }
    let start = ptr.checked_sub(buf.as_ptr() as usize)?;
    let raw = bytes.get(start..start.checked_add(length)?)?;
    let wide: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&wide))
}

/// What "Show details" shows about a process of this PC. Fields are None when Windows does not let
/// this user read them (another user's or a protected process).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Details {
    pub pid: u32,
    pub name: String,
    pub parent_pid: Option<u32>,
    /// Only when the parent PID still belongs to a process older than this one.
    pub parent_name: Option<String>,
    pub session: u32,
    pub user: Option<String>,
    pub sid: Option<String>,
    pub elevated: Option<bool>,
    pub path: Option<String>,
    pub command_line: Option<String>,
    /// Unix µs.
    pub started: u64,
    pub threads: u32,
    pub handles: u32,
    /// User + kernel time, seconds.
    pub cpu_seconds: f64,
    pub private_working_set: u64,
    pub working_set: u64,
    pub suspended: bool,
    /// Visible top-level windows (Bring to front, End task).
    pub windows: usize,
}

/// None when no process with this PID and creation time exists (any more).
pub fn details(pid: u32, birth: u64) -> Option<Details> {
    let all = snapshot().ok()?;
    let p = all
        .iter()
        .find(|p| p.pid == pid && filetime_to_unix_us(p.create_time) == birth)?;
    let mut d = Details {
        pid,
        name: p.name.clone(),
        parent_pid: (p.parent_pid != 0).then_some(p.parent_pid),
        session: p.session,
        started: birth,
        threads: p.threads,
        handles: p.handles,
        cpu_seconds: (p.user_100ns + p.kernel_100ns) as f64 / 1e7,
        private_working_set: p.private_working_set,
        working_set: p.working_set,
        suspended: p.suspended,
        ..Default::default()
    };
    d.parent_name = all
        .iter()
        .find(|q| q.pid == p.parent_pid && q.pid != 0 && q.create_time <= p.create_time)
        .map(|q| q.name.clone());
    if let Ok(h) = open_same(pid, birth, PROCESS_ACCESS_RIGHTS(0)) {
        d.path = image_path(h.raw());
        d.command_line = command_line(h.raw());
        if let Some(t) = token_of(h.raw()) {
            if let Some((sid, account)) = token_user(t.raw()) {
                d.sid = Some(sid);
                d.user = account;
            }
            d.elevated = token_elevated(t.raw());
        }
        d.windows = windows_of(pid).len();
        // Read last on the same handle: everything above belongs to this process.
        if birth_of(h.raw()) != Some(birth) {
            return None;
        }
    }
    Some(d)
}

/// Opens Explorer with the file selected ("Open file location").
pub fn reveal(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let p = std::path::Path::new(path);
    if !p.is_absolute() || path.contains('"') || !p.exists() {
        return Err("no such file".into());
    }
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// What a UAC-elevated child did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Elevated {
    Exit(u32),
    /// The user said No at the UAC prompt.
    Cancelled,
    Failed(String),
}

/// Starts `exe params` through the UAC prompt (`ShellExecuteExW` "runas", hidden window) and waits up
/// to `timeout_ms` for it to exit. Blocks: call it off the UI thread.
/// `HKLM\SOFTWARE\Thermo\InstallDir` (written by the MSI) and
/// `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\ProgramFilesDir`: keys only administrators can
/// write, never the caller's environment (review round 1, finding 1).
pub fn installed_locations() -> (Option<String>, Option<String>) {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    (
        super::util::reg_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Thermo", "InstallDir"),
        super::util::reg_string(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion",
            "ProgramFilesDir",
        ),
    )
}

/// `ShellExecuteExW` may hand the call to shell extensions, which expect COM on the calling thread.
struct Com(bool);

impl Com {
    fn init() -> Com {
        use windows::Win32::System::Com::{
            CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        };
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        Com(hr.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// `exe` must be the verified, admin-protected installed copy (the caller checks it); `dir` is its
/// protected directory and becomes the working directory.
pub fn run_elevated(
    exe: &std::path::Path,
    dir: &std::path::Path,
    params: &str,
    timeout_ms: u32,
) -> Elevated {
    let _com = Com::init();
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let args = wide(params);
    let cwd = wide(&dir.to_string_lossy());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_UNICODE,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(cwd.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        return if hresult_is(&e, ERROR_CANCELLED) {
            Elevated::Cancelled
        } else {
            Elevated::Failed(e.message())
        };
    }
    if info.hProcess.is_invalid() {
        return Elevated::Failed("no process handle".into());
    }
    let h = OwnedHandle(info.hProcess);
    if unsafe { WaitForSingleObject(h.raw(), timeout_ms) } != WAIT_OBJECT_0 {
        return Elevated::Failed("the elevated helper did not finish".into());
    }
    let mut code = 0u32;
    match unsafe { GetExitCodeProcess(h.raw(), &mut code) } {
        Ok(()) => Elevated::Exit(code),
        Err(e) => Elevated::Failed(e.message()),
    }
}

/// Opens an `https://` address in the default browser (the CPU card's PawnIO link).
pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") || url.contains('"') || url.chars().any(char::is_whitespace) {
        return Err("not an https address".into());
    }
    let _com = Com::init();
    let verb = wide("open");
    let file = wide(url);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_UNICODE,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.message())
}

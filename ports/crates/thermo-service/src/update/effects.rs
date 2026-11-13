//! What the runner does to the machine (Windows): [`WinEffects`] implements the transaction's
//! [`Effects`] for the real installation and for a simulation root.
//!
//! | Step | Real | Simulation |
//! | --- | --- | --- |
//! | installed build | `HKLM\SOFTWARE\Thermo` `Version` + `Build` (written by the MSI), else `%ProgramFiles%\Thermo\thermo-service.exe --print-version` (admin-only binary) | `<sim>\ProgramFiles\Thermo\version.json` |
//! | stop apps | `quit_apps` on the pipe, wait ≤ 15 s, then terminate a straggler whose image is `Thermo.exe` of the install directory | same, image `bin\thermo.exe` (the simulated app is `thermo update _sim-app`) |
//! | install | `%SystemRoot%\System32\msiexec.exe /i <store copy> /qn /norestart /l*v <log> THERMO_UPDATE=1` | parse the simulated package, stop the simulated service, write the product, start it |
//! | uninstall (downgrade fallback) | the `Thermo Users` members are saved, `msiexec /x {ProductCode}` for every product with the package's UpgradeCode; members are re-added after the next install | remove the product |
//! | service | SCM: start `ThermoCollector` if the package left it stopped | the console process in `<sim>\scm\service.json` |
//! | restart apps | `WTSQueryUserToken` + `CreateProcessAsUserW` in each recorded session: `Thermo.exe --background --after-update <run>` | `thermo update _sim-app` |
//! | health | SCM running, pipe `status` reports the build and version, installed keys = manifest keys, same pid 5 s later, restarted apps alive | same (1 s settle) |
//!
//! Processes are only ever terminated after checking pid **and** creation time **and** image path.

use super::layout::Layout;
use super::proto::{AppSession, UpdateRequest, UpdateResponse};
use super::sim::{self, SimPackage, SimService};
use super::store::{Store, KEEP};
use super::txn::{Effects, Journal};
use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use thermo_wire::updates::InstalledVersion;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, StartServiceW,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_STATUS_PROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenMutexW, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

pub const DETACHED_PROCESS: u32 = 0x0000_0008;
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Detached processes (the runner, the simulated service, a restarted app) must not inherit this
/// process's console or pipe handles: std's `Command` passes every inheritable handle on, and a
/// long-lived child would keep a terminal or a calling script's pipe open. Clears the inherit flag
/// of this process's standard handles (the child still gets the explicit `Stdio` it is given).
pub fn no_inherit_std() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for n in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe {
            let h = GetStdHandle(n);
            if !h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ---------------------------------------------------------------- service control manager

/// `running`, `stopped`, … or None when the service is not installed.
pub fn scm_state(name: &str) -> Option<String> {
    scm_query(name).map(|(s, _)| state_name(s).to_string())
}

fn state_name(s: u32) -> &'static str {
    match s {
        1 => "stopped",
        2 => "start_pending",
        3 => "stop_pending",
        4 => "running",
        5 => "continue_pending",
        6 => "pause_pending",
        7 => "paused",
        _ => "unknown",
    }
}

/// (state, pid) of a service.
pub fn scm_query(name: &str) -> Option<(u32, u32)> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return None;
        }
        let w = wide(name);
        let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            CloseServiceHandle(scm);
            return None;
        }
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut need = 0u32;
        let ok = QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            (&mut st as *mut SERVICE_STATUS_PROCESS).cast(),
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut need,
        );
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        (ok != 0).then_some((st.dwCurrentState, st.dwProcessId))
    }
}

fn scm_start(name: &str) -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(format!(
                "OpenSCManager: {}",
                std::io::Error::last_os_error()
            ));
        }
        let w = wide(name);
        let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_START | SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let e = std::io::Error::last_os_error();
            CloseServiceHandle(scm);
            return Err(format!("OpenService({name}): {e}"));
        }
        let ok = StartServiceW(svc, 0, std::ptr::null());
        let e = std::io::Error::last_os_error();
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        // 1056 = ERROR_SERVICE_ALREADY_RUNNING
        if ok == 0 && e.raw_os_error() != Some(1056) {
            return Err(format!("StartService({name}): {e}"));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- processes

struct Proc(HANDLE);
impl Drop for Proc {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open_process(pid: u32, rights: u32) -> Option<Proc> {
    let h = unsafe { OpenProcess(rights, 0, pid) };
    (!h.is_null()).then_some(Proc(h))
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// Creation time of a running process (FILETIME), None if it is gone or not accessible.
pub fn creation_time(pid: u32) -> Option<u64> {
    let p = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let z = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    (unsafe { GetProcessTimes(p.0, &mut c, &mut e, &mut k, &mut u) } != 0).then(|| ft(c))
}

fn running(p: &Proc) -> bool {
    unsafe { WaitForSingleObject(p.0, 0) != WAIT_OBJECT_0 }
}

/// The process `pid` that started at `created` is still running.
pub fn alive(pid: u32, created: u64) -> bool {
    match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE) {
        Some(p) => running(&p) && creation_time(pid) == Some(created),
        None => false,
    }
}

pub fn image_path(pid: u32) -> Option<PathBuf> {
    let p = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = vec![0u16; 1024];
    let mut n = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(p.0, 0, buf.as_mut_ptr(), &mut n) } == 0 {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    n(a) == n(b)
}

/// Waits up to `timeout` for `pid` to exit. true = it is gone.
pub fn wait_exit(pid: u32, timeout: Duration) -> bool {
    match open_process(pid, PROCESS_SYNCHRONIZE) {
        Some(p) => unsafe { WaitForSingleObject(p.0, timeout.as_millis() as u32) == WAIT_OBJECT_0 },
        None => true,
    }
}

/// Terminates `pid` only if it is still the process that started at `created` (when given) and its
/// image is `image`.
pub fn terminate_verified(pid: u32, created: Option<u64>, image: &Path) -> Result<(), String> {
    let Some(p) = open_process(
        pid,
        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
    ) else {
        return Ok(()); // gone
    };
    if !running(&p) {
        return Ok(());
    }
    if let Some(c) = created {
        if creation_time(pid) != Some(c) {
            return Ok(()); // the pid was reused: not ours
        }
    }
    match image_path(pid) {
        Some(i) if same_file(&i, image) => {}
        Some(i) => {
            return Err(format!(
                "pid {pid} is {}, not {}; not terminated",
                i.display(),
                image.display()
            ))
        }
        None => {
            return Err(format!(
                "cannot read the image of pid {pid}; not terminated"
            ))
        }
    }
    unsafe {
        TerminateProcess(p.0, 1);
        WaitForSingleObject(p.0, 10_000);
    }
    Ok(())
}

/// Runs a program with a hard deadline (killed on timeout); returns (exit code, stdout).
pub fn run_bounded(exe: &Path, args: &[&str], timeout: Duration) -> Result<(i32, String), String> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    let end = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                if let Some(mut s) = child.stdout.take() {
                    use std::io::Read;
                    let _ = s.by_ref().take(1 << 20).read_to_string(&mut out);
                }
                return Ok((status.code().unwrap_or(-1), out));
            }
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{} did not finish within {} s (killed)",
                    exe.display(),
                    timeout.as_secs()
                ));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The boot-time recovery task (SYSTEM, at start-up) running the protected entry point: created
/// right before the downgrade fallback removes the product (no service exists until the reinstall),
/// removed when no transaction is pending.
pub const BOOT_TASK: &str = r"Thermo\UpdateRecovery";
/// The one-off task an administrator's recovery `id` hands its work to: only LocalSystem may start
/// apps in user sessions (`WTSQueryUserToken` needs SeTcbPrivilege; review phase 3 round 2,
/// finding 11). One per run (round 3, finding 14).
pub fn now_task(id: &str) -> String {
    format!(r"Thermo\UpdateRecoveryNow-{id}")
}

/// What a simulation records instead of registering a real task (`<sim>\scm\tasks\<name>.json`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SimTask {
    pub name: String,
    pub principal: String,
    pub trigger: String,
    pub exe: String,
    pub args: Vec<String>,
}

pub fn sim_task_file(l: &Layout, name: &str) -> Option<PathBuf> {
    let leaf = name.rsplit('\\').next().unwrap_or(name);
    Some(l.sim_dir("scm")?.join("tasks").join(format!("{leaf}.json")))
}

/// Simulation test hook `<sim>\scm\task-fault`: `spawn`, `timeout` or `exit` (Task Scheduler) or
/// `image` (the protected entry point cannot be staged).
fn sim_task_fault(l: &Layout) -> Option<String> {
    let f = l.sim_dir("scm")?.join("task-fault");
    std::fs::read_to_string(f)
        .ok()
        .map(|s| s.trim().to_string())
}

fn schtasks(args: &[&str]) -> Result<(), String> {
    match run_bounded(
        &system32().join("schtasks.exe"),
        args,
        Duration::from_secs(30),
    ) {
        Ok((0, _)) => Ok(()),
        Ok((c, out)) => Err(format!("schtasks {} exit {c}: {}", args[0], out.trim())),
        Err(e) => Err(format!("schtasks: {e}")),
    }
}

/// Registers `name` (SYSTEM, highest privileges) running the protected entry point with `args`, at
/// start-up or on demand. Fails unless Task Scheduler confirms (exit 0).
pub fn task_create(l: &Layout, name: &str, onstart: bool, args: &[&str]) -> Result<(), String> {
    let entry = l.bin().join(super::layout::RECOVER_EXE);
    if l.simulate() {
        match sim_task_fault(l).as_deref() {
            Some("spawn") => {
                return Err("schtasks: cannot start schtasks.exe (os error 2) [simulated]".into())
            }
            Some("timeout") => {
                return Err("schtasks: did not finish within 30 s (killed) [simulated]".into())
            }
            Some("exit") => {
                return Err("schtasks /Create exit 1: ERROR: Access is denied. [simulated]".into())
            }
            _ => {}
        }
        let f = sim_task_file(l, name).ok_or("not a simulation")?;
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let t = SimTask {
            name: name.into(),
            principal: "SYSTEM".into(),
            trigger: if onstart { "onstart" } else { "demand" }.into(),
            exe: entry.display().to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        return super::fsutil::write_json(&f, &t).map_err(|e| e.to_string());
    }
    let tr = format!("{} {}", entry.display(), args.join(" "));
    let mut a = vec![
        "/Create", "/F", "/RU", "SYSTEM", "/RL", "HIGHEST", "/TN", name, "/TR", &tr,
    ];
    if onstart {
        a.extend(["/SC", "ONSTART"]);
    } else {
        // Started with /Run only (a start time in the past is accepted with a warning).
        a.extend(["/SC", "ONCE", "/ST", "00:00"]);
    }
    schtasks(&a)
}

/// Starts a registered task now. A simulation starts the recorded command itself, as the
/// simulated SYSTEM (`THERMO_SIM_SYSTEM`).
pub fn task_run(l: &Layout, name: &str) -> Result<(), String> {
    if !l.simulate() {
        return schtasks(&["/Run", "/TN", name]);
    }
    let f = sim_task_file(l, name).ok_or("not a simulation")?;
    let t: SimTask = super::fsutil::read_json(&f, 1 << 16).ok_or("no such task")?;
    let root = l.sim.as_ref().ok_or("not a simulation")?;
    // Test hook `<sim>\scm\task-hold`: the task is queued, and the harness releases it later
    // (with this function, the hook removed).
    if l.sim_dir("scm")
        .is_some_and(|d| d.join("task-hold").exists())
    {
        return Ok(());
    }
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(l.logs().join("runner.out"))
        .map_err(|e| e.to_string())?;
    no_inherit_std();
    let spawn = |flags: u32| {
        Command::new(&t.exe)
            .args(&t.args)
            .arg("--update-sim-root")
            .arg(root)
            .env("THERMO_SIM_SYSTEM", "1")
            .current_dir(&l.root)
            .stdin(Stdio::null())
            .stdout(out.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .stderr(out.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .creation_flags(flags)
            .spawn()
    };
    spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP))
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", t.exe))
}

/// Removes a task if it exists; a failure is reported (the caller logs it and retries later).
pub fn task_delete(l: &Layout, name: &str) -> Result<(), String> {
    if l.simulate() {
        return match sim_task_file(l, name) {
            Some(f) if f.exists() => std::fs::remove_file(f).map_err(|e| e.to_string()),
            _ => Ok(()),
        };
    }
    if schtasks(&["/Query", "/TN", name]).is_err() {
        return Ok(()); // not registered
    }
    schtasks(&["/Delete", "/F", "/TN", name])
}

/// The protected entry point `Updates\bin\thermo-update-recover.exe` is a copy of this (admin-only)
/// runner image, checked byte for byte.
pub fn stage_recover_entry(l: &Layout) -> Result<PathBuf, String> {
    let entry = l.bin().join(super::layout::RECOVER_EXE);
    if l.simulate() && sim_task_fault(l).as_deref() == Some("image") {
        return Err(format!(
            "{}: Access is denied. (os error 5) [simulated]",
            entry.display()
        ));
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let want = std::fs::read(&me).map_err(|e| format!("{}: {e}", me.display()))?;
    if std::fs::read(&entry).ok().as_deref() != Some(&want[..]) {
        std::fs::copy(&me, &entry).map_err(|e| format!("{}: {e}", entry.display()))?;
        if std::fs::read(&entry).ok().as_deref() != Some(&want[..]) {
            return Err(format!("{}: the copy differs", entry.display()));
        }
    }
    Ok(entry)
}

/// The boot-time backstop for the downgrade fallback's uninstall/install gap: the protected entry
/// point staged and the SYSTEM start-up task registered — or an error, and the product is not
/// removed (review phase 3 round 2, finding 12).
pub fn boot_backstop(l: &Layout) -> Result<(), String> {
    stage_recover_entry(l)?;
    task_create(l, BOOT_TASK, true, &["--update-recover"])?;
    l.log(&format!("boot-time recovery task {BOOT_TASK} registered"));
    Ok(())
}

/// Removes the boot-time task once nothing is pending (logged on failure, retried next time).
pub fn remove_boot_task(l: &Layout) {
    if let Err(e) = task_delete(l, BOOT_TASK) {
        l.log(&format!(
            "removing the boot-time recovery task: {e} (retried at the next run)"
        ));
    }
}

/// Whether this process may start apps in user sessions: it runs as LocalSystem. In a simulation:
/// started by the simulated service or the simulated Task Scheduler (`THERMO_SIM_SYSTEM`).
pub fn is_system(l: &Layout) -> bool {
    if l.simulate() {
        return std::env::var_os("THERMO_SIM_SYSTEM").is_some();
    }
    crate::win::security::current_user_sid().as_deref() == Some("S-1-5-18")
}

/// The package open with only read sharing: nobody can write, replace or delete it while held.
fn hold(package: &Path) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1)
        .open(package)
        .map_err(|e| format!("{}: {e}", package.display()))
}

/// Which build a journaled package must be.
fn expected<'a>(package: &Path, j: &'a Journal) -> &'a InstalledVersion {
    if j.from_package
        .as_deref()
        .is_some_and(|p| same_file(Path::new(p), package))
    {
        &j.from
    } else {
        &j.to
    }
}

fn delete_at_reboot(p: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    let w = wide(&p.display().to_string());
    unsafe {
        MoveFileExW(w.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

fn system32() -> PathBuf {
    let mut buf = vec![0u16; 260];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    if n == 0 || n >= buf.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
}

fn msi_meaning(code: i32) -> &'static str {
    match code {
        1602 => "cancelled",
        1603 => {
            "fatal error during installation (for an older package: a newer version is installed)"
        }
        1605 => "the product is not installed",
        1618 => "another installation is in progress",
        1619 => "the package could not be opened",
        1620 => "the package is not a valid Windows Installer package",
        1638 => "another version of this product is already installed",
        1641 | 3010 => "a restart is required",
        _ => "see the msiexec log",
    }
}

// ---------------------------------------------------------------- MSI database

mod msi {
    use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
        MsiCloseHandle, MsiDatabaseOpenViewW, MsiEnumRelatedProductsW, MsiOpenDatabaseW,
        MsiRecordGetStringW, MsiViewExecute, MsiViewFetch,
    };

    struct H(u32);
    impl Drop for H {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { MsiCloseHandle(self.0) };
            }
        }
    }

    /// A property of the package's Property table (read-only open).
    pub fn property(package: &std::path::Path, name: &str) -> Result<String, String> {
        let p = super::wide(&package.display().to_string());
        let mut db = 0u32;
        let r = unsafe { MsiOpenDatabaseW(p.as_ptr(), std::ptr::null(), &mut db) };
        if r != 0 {
            return Err(format!("MsiOpenDatabase({}): error {r}", package.display()));
        }
        let db = H(db);
        let q = super::wide(&format!(
            "SELECT `Value` FROM `Property` WHERE `Property`='{}'",
            name.replace('\'', "")
        ));
        let mut view = 0u32;
        if unsafe { MsiDatabaseOpenViewW(db.0, q.as_ptr(), &mut view) } != 0 {
            return Err("MsiDatabaseOpenView failed".into());
        }
        let view = H(view);
        if unsafe { MsiViewExecute(view.0, 0) } != 0 {
            return Err("MsiViewExecute failed".into());
        }
        let mut rec = 0u32;
        if unsafe { MsiViewFetch(view.0, &mut rec) } != 0 {
            return Err(format!("{} has no property {name}", package.display()));
        }
        let rec = H(rec);
        let mut buf = vec![0u16; 256];
        let mut n = buf.len() as u32;
        if unsafe { MsiRecordGetStringW(rec.0, 1, buf.as_mut_ptr(), &mut n) } != 0 {
            return Err("MsiRecordGetString failed".into());
        }
        Ok(String::from_utf16_lossy(&buf[..n as usize]))
    }

    /// Installed products with this UpgradeCode.
    pub fn related(upgrade_code: &str) -> Vec<String> {
        let u = super::wide(upgrade_code);
        let mut out = Vec::new();
        for i in 0..16 {
            let mut buf = vec![0u16; 39];
            if unsafe { MsiEnumRelatedProductsW(u.as_ptr(), 0, i, buf.as_mut_ptr()) } != 0 {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..38]));
        }
        out
    }
}

// ---------------------------------------------------------------- the pipe (as the runner)

/// One `status` request to the service on `pipe`.
pub fn pipe_status(pipe: &str) -> Result<super::proto::StatusInfo, String> {
    let mut c = conn(pipe)?;
    match request(&mut c, UpdateRequest::Status)? {
        UpdateResponse::Status(s) => Ok(*s),
        other => Err(format!("unexpected reply {other:?}")),
    }
}

fn conn(pipe: &str) -> Result<crate::win::client::CollectorClient, String> {
    crate::win::client::CollectorClient::connect(Some(pipe), "thermo-update-runner", 5000)
        .map(|(c, _)| c)
}

fn request(
    c: &mut crate::win::client::CollectorClient,
    r: UpdateRequest,
) -> Result<UpdateResponse, String> {
    use crate::protocol::{ClientMessage, ServerMessage};
    c.send(&ClientMessage::Update {
        request: Box::new(r),
    })
    .map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        match c.recv(500) {
            Ok(Some(ServerMessage::Update { reply })) => return Ok(*reply),
            Ok(_) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no reply".into())
}

// ---------------------------------------------------------------- simulated service

fn sim_scm_file(l: &Layout) -> PathBuf {
    l.sim_dir("scm").expect("simulation").join("service.json")
}

/// The simulated service's pid if it runs.
pub fn sim_service_running(l: &Layout) -> Option<u32> {
    let s: SimService = super::fsutil::read_json(&sim_scm_file(l), 4096)?;
    alive(s.pid, s.created).then_some(s.pid)
}

/// Starts `<sim>\ProgramFiles\Thermo\thermo-service.exe --console --update-sim-root <sim>`.
pub fn sim_service_start(l: &Layout) -> Result<u32, String> {
    if let Some(pid) = sim_service_running(l) {
        return Ok(pid);
    }
    let root = l.sim.as_ref().ok_or("not a simulation")?;
    let exe = l.install_dir.join(super::layout::SERVICE_EXE);
    if !exe.is_file() || sim::product(l).is_none() {
        return Err("the simulated product is not installed".into());
    }
    let dir = l.sim_dir("scm").unwrap();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("service.log"))
        .map_err(|e| e.to_string())?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    no_inherit_std();
    let spawn = |flags: u32| {
        Command::new(&exe)
            .args(["--console", "--update-sim-root"])
            .arg(root)
            .env("THERMO_SIM_SYSTEM", "1")
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .stderr(err.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .creation_flags(flags)
            .spawn()
    };
    let child = spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP))
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    let pid = child.id();
    let created = creation_time(pid).ok_or("the simulated service exited at once")?;
    super::fsutil::write_json(&sim_scm_file(l), &SimService { pid, created })
        .map_err(|e| e.to_string())?;
    Ok(pid)
}

pub fn sim_service_stop(l: &Layout) -> Result<(), String> {
    let Some(s) = super::fsutil::read_json::<SimService>(&sim_scm_file(l), 4096) else {
        return Ok(());
    };
    let exe = l.install_dir.join(super::layout::SERVICE_EXE);
    terminate_verified(s.pid, Some(s.created), &exe)?;
    let _ = std::fs::remove_file(sim_scm_file(l));
    Ok(())
}

/// `thermo-service --update-sim-scm start|stop|status --update-sim-root <dir>` (test harness).
pub fn sim_scm_main(args: &[String]) -> i32 {
    let value = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let Some(root) = value("--update-sim-root") else {
        eprintln!("--update-sim-scm needs --update-sim-root <dir>");
        return 2;
    };
    let root = match super::layout::simulation_root(&root) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let l = Layout::simulation(&root);
    match value("--update-sim-scm").as_deref() {
        Some("start") => match sim_service_start(&l) {
            Ok(pid) => {
                println!("{pid}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("stop") => match sim_service_stop(&l) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("status") => match sim_service_running(&l) {
            Some(pid) => {
                println!("running {pid}");
                0
            }
            None => {
                println!("stopped");
                3
            }
        },
        _ => {
            eprintln!("--update-sim-scm start|stop|status");
            2
        }
    }
}

// ---------------------------------------------------------------- the effects

pub struct WinEffects {
    pub layout: Layout,
    pub run_id: String,
    /// Test hook: seconds to wait before the health check.
    pub health_delay: Option<f64>,
    launched: RefCell<Vec<(u32, u64)>>,
    /// Sessions whose replacement app could not be started (fails the health check; review
    /// phase 3, finding 4). A signed-out session is not a failure.
    launch_failures: RefCell<Vec<String>>,
}

impl WinEffects {
    pub fn new(layout: Layout, run_id: &str, health_delay: Option<f64>) -> Self {
        WinEffects {
            layout,
            run_id: run_id.to_string(),
            health_delay,
            launched: RefCell::new(vec![]),
            launch_failures: RefCell::new(vec![]),
        }
    }
    fn sim(&self) -> bool {
        self.layout.simulate()
    }
    fn settle(&self) -> Duration {
        if self.sim() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(5)
        }
    }
    fn app_image(&self) -> PathBuf {
        if self.sim() {
            self.layout.install_dir.join(super::layout::CLI_EXE)
        } else {
            self.layout.install_dir.join(super::layout::APP_EXE)
        }
    }
    fn msi_log(&self, step: &str) -> PathBuf {
        let _ = std::fs::create_dir_all(self.layout.logs());
        self.layout
            .logs()
            .join(format!("msiexec-{}-{step}.log", self.run_id))
    }
    fn group_file(&self) -> PathBuf {
        self.layout
            .runs()
            .join(format!("{}.group.json", self.run_id))
    }
    fn msiexec(&self, args: &[&str], step: &str) -> Result<(), String> {
        let exe = system32().join("msiexec.exe");
        let log = self.msi_log(step);
        let log_s = log.display().to_string();
        let mut full: Vec<&str> = args.to_vec();
        // Restart Manager off: the runner stops and restarts the apps itself and the package's
        // ServiceControl stops the service. With it on, RM tried to shut down a console `thermo`
        // waiting for the result and other sessions' apps, and on the test PC the Windows Installer
        // service terminated during the nested removal of the old product (msiexec 1601).
        full.extend([
            "/qn",
            "/norestart",
            "/l*v",
            &log_s,
            "THERMO_UPDATE=1",
            "MSIRESTARTMANAGERCONTROL=Disable",
        ]);
        let end = Instant::now() + Duration::from_secs(300);
        loop {
            self.log(&format!("msiexec {}", full.join(" ")));
            let (code, _) = run_bounded(&exe, &full, Duration::from_secs(900))?;
            match code {
                0 | 3010 => return Ok(()),
                1618 if Instant::now() < end => {
                    self.log("Windows Installer is busy (1618); retrying in 10 s");
                    std::thread::sleep(Duration::from_secs(10));
                }
                c => {
                    return Err(format!(
                        "msiexec exit {c} ({}); log {}",
                        msi_meaning(c),
                        log.display()
                    ))
                }
            }
        }
    }
    /// Executables a user process may still run from the install directory: the `thermo` CLI that
    /// waits for this very update, an app the service could not reach. Windows lets a running image
    /// be renamed, so they are moved aside (`<name>.update-<run>.old`) and the package installs into
    /// free paths instead of scheduling a reboot replacement.
    fn move_aside_in_use(&self) -> Vec<(PathBuf, PathBuf)> {
        use std::os::windows::fs::OpenOptionsExt;
        let mut moved = vec![];
        for rel in [super::layout::CLI_EXE, super::layout::APP_EXE] {
            let path = self.layout.install_dir.join(rel);
            let in_use = matches!(
                std::fs::OpenOptions::new().write(true).share_mode(0).open(&path),
                Err(e) if e.raw_os_error() == Some(32)
            );
            if !in_use {
                continue;
            }
            let aside = path.with_extension(format!("exe.update-{}.old", self.run_id));
            match std::fs::rename(&path, &aside) {
                Ok(()) => {
                    self.log(&format!(
                        "{} is in use; moved aside to {}",
                        path.display(),
                        aside.display()
                    ));
                    moved.push((path, aside));
                }
                Err(e) => self.log(&format!(
                    "{} is in use and cannot be moved aside: {e}",
                    path.display()
                )),
            }
        }
        moved
    }

    /// msiexec failed: the files moved aside go back where the old product expects them.
    fn put_back(&self, moved: &[(PathBuf, PathBuf)]) {
        for (path, aside) in moved {
            if !path.exists() {
                if let Err(e) = std::fs::rename(aside, path) {
                    self.log(&format!("cannot put {} back: {e}", path.display()));
                }
            }
        }
    }

    /// The new files are in place: delete the moved copies now, or at the next reboot while a
    /// process still runs from them.
    fn discard(&self, moved: &[(PathBuf, PathBuf)]) {
        for (_, aside) in moved {
            self.remove_aside(aside);
        }
    }

    /// Deletes a moved-aside copy, or (real installation only) schedules it for the next reboot;
    /// a simulation leaves it for the next runner's [`Self::repair_moved_aside`].
    fn remove_aside(&self, aside: &Path) {
        if std::fs::remove_file(aside).is_err() && !self.sim() {
            delete_at_reboot(aside);
        }
    }

    /// A runner that died between moving a file aside and msiexec: put back what is missing, delete
    /// stale copies (called at every runner start).
    pub fn repair_moved_aside(&self) {
        for dir in [
            self.layout.install_dir.clone(),
            self.layout.install_dir.join("bin"),
        ] {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(i) = name.find(".exe.update-") else {
                    continue;
                };
                if !name.ends_with(".old") {
                    continue;
                }
                let original = dir.join(&name[..i + 4]);
                if !original.exists() {
                    let _ = std::fs::rename(e.path(), &original);
                    self.log(&format!(
                        "put back {} (moved aside by an interrupted run)",
                        original.display()
                    ));
                } else {
                    self.remove_aside(&e.path());
                }
            }
        }
    }

    /// ListApps / QuitApps on the pipe; an unreachable service = no apps known (logged).
    fn apps_request(&self, r: UpdateRequest) -> Vec<AppSession> {
        let what = format!("{r:?}");
        match conn(&self.layout.pipe).and_then(|mut c| match request(&mut c, r)? {
            UpdateResponse::AppsNotified { apps } => Ok(apps),
            other => Err(format!("unexpected reply {other:?}")),
        }) {
            Ok(a) => a,
            Err(e) => {
                self.log(&format!("{what}: {e} (continuing)"));
                vec![]
            }
        }
    }

    fn restore_group(&self) {
        let Some(members) = super::fsutil::read_json::<Vec<String>>(&self.group_file(), 1 << 20)
        else {
            return;
        };
        for sid in members {
            match crate::win::group::add_member(&sid) {
                Ok(_) => {}
                Err(e) => self.log(&format!("re-adding {sid} to Thermo Users: {e}")),
            }
        }
        self.log("Thermo Users members restored after the reinstall");
    }
    fn service_pid(&self) -> Option<u32> {
        if self.sim() {
            sim_service_running(&self.layout)
        } else {
            match scm_query(super::layout::SERVICE_NAME) {
                Some((s, pid)) if s == SERVICE_RUNNING => Some(pid),
                _ => None,
            }
        }
    }
    fn service_reports(&self, want: &InstalledVersion) -> Result<(), String> {
        let st = pipe_status(&self.layout.pipe)?;
        if st.service_build != want.build || st.service_version != want.version {
            return Err(format!(
                "the service reports {} (build {}), expected {} (build {})",
                st.service_version, st.service_build, want.version, want.build
            ));
        }
        Ok(())
    }
    /// Ok(None) = the session's user is signed out (nothing to restart).
    fn launch(&self, session: u32) -> Result<Option<(u32, u64)>, String> {
        let image = self.app_image();
        if self.sim() {
            let root = self.layout.sim.as_ref().unwrap();
            // The real path's WTSQueryUserToken fails first for anyone but LocalSystem.
            if !is_system(&self.layout) {
                return Err("WTSQueryUserToken: A required privilege is not held by the client. (os error 1314) [simulated]".into());
            }
            if root.join("User").join("signed-out").exists() {
                return Ok(None);
            }
            no_inherit_std();
            let child = Command::new(&image)
                .args(["update", "_sim-app", "--simulate", "--prefix"])
                .arg(root)
                .args(["--after-update", &self.run_id])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
                .spawn()
                .map_err(|e| e.to_string())?;
            let pid = child.id();
            return Ok(Some((pid, creation_time(pid).unwrap_or(0))));
        }
        launch_in_session(
            session,
            &image,
            &["--background", "--after-update", &self.run_id],
            &self.layout.install_dir,
        )
    }
}

/// Starts `exe` as the user logged on to `session` (SYSTEM only: `WTSQueryUserToken`).
fn launch_in_session(
    session: u32,
    exe: &Path,
    args: &[&str],
    cwd: &Path,
) -> Result<Option<(u32, u64)>, String> {
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    use windows_sys::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
    };
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if WTSQueryUserToken(session, &mut token) == 0 {
            // ERROR_NO_TOKEN: nobody is signed in to that session any more.
            if std::io::Error::last_os_error().raw_os_error() == Some(1008) {
                return Ok(None);
            }
            return Err(format!(
                "no user token for session {session}: {}",
                std::io::Error::last_os_error()
            ));
        }
        let token = Proc(token);
        let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
        let have_env = CreateEnvironmentBlock(&mut env, token.0, 0) != 0;
        let mut cmd = format!("\"{}\"", exe.display());
        for a in args {
            cmd.push(' ');
            cmd.push_str(a);
        }
        let mut cmd_w = wide(&cmd);
        let exe_w = wide(&exe.display().to_string());
        let cwd_w = wide(&cwd.display().to_string());
        let mut desktop = wide("winsta0\\default");
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessAsUserW(
            token.0,
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NEW_PROCESS_GROUP,
            if have_env { env } else { std::ptr::null_mut() },
            cwd_w.as_ptr(),
            &si,
            &mut pi,
        );
        let e = std::io::Error::last_os_error();
        if have_env {
            DestroyEnvironmentBlock(env);
        }
        if ok == 0 {
            return Err(format!("CreateProcessAsUser({}): {e}", exe.display()));
        }
        CloseHandle(pi.hThread);
        let created = creation_time(pi.dwProcessId).unwrap_or(0);
        CloseHandle(pi.hProcess);
        Ok(Some((pi.dwProcessId, created)))
    }
}

impl Effects for WinEffects {
    fn log(&self, line: &str) {
        self.layout.log(&format!(
            "[{}] {line}",
            &self.run_id[..self.run_id.len().min(8)]
        ));
    }

    fn installed(&self) -> Option<InstalledVersion> {
        if self.sim() {
            return sim::installed(&self.layout);
        }
        let exe = self.layout.install_dir.join(super::layout::SERVICE_EXE);
        if !exe.is_file() {
            return None;
        }
        // The MSI's own record (phase 3a: HKLM\SOFTWARE\Thermo, Version + Build, REG_SZ, written and
        // removed with the product; HKLM is admin-only writable).
        let reg = |name: &str| {
            thermo_sys::windows::util::reg_string(
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Thermo",
                name,
            )
        };
        if let (Some(version), Some(build)) = (
            reg("Version"),
            reg("Build").and_then(|b| b.trim().parse().ok()),
        ) {
            return Some(InstalledVersion {
                version: version.trim().to_string(),
                build,
            });
        }
        // Fallback: ask the installed (admin-only) binary itself.
        let (code, out) = run_bounded(&exe, &["--print-version"], Duration::from_secs(20)).ok()?;
        if code != 0 {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
        Some(InstalledVersion {
            version: v.get("version")?.as_str()?.to_string(),
            build: v.get("build")?.as_i64()?,
        })
    }

    fn installer_busy(&self) -> bool {
        if self.sim() {
            return false;
        }
        let name = wide("Global\\_MSIExecute");
        let h = unsafe { OpenMutexW(0x0010_0000, 0, name.as_ptr()) };
        if h.is_null() {
            return false;
        }
        unsafe { CloseHandle(h) };
        true
    }

    fn list_apps(&self, _j: &Journal) -> Vec<AppSession> {
        self.apps_request(UpdateRequest::ListApps {
            run_id: self.run_id.clone(),
        })
    }

    fn quit_apps(&self, _j: &Journal, targets: &[AppSession]) {
        self.apps_request(UpdateRequest::QuitApps {
            run_id: self.run_id.clone(),
            apps: targets.to_vec(),
        });
    }

    fn wait_apps(&self, j: &Journal) -> Result<(), String> {
        let image = self.app_image();
        for a in &j.apps {
            // A known birth tells the listed instance from a process that reuses its pid.
            let created = (a.created != 0).then_some(a.created);
            if created.is_some_and(|c| !alive(a.pid, c)) {
                continue;
            }
            if !wait_exit(a.pid, Duration::from_secs(15)) {
                self.log(&format!(
                    "app pid {} did not quit in 15 s; terminating it",
                    a.pid
                ));
                terminate_verified(a.pid, created, &image)?;
            }
        }
        // Instances this transaction restarted (this runner, or one that crashed: the journal):
        // the service they talk to may be the broken build or gone, so they are not necessarily
        // reachable through it. One whose image was already moved aside is left running.
        let mut launched: Vec<(u32, u64)> = self.launched.borrow_mut().drain(..).collect();
        launched.extend(j.launched.iter().copied());
        launched.sort_unstable();
        launched.dedup();
        for (pid, created) in launched {
            if alive(pid, created) && !wait_exit(pid, Duration::from_secs(5)) {
                self.log(&format!(
                    "restarted app pid {pid} did not quit in 5 s; terminating it"
                ));
                if let Err(e) = terminate_verified(pid, Some(created), &image) {
                    self.log(&e);
                }
            }
        }
        Ok(())
    }

    fn start_apps(&self, j: &Journal) -> Vec<(u32, u64)> {
        let mut started = vec![];
        let mut sessions: Vec<u32> = j.apps.iter().map(|a| a.session).collect();
        sessions.sort_unstable();
        sessions.dedup();
        self.launch_failures.borrow_mut().clear();
        for s in sessions {
            match self.launch(s) {
                Ok(Some((pid, created))) => {
                    self.log(&format!("app restarted in session {s} (pid {pid})"));
                    self.launched.borrow_mut().push((pid, created));
                    started.push((pid, created));
                }
                Ok(None) => self.log(&format!(
                    "session {s}: the user is signed out; the app is not restarted"
                )),
                Err(e) => {
                    self.log(&format!("restarting the app in session {s}: {e}"));
                    self.launch_failures.borrow_mut().push(format!(
                        "the app could not be restarted in session {s}: {e}"
                    ));
                }
            }
        }
        started
    }

    fn verify(&self, package: &Path, want: &InstalledVersion) -> Result<(), String> {
        let store = Store::new(self.layout.store());
        let s = store.get(want.build).ok_or_else(|| {
            format!(
                "build {} is not in the store (or its metadata is missing)",
                want.build
            )
        })?;
        if !same_file(&s.package(), package) {
            return Err(format!(
                "{} is not the stored package of build {}",
                package.display(),
                want.build
            ));
        }
        if s.meta.version != want.version {
            return Err(format!(
                "the stored package is {}, not {}",
                s.meta.version, want.version
            ));
        }
        store.verify_integrity(&s)?;
        let m = store
            .stored_manifest(&s)
            .ok_or("the stored envelope is missing or unreadable")?;
        if m.build != s.meta.build
            || m.version != s.meta.version
            || m.sha256 != s.meta.sha256
            || m.size != s.meta.size
        {
            return Err("the stored envelope and metadata disagree".into());
        }
        Ok(())
    }

    fn install(&self, package: &Path, j: &Journal, step: &str) -> Result<(), String> {
        // Writes and deletion stay denied from the check until msiexec has read the package.
        let _hold = hold(package)?;
        self.verify(package, expected(package, j))?;
        if !self.sim() {
            let p = package.display().to_string();
            let moved = self.move_aside_in_use();
            let r = self.msiexec(&["/i", &p], step);
            if r.is_err() {
                self.put_back(&moved);
            } else {
                self.discard(&moved);
            }
            r?;
            self.restore_group();
            return Ok(());
        }
        let bytes = super::fsutil::read_bounded(package, 256 << 20).map_err(|e| e.to_string())?;
        let pkg = SimPackage::parse(&bytes)
            .ok_or("msiexec exit 1620 (the package is not a valid Windows Installer package)")?;
        let _ = j;
        if pkg.behaviour.install_exit != 0 {
            let c = pkg.behaviour.install_exit;
            return Err(format!("msiexec exit {c} ({}) [simulated]", msi_meaning(c)));
        }
        if let Some(cur) = sim::installed(&self.layout) {
            if pkg.build < cur.build && pkg.behaviour.refuse_downgrade {
                return Err("msiexec exit 1603 (a newer version of Thermo is installed: DowngradeErrorMessage) [simulated]".into());
            }
        }
        self.log(&format!(
            "simulated msiexec /i {} ({step})",
            package.display()
        ));
        sim_service_stop(&self.layout)?;
        // An app the service could not reach still runs from the install directory; the
        // simulated package moves it aside exactly like the real path does.
        let moved = self.move_aside_in_use();
        if let Err(e) = sim::write_product(&self.layout, &pkg) {
            self.put_back(&moved);
            return Err(e.to_string());
        }
        self.discard(&moved);
        // MSI ServiceControl Start="install": the (simulated) service starts with the new product.
        if let Err(e) = sim_service_start(&self.layout) {
            self.log(&format!("simulated service did not start: {e}"));
        }
        Ok(())
    }

    fn uninstall(&self, package: &Path, j: &Journal, step: &str) -> Result<(), String> {
        let _hold = hold(package)?;
        self.verify(package, expected(package, j))?;
        if self.sim() {
            boot_backstop(&self.layout).map_err(|e| {
                format!("the boot-time recovery could not be set up ({e}); the installed product is kept")
            })?;
            self.log(&format!("simulated msiexec /x ({step})"));
            sim_service_stop(&self.layout)?;
            let moved = self.move_aside_in_use();
            if let Err(e) = sim::remove_product(&self.layout) {
                self.put_back(&moved);
                return Err(e.to_string());
            }
            self.discard(&moved);
            return Ok(());
        }
        if !self.group_file().exists() {
            match crate::win::group::members() {
                Ok(m) => {
                    let _ = std::fs::create_dir_all(self.layout.runs());
                    let _ = super::fsutil::write_json(&self.group_file(), &m);
                }
                Err(e) => self.log(&format!("cannot save the Thermo Users members: {e}")),
            }
        }
        // From here until the reinstall no service exists: a crash or power loss is recovered at the
        // next boot by the protected entry point (review phase 3, finding 2) — so without that
        // backstop the product is not removed (round 2, finding 12).
        boot_backstop(&self.layout).map_err(|e| {
            format!(
                "the boot-time recovery could not be set up ({e}); the installed product is kept"
            )
        })?;
        let code = msi::property(package, "UpgradeCode")?;
        let products = msi::related(&code);
        if products.is_empty() {
            return Ok(());
        }
        let moved = self.move_aside_in_use();
        for p in products {
            if let Err(e) = self.msiexec(&["/x", &p, "THERMO_KEEP_GROUP=1"], step) {
                self.put_back(&moved);
                return Err(e);
            }
        }
        self.discard(&moved);
        Ok(())
    }

    fn start_service(&self, _j: &Journal) -> Result<(), String> {
        if self.sim() {
            return sim_service_start(&self.layout).map(|_| ());
        }
        let name = super::layout::SERVICE_NAME;
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match scm_query(name) {
                None => return Err(format!("{name} is not installed")),
                Some((s, _)) if s == SERVICE_RUNNING => return Ok(()),
                Some((1, _)) => scm_start(name)?,
                Some(_) => {}
            }
            if Instant::now() > end {
                return Err(format!("{name} did not reach running within 60 s"));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn health(&self, want: &InstalledVersion, keys: &[String], j: &Journal) -> Option<String> {
        if let Some(d) = self.health_delay {
            self.log(&format!("test: health check delayed {d} s"));
            std::thread::sleep(Duration::from_secs_f64(d));
        }
        let end = Instant::now() + Duration::from_secs(j.timeout.clamp(5, 600));
        let mut problem;
        let pid = loop {
            problem = match self.service_pid() {
                None => "the collector service is not running".to_string(),
                Some(pid) => match self.service_reports(want) {
                    Ok(()) => break pid,
                    Err(e) => e,
                },
            };
            if Instant::now() > end {
                return Some(format!("{problem} (after {} s)", j.timeout));
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        match super::client::read_keys(&self.layout.keys_file()) {
            Ok(k) if k == keys => {}
            Ok(_) => return Some("the installed update keys differ from the release's".into()),
            Err(e) => return Some(format!("the installed update keys cannot be read: {e}")),
        }
        std::thread::sleep(self.settle());
        if self.service_pid() != Some(pid) {
            return Some("the collector service did not stay up".into());
        }
        if let Err(e) = self.service_reports(want) {
            return Some(e);
        }
        if let Some(f) = self.launch_failures.borrow().first() {
            return Some(f.clone());
        }
        for (apid, created) in self.launched.borrow().iter() {
            if !alive(*apid, *created) {
                return Some(format!("the restarted app (pid {apid}) exited"));
            }
        }
        None
    }

    fn commit(&self, j: &Journal) -> Result<(), String> {
        let store = Store::new(self.layout.store());
        store.set_active(j.to.build).map_err(|e| e.to_string())?;
        store.prune(KEEP, &[j.from.build, j.to.build]);
        let _ = std::fs::remove_file(self.group_file());
        Ok(())
    }

    fn active_build(&self) -> Option<i64> {
        Store::new(self.layout.store()).active()
    }
}

#[cfg(test)]
mod tests {
    /// Opt-in, read-only (registry + SCM query of a real installation; nothing is changed):
    /// `THERMO_TEST_READ_INSTALLED=1`.
    #[test]
    fn reads_the_installed_build_and_service_state() {
        use super::super::txn::Effects as _;
        if std::env::var_os("THERMO_TEST_READ_INSTALLED").is_none() {
            return eprintln!("skipped: set THERMO_TEST_READ_INSTALLED=1");
        }
        let e = super::WinEffects::new(super::Layout::real(), "probe", None);
        let v = e.installed();
        let s = super::scm_state(super::super::layout::SERVICE_NAME);
        eprintln!(
            "installed {v:?}, ThermoCollector {s:?}, Windows Installer busy {}",
            e.installer_busy()
        );
        assert!(v.is_some() && s.is_some());
    }

    /// Opt-in (real MSI API, read-only): `THERMO_TEST_MSI=<a copy of a Thermo .msi>`.
    #[test]
    fn reads_the_upgrade_code_of_a_real_package() {
        let Some(p) = std::env::var_os("THERMO_TEST_MSI") else {
            return eprintln!("skipped: set THERMO_TEST_MSI");
        };
        let p = std::path::PathBuf::from(p);
        let code = super::msi::property(&p, "UpgradeCode").unwrap();
        assert!(code.starts_with('{') && code.len() == 38, "{code}");
        let version = super::msi::property(&p, "ProductVersion").unwrap();
        assert_eq!(version.split('.').count(), 3, "{version}");
        eprintln!(
            "UpgradeCode {code}, ProductVersion {version}, installed related: {:?}",
            super::msi::related(&code)
        );
        assert!(super::msi::property(&p, "NoSuchProperty").is_err());
    }
}

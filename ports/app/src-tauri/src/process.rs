//! The process table's right-click menu (Mac 0.16 `Sources/ThermoApp/ProcessMenu.swift`) and the
//! "signal" request (Mac 0.17) on Windows.
//!
//! * Every host: details, highlight, copy (the page builds those from the row).
//! * A process of this PC also: Bring to front (windowed apps), Open file location, End task, Force
//!   end, Suspend / Resume. Every action checks the PID and creation time again on the process handle
//!   (`thermo_sys::windows::control`), so a reused PID is never hit.
//! * A process of another user, or an elevated one, is offered the same actions through a UAC prompt
//!   only: `Thermo.exe --process-action <action> --pid <n> --birth <µs>` runs elevated, checks the
//!   creation time and the refused list again, acts and exits ([`elevated_helper`]). The
//!   ThermoCollector service (SYSTEM) is never used for it.
//! * Another host's processes: End task / Force end on <host> through the "signal" request, offered
//!   only when that host has the handler (`thermo_core::process_control::supported`).
//! * The asked side ([`remote_signal`]): off unless Settings → General → "Let my other computers quit
//!   my processes here" (`remoteProcessControl`), then `process_control::decide` (same creation time,
//!   not refused, owner SID = this app's user), then the action. Each request is logged in
//!   `thermo.log`; one that was carried out shows in the dashboard banner.
//!
//! Refused everywhere (`process_control::PROTECTED_WINDOWS` / `THERMO_WINDOWS`): processes Windows
//! needs and Thermo itself.

use crate::AppState;
use serde_json::{json, Value};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use thermo_core::process_control::{self as pc, Refusal};
use thermo_core::update_plan::HostPlatform;
use thermo_wire::{ProcessAction, SignalReply, SignalRequest, SignalState, Subscription};

/// Exit codes of the elevated helper (`--process-action`).
#[cfg_attr(not(windows), allow(dead_code))]
pub mod exit {
    pub const DONE: i32 = 0;
    pub const USAGE: i32 = 2;
    pub const GONE: i32 = 3;
    pub const REFUSED: i32 = 4;
    pub const NO_WINDOW: i32 = 5;
    pub const DENIED: i32 = 6;
    pub const FAILED: i32 = 7;
    /// The approving administrator's token has no SeDebugPrivilege (review round 1, finding 6).
    pub const NO_DEBUG_PRIVILEGE: i32 = 8;
    /// The process list or its name could not be read: nothing was done (review round 2, finding 10).
    pub const UNVERIFIED: i32 = 9;
}

/// The banner text when a process could not be verified (fail closed).
#[cfg_attr(not(windows), allow(dead_code))]
const UNVERIFIED_TEXT: &str =
    "Thermo could not verify this process (its name could not be read), so it did nothing";

/// How long the UAC prompt plus the helper may take.
#[cfg_attr(not(windows), allow(dead_code))]
const ELEVATED_TIMEOUT_MS: u32 = 180_000;

fn parse_birth(s: &str) -> u64 {
    s.trim().parse::<u64>().unwrap_or(0)
}

fn action(raw: &str) -> Option<ProcessAction> {
    ProcessAction::from_raw(raw)
}

/// The banner line of the main window (Mac `processNotice`, 8 s).
pub fn notice(app: &AppHandle, text: &str) {
    let _ = app.emit("process-notice", text.to_string());
}

/// What the right-click menu may offer for a row of the shown host (facts; `crate::procmenu`
/// turns them into entries).
pub async fn process_menu(
    app: AppHandle,
    pid: i64,
    birth: String,
    name: String,
    kind: Option<String>,
) -> Value {
    let state = app.state::<AppState>();
    let host = state.selected_host();
    let birth = parse_birth(&birth);
    let kind = kind.unwrap_or_else(|| "application".into());
    if host != "local" {
        let facts = state.remotes.facts(&host);
        let platform = HostPlatform::classify(facts.as_ref().and_then(|f| f.os.as_deref()));
        let supported = pc::supported(platform, facts.as_ref().and_then(|f| f.build));
        let refusal = pc::refusal(pid, birth, &kind, &name, -1, platform);
        return json!({
            "local": false, "host": facts.as_ref().map(|f| f.name.clone()).unwrap_or_default(),
            "platform": platform.raw(), "supported": supported,
            "refusal": refusal.map(Refusal::raw),
        });
    }
    local_menu(pid, birth, &name, &kind)
}

#[cfg(windows)]
fn local_menu(pid: i64, birth: u64, name: &str, kind: &str) -> Value {
    use thermo_sys::windows::control;
    let own = std::process::id() as i64;
    let w = HostPlatform::Windows;
    let row_refusal = pc::refusal(pid, birth, kind, name, own, w);
    if matches!(
        row_refusal,
        Some(Refusal::NotAProcess | Refusal::Unverified)
    ) {
        return json!({"local": true, "alive": true, "refusal": row_refusal.map(Refusal::raw)});
    }
    let Some(d) = (pid > 0 && pid <= u32::MAX as i64)
        .then(|| control::details(pid as u32, birth))
        .flatten()
    else {
        return json!({"local": true, "alive": false});
    };
    // The row's name and the process's own name both count: either may be the refused one.
    let refusal = pc::refusal(pid, birth, kind, &d.name, own, w).or(row_refusal);
    let own_sid = control::own_sid();
    let owned = d.sid.is_some() && d.sid == own_sid;
    let elevated = d.elevated == Some(true) && !control::own_elevated();
    json!({
        "local": true, "alive": true, "platform": "windows",
        "name": d.name, "path": d.path, "commandLine": d.command_line,
        "hasWindow": d.windows > 0, "suspended": d.suspended,
        "ownedByUs": owned, "elevated": elevated, "user": d.user,
        "refusal": refusal.map(Refusal::raw),
    })
}

#[cfg(not(windows))]
fn local_menu(_pid: i64, _birth: u64, _name: &str, _kind: &str) -> Value {
    // The simulator (macOS, Linux preview builds) has no real processes to act on.
    json!({"local": true, "unsupported": true})
}

/// "Show details…" of a process of this PC (facts; `crate::procmenu` labels them).
pub async fn process_details(pid: i64, birth: String) -> Value {
    details_json(pid, parse_birth(&birth))
}

#[cfg(windows)]
fn details_json(pid: i64, birth: u64) -> Value {
    use thermo_sys::windows::control;
    let Some(d) = (pid > 0 && pid <= u32::MAX as i64)
        .then(|| control::details(pid as u32, birth))
        .flatten()
    else {
        return json!({"alive": false});
    };
    json!({
        "alive": true, "pid": d.pid, "name": d.name, "parentPid": d.parent_pid,
        "parentName": d.parent_name, "user": d.user, "sid": d.sid, "elevated": d.elevated,
        "path": d.path, "commandLine": d.command_line, "started": d.started.to_string(),
        "threads": d.threads, "handles": d.handles, "cpuSeconds": d.cpu_seconds,
        "privateWorkingSet": d.private_working_set, "workingSet": d.working_set,
        "suspended": d.suspended, "windows": d.windows, "session": d.session,
    })
}

#[cfg(not(windows))]
fn details_json(_pid: i64, _birth: u64) -> Value {
    json!({"unsupported": true})
}

/// Result of an action as the page shows it: done, gone, noWindow, denied (offer UAC), refused,
/// cancelled (UAC answered No) or failed (+ message).
fn outcome(result: &str, message: Option<String>) -> Value {
    json!({"result": result, "message": message})
}

#[cfg(windows)]
fn op(a: ProcessAction) -> thermo_sys::windows::control::Op {
    use thermo_sys::windows::control::Op;
    match a {
        ProcessAction::Quit => Op::Close,
        ProcessAction::ForceQuit => Op::Terminate,
        ProcessAction::Suspend => Op::Suspend,
        ProcessAction::Resume => Op::Resume,
    }
}

/// The live list's verdict on `(pid, birth)` before anything is done (review round 2, finding 10):
/// an unreadable list or name is refused, never treated as permission.
#[cfg(windows)]
fn verified_now(pid: u32, birth: u64) -> pc::Verification {
    let entry = thermo_sys::windows::control::snapshot().map(|all| {
        all.into_iter().find(|p| p.pid == pid).map(|p| {
            (
                p.name,
                thermo_sys::ntinfo::filetime_to_unix_us(p.create_time),
            )
        })
    });
    verify_entry(entry.map_err(|_| ()), pid, birth)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn verify_entry(
    entry: Result<Option<(String, u64)>, ()>,
    pid: u32,
    birth: u64,
) -> pc::Verification {
    pc::verify(
        entry
            .as_ref()
            .map(|e| e.as_ref().map(|(n, b)| (n.as_str(), *b)))
            .map_err(|_| ()),
        pid as i64,
        birth,
        std::process::id() as i64,
        HostPlatform::Windows,
    )
}

/// The same name policy for the image name read on the action's own handle (`control::act`).
#[cfg_attr(not(windows), allow(dead_code))]
fn name_allowed(pid: u32, birth: u64) -> impl Fn(&str) -> bool {
    let own = std::process::id() as i64;
    move |name: &str| {
        pc::refusal(
            pid as i64,
            birth,
            "application",
            name,
            own,
            HostPlatform::Windows,
        )
        .is_none()
    }
}

/// End task, Force end, Suspend, Resume on a process of this PC, as this user.
pub async fn process_action(pid: i64, birth: String, name: String, action_raw: String) -> Value {
    let (birth, Some(a)) = (parse_birth(&birth), action(&action_raw)) else {
        return outcome("failed", Some("unknown action".into()));
    };
    let r = act_local(pid, birth, a);
    crate::log(&format!(
        "gui: process {} pid {pid} ({name}): {}",
        a.raw(),
        r["result"].as_str().unwrap_or("?")
    ));
    r
}

#[cfg(windows)]
fn act_local(pid: i64, birth: u64, a: ProcessAction) -> Value {
    use thermo_sys::windows::control::{self, Failure};
    if !(2..=u32::MAX as i64).contains(&pid) || birth == 0 || birth >> 63 != 0 {
        return outcome("refused", None);
    }
    match verified_now(pid as u32, birth) {
        pc::Verification::Allowed => {}
        pc::Verification::Gone => return outcome("gone", None),
        pc::Verification::Refused(_) => return outcome("refused", None),
        pc::Verification::Unreadable => return outcome("failed", Some(UNVERIFIED_TEXT.into())),
    }
    match control::act(pid as u32, birth, op(a), &name_allowed(pid as u32, birth)) {
        Ok(_) => outcome("done", None),
        Err(Failure::Gone) => outcome("gone", None),
        Err(Failure::NoWindow) => outcome("noWindow", None),
        Err(Failure::Critical | Failure::Refused) => outcome("refused", None),
        Err(Failure::Unverified) => outcome("failed", Some(UNVERIFIED_TEXT.into())),
        Err(Failure::Denied) => outcome("denied", None),
        Err(Failure::Other(m)) => outcome("failed", Some(m)),
    }
}

#[cfg(not(windows))]
fn act_local(_pid: i64, _birth: u64, _a: ProcessAction) -> Value {
    outcome("failed", Some("not supported on this system".into()))
}

/// The same action through the UAC prompt (a process of another user, or an elevated one).
pub async fn process_action_elevated(
    pid: i64,
    birth: String,
    name: String,
    action_raw: String,
) -> Value {
    let (birth, Some(a)) = (parse_birth(&birth), action(&action_raw)) else {
        return outcome("failed", Some("unknown action".into()));
    };
    let r = tauri::async_runtime::spawn_blocking(move || act_elevated(pid, birth, a))
        .await
        .unwrap_or_else(|e| outcome("failed", Some(e.to_string())));
    crate::log(&format!(
        "gui: process {} as administrator pid {pid} ({name}): {}",
        a.raw(),
        r["result"].as_str().unwrap_or("?")
    ));
    r
}

/// The executable a UAC prompt may start, or why none may (review round 1, finding 1; round 2,
/// finding 7): only `<ProgramFilesDir>\Thermo\Thermo.exe`, both locations read from HKLM keys that
/// are themselves verified admin-only, only when it is the copy that runs, and only while every
/// object from the drive root down to the executable is **held open** without delete sharing after
/// passing its rule (`thermo_core::trust::launch_chain`, `acl::pin_chain`): ancestors may give nobody
/// else a right that renames or replaces an entry, Program Files, the install directory and the
/// executable may be written by SYSTEM, Administrators and TrustedInstaller only, and none is a link.
/// The returned handles must live until the elevated process has been created.
#[cfg(windows)]
fn elevation_exe() -> Result<
    (
        std::path::PathBuf,
        std::path::PathBuf,
        Vec<thermo_service::update::acl::Handle>,
    ),
    String,
> {
    use pc::ElevationRefusal;
    use std::path::PathBuf;
    use thermo_service::update::acl;
    let running = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("cannot find Thermo.exe: {e}"))?;
    let (install, program_files) = acl::trusted_install_locations()
        .map_err(|e| format!("administrator actions need a protected Thermo installation: {e}"))?;
    let exe = pc::elevation_target(
        &running.to_string_lossy(),
        Some(&install),
        Some(&program_files),
    )
    .map_err(|r| match r {
        ElevationRefusal::NotInstalled | ElevationRefusal::NotInProgramFiles => {
            "administrator actions need Thermo installed in Program Files".to_string()
        }
        ElevationRefusal::NotTheInstalledCopy => {
            "administrator actions are only offered by the installed Thermo, not by a development or copied build".to_string()
        }
    })?;
    let chain = thermo_core::trust::launch_chain(&exe, &program_files)?;
    let pins = acl::pin_chain(&chain)
        .map_err(|e| format!("the installed Thermo is not protected: {e}"))?;
    let exe = PathBuf::from(exe);
    let dir = exe
        .parent()
        .map(PathBuf::from)
        .ok_or("no install directory")?;
    Ok((exe, dir, pins))
}

#[cfg(windows)]
fn act_elevated(pid: i64, birth: u64, a: ProcessAction) -> Value {
    use thermo_sys::windows::control::{self, Elevated};
    if !(2..=u32::MAX as i64).contains(&pid) || birth == 0 || birth >> 63 != 0 {
        return outcome("refused", None);
    }
    // `_pins` keeps the whole checked chain open (no rename, no replacement) through the launch.
    let (exe, dir, _pins) = match elevation_exe() {
        Ok(x) => x,
        Err(m) => return outcome("failed", Some(m)),
    };
    // Only numbers and a fixed word reach the command line.
    let params = format!("--process-action {} --pid {pid} --birth {birth}", a.raw());
    match control::run_elevated(&exe, &dir, &params, ELEVATED_TIMEOUT_MS) {
        Elevated::Cancelled => outcome("cancelled", None),
        Elevated::Failed(m) => outcome("failed", Some(m)),
        Elevated::Exit(code) => helper_outcome(code as i32),
    }
}

/// What the page shows for the elevated helper's exit code.
#[cfg_attr(not(windows), allow(dead_code))]
fn helper_outcome(code: i32) -> Value {
    match code {
        exit::DONE => outcome("done", None),
        exit::GONE => outcome("gone", None),
        exit::REFUSED => outcome("refused", None),
        exit::NO_WINDOW => outcome("noWindow", None),
        exit::DENIED => outcome(
            "failed",
            Some("Windows refuses it even with administrator rights and the debug privilege (a protected process, or its access rules)".into()),
        ),
        exit::UNVERIFIED => outcome("failed", Some(UNVERIFIED_TEXT.into())),
        exit::NO_DEBUG_PRIVILEGE => outcome(
            "failed",
            Some("the approving administrator may not debug programs (SeDebugPrivilege is not granted by policy), which another user's process needs".into()),
        ),
        other => outcome("failed", Some(format!("exit {other}"))),
    }
}

#[cfg(not(windows))]
fn act_elevated(_pid: i64, _birth: u64, _a: ProcessAction) -> Value {
    outcome("failed", Some("not supported on this system".into()))
}

/// `Thermo.exe --process-action <quit|forceQuit|suspend|resume> --pid <n> --birth <µs>`: run by
/// [`process_action_elevated`] through UAC, before Tauri starts (`preflight`). It touches nothing but
/// that one process: no settings, no window, no lock. None = not this mode.
pub fn elevated_helper(args: &[String]) -> Option<i32> {
    let i = args.iter().position(|a| a == "--process-action")?;
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|j| args.get(j + 1))
            .cloned()
    };
    let a = args.get(i + 1).and_then(|s| action(s));
    let pid = value("--pid").and_then(|p| p.parse::<u32>().ok());
    let birth = value("--birth").and_then(|b| b.parse::<u64>().ok());
    let (Some(a), Some(pid), Some(birth)) = (a, pid, birth) else {
        return Some(exit::USAGE);
    };
    if pid <= 1 || birth == 0 || birth >> 63 != 0 || args.len() != 7 {
        return Some(exit::USAGE);
    }
    Some(helper_act(pid, birth, a))
}

/// Outcome of the OS action as the helper flow sees it (OS-neutral, so the flow is tested on every
/// system with fake operations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Act {
    Done,
    Gone,
    NoWindow,
    /// Critical, or refused by the name policy on the action's handle.
    Refused,
    /// The name could not be read on the action's handle.
    Unverified,
    Denied,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum DebugPrivilege {
    Enabled,
    /// The token does not hold it (policy).
    NotHeld,
    /// The privilege API failed.
    Failed,
}

/// What the elevated helper does to the system, in the order [`helper_flow`] calls it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) trait HelperOps {
    fn alive(&self, pid: u32, birth: u64) -> bool;
    /// The live list's entry for `pid`: `(name, birth)`; `Err` = the list could not be read.
    fn entry(&self, pid: u32) -> Result<Option<(String, u64)>, ()>;
    fn enable_debug(&self) -> DebugPrivilege;
    fn act(&self, pid: u32, birth: u64, a: ProcessAction) -> Act;
}

/// The elevated helper: alive → verified by name (fail closed) → only then the debug privilege →
/// the action, which checks name and criticality again on its own handle (review round 2,
/// finding 10; round 1, finding 6).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn helper_flow(ops: &dyn HelperOps, pid: u32, birth: u64, a: ProcessAction) -> i32 {
    if !ops.alive(pid, birth) {
        return exit::GONE;
    }
    match verify_entry(ops.entry(pid), pid, birth) {
        pc::Verification::Allowed => {}
        pc::Verification::Gone => return exit::GONE,
        pc::Verification::Refused(_) => return exit::REFUSED,
        pc::Verification::Unreadable => return exit::UNVERIFIED,
    }
    let privilege = ops.enable_debug();
    match ops.act(pid, birth, a) {
        Act::Done => exit::DONE,
        Act::Gone => exit::GONE,
        Act::NoWindow => exit::NO_WINDOW,
        Act::Refused => exit::REFUSED,
        Act::Unverified => exit::UNVERIFIED,
        Act::Denied => match privilege {
            DebugPrivilege::Enabled => exit::DENIED,
            DebugPrivilege::NotHeld => exit::NO_DEBUG_PRIVILEGE,
            // A failed privilege call is not a policy answer (round 2 note): plain failure.
            DebugPrivilege::Failed => exit::FAILED,
        },
        Act::Other => exit::FAILED,
    }
}

#[cfg(windows)]
struct WindowsHelper;

#[cfg(windows)]
impl HelperOps for WindowsHelper {
    fn alive(&self, pid: u32, birth: u64) -> bool {
        thermo_sys::windows::control::alive(pid, birth)
    }
    fn entry(&self, pid: u32) -> Result<Option<(String, u64)>, ()> {
        thermo_sys::windows::control::snapshot()
            .map(|all| {
                all.into_iter().find(|p| p.pid == pid).map(|p| {
                    (
                        p.name,
                        thermo_sys::ntinfo::filetime_to_unix_us(p.create_time),
                    )
                })
            })
            .map_err(|_| ())
    }
    fn enable_debug(&self) -> DebugPrivilege {
        use thermo_sys::windows::control::Privilege;
        match thermo_sys::windows::control::enable_debug_privilege() {
            Privilege::Enabled => DebugPrivilege::Enabled,
            Privilege::NotHeld => DebugPrivilege::NotHeld,
            Privilege::Failed(_) => DebugPrivilege::Failed,
        }
    }
    fn act(&self, pid: u32, birth: u64, a: ProcessAction) -> Act {
        use thermo_sys::windows::control::{self, Failure};
        match control::act(pid, birth, op(a), &name_allowed(pid, birth)) {
            Ok(_) => Act::Done,
            Err(Failure::Gone) => Act::Gone,
            Err(Failure::NoWindow) => Act::NoWindow,
            Err(Failure::Critical | Failure::Refused) => Act::Refused,
            Err(Failure::Unverified) => Act::Unverified,
            Err(Failure::Denied) => Act::Denied,
            Err(Failure::Other(_)) => Act::Other,
        }
    }
}

#[cfg(windows)]
fn helper_act(pid: u32, birth: u64, a: ProcessAction) -> i32 {
    helper_flow(&WindowsHelper, pid, birth, a)
}

#[cfg(not(windows))]
fn helper_act(_pid: u32, _birth: u64, _a: ProcessAction) -> i32 {
    exit::FAILED
}

/// Whether the process still runs (End task's "still running after 4 s" note).
pub async fn process_alive(pid: i64, birth: String) -> bool {
    alive(pid, parse_birth(&birth))
}

#[cfg(windows)]
fn alive(pid: i64, birth: u64) -> bool {
    (1..=u32::MAX as i64).contains(&pid) && thermo_sys::windows::control::alive(pid as u32, birth)
}

#[cfg(not(windows))]
fn alive(_pid: i64, _birth: u64) -> bool {
    false
}

/// "Bring to front" / "Open file location".
pub async fn process_front(pid: i64, birth: String) -> Value {
    front(pid, parse_birth(&birth))
}

#[cfg(windows)]
fn front(pid: i64, birth: u64) -> Value {
    use thermo_sys::windows::control::{self, Failure};
    if !(2..=u32::MAX as i64).contains(&pid) {
        return outcome("refused", None);
    }
    match control::bring_to_front(pid as u32, birth) {
        Ok(()) => outcome("done", None),
        Err(Failure::Gone) => outcome("gone", None),
        Err(Failure::NoWindow) => outcome("noWindow", None),
        Err(Failure::Critical | Failure::Refused | Failure::Unverified) => outcome("refused", None),
        Err(Failure::Denied) => outcome("denied", None),
        Err(Failure::Other(m)) => outcome("failed", Some(m)),
    }
}

#[cfg(not(windows))]
fn front(_pid: i64, _birth: u64) -> Value {
    outcome("failed", Some("not supported on this system".into()))
}

pub async fn process_reveal(pid: i64, birth: String) -> Value {
    reveal(pid, parse_birth(&birth))
}

#[cfg(windows)]
fn reveal(pid: i64, birth: u64) -> Value {
    use thermo_sys::windows::control;
    let path = (2..=u32::MAX as i64)
        .contains(&pid)
        .then(|| control::details(pid as u32, birth))
        .flatten()
        .and_then(|d| d.path);
    match path {
        None => outcome("gone", None),
        Some(p) => match control::reveal(&p) {
            Ok(()) => outcome("done", None),
            Err(m) => outcome("failed", Some(m)),
        },
    }
}

#[cfg(not(windows))]
fn reveal(_pid: i64, _birth: u64) -> Value {
    outcome("failed", Some("not supported on this system".into()))
}

/// The CPU card's PawnIO hint: opens https://pawnio.eu in the default browser (only that address).
#[tauri::command]
pub async fn open_pawnio() -> bool {
    open_url(thermo_sys::pawnio_proto::PAWNIO_URL)
}

#[cfg(windows)]
fn open_url(url: &str) -> bool {
    thermo_sys::windows::control::open_url(url).is_ok()
}

#[cfg(not(windows))]
fn open_url(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener).arg(url).spawn().is_ok()
}

/// "End task on <host>…" / "Force end on <host>…": asks that host; the reply as a banner line.
pub async fn remote_process_action(
    app: AppHandle,
    host: String,
    pid: i64,
    birth: String,
    name: String,
    action_raw: String,
) -> Value {
    let state = app.state::<AppState>();
    let en = state.en();
    let birth = parse_birth(&birth);
    let process = format!("{name} (PID {pid})");
    let facts = state.remotes.facts(&host);
    let host_name = facts
        .as_ref()
        .map(|f| f.name.clone())
        .unwrap_or_else(|| "?".into());
    let platform = HostPlatform::classify(facts.as_ref().and_then(|f| f.os.as_deref()));
    let Some(a) = action(&action_raw).filter(|a| a.remote()) else {
        return json!({"text": "?"});
    };
    let summary =
        |reply: Option<&SignalReply>| pc::summary(reply, a, &host_name, &process, platform, en);
    // Asked only when that host answers "signal": an older Thermo drops the connection on it.
    let requester = state.remotes.requester(&host);
    let (Some(requester), true) = (
        requester,
        pc::supported(platform, facts.as_ref().and_then(|f| f.build)),
    ) else {
        return json!({"text": summary(None), "state": null});
    };
    let mut r = Subscription::of("signal");
    r.cadence_ms = 0;
    r.signal = Some(SignalRequest::new(pid, birth, a));
    let fut = async move { requester.request(r, Duration::from_secs(10)).await };
    let m = state.rt.spawn(fut).await.ok().flatten();
    let reply = m.as_ref().and_then(|m| {
        m.signal
            .clone()
            .or_else(|| (m.kind == "busy").then(|| SignalReply::of(SignalState::Busy)))
    });
    crate::log(&format!(
        "gui: asked {host_name} to {} pid {pid} ({name}): {}",
        a.raw(),
        reply.as_ref().map_or("no answer", |r| r.state.as_str())
    ));
    json!({"text": summary(reply.as_ref()), "state": reply.map(|r| r.state)})
}

/// The asked side of "signal" (called on the share server's blocking pool).
pub fn remote_signal(app: &AppHandle, r: &SignalRequest) -> SignalReply {
    let state = app.state::<AppState>();
    let (allowed, en) = state
        .settings
        .lock()
        .map(|s| (s.remote_process_control, s.en()))
        .unwrap_or((false, false));
    let (reply, name) = answer(r, allowed);
    let who = format!("{} (PID {})", name.as_deref().unwrap_or("?"), r.pid);
    crate::log(&format!(
        "gui: another computer asked to {} pid {} ({}): {}",
        r.action,
        r.pid,
        name.as_deref().unwrap_or("?"),
        reply.state
    ));
    if reply.known() == Some(SignalState::Sent) {
        let force = r.known_action() == Some(ProcessAction::ForceQuit);
        let text = match (force, en) {
            (true, true) => format!("Another computer force quit {who}."),
            (true, false) => format!("Jiný počítač ukončil {who}."),
            (false, true) => format!("Another computer asked {who} to quit."),
            (false, false) => format!("Jiný počítač požádal {who} o ukončení."),
        };
        notice(app, &text);
    }
    reply
}

/// The decision and the action; also the name for the log. Checked in `decide`'s order, so with
/// the setting off nothing about the process is looked up.
#[cfg(windows)]
fn answer(r: &SignalRequest, allowed: bool) -> (SignalReply, Option<String>) {
    use thermo_sys::ntinfo::filetime_to_unix_us;
    use thermo_sys::windows::control::{self, Failure, Op};
    if !allowed {
        return (SignalReply::of(SignalState::Disabled), None);
    }
    let pid = r.pid.clamp(0, u32::MAX as i64) as u32;
    let entry = control::entry(pid);
    // SID and integrity from the target's own token on a verified handle: an elevated target is
    // refused even when this app runs elevated (review round 1, finding 2).
    let owner = control::owner(pid, r.birth);
    let target = pc::Target {
        start: entry.as_ref().map(|p| filetime_to_unix_us(p.create_time)),
        owner: owner.as_ref().map(|o| o.sid.clone()),
        name: entry.as_ref().map(|p| p.name.clone()),
        elevated: owner.as_ref().and_then(control::Owner::elevated),
    };
    let name = target.name.clone();
    let own = control::own_sid().unwrap_or_default();
    if let Some(state) = pc::decide(
        r,
        allowed,
        std::process::id() as i64,
        &own,
        &target,
        HostPlatform::Windows,
    ) {
        return (SignalReply::of(state), name);
    }
    let op = if r.known_action() == Some(ProcessAction::ForceQuit) {
        Op::Terminate
    } else {
        Op::Close
    };
    let reply = match control::act(pid, r.birth, op, &name_allowed(pid, r.birth)) {
        Ok(_) => SignalReply::new(SignalState::Sent, name.clone(), None),
        Err(Failure::Gone) => SignalReply::of(SignalState::Gone),
        Err(Failure::Critical | Failure::Refused | Failure::Unverified) => {
            SignalReply::of(SignalState::Refused)
        }
        Err(Failure::NoWindow) => SignalReply::new(
            SignalState::NoWindow,
            name.clone(),
            Some(pc::no_window_message(name.as_deref().unwrap_or("?"), r.pid)),
        ),
        // `decide` already refused elevated targets; a refusal here (e.g. an exit race) is still
        // never turned into an elevation path.
        Err(Failure::Denied) => SignalReply::new(
            SignalState::Failed,
            name.clone(),
            Some("Windows refused: it runs as administrator there".into()),
        ),
        Err(Failure::Other(m)) => SignalReply::new(SignalState::Failed, name.clone(), Some(m)),
    };
    (reply, name)
}

#[cfg(not(windows))]
fn answer(_r: &SignalRequest, allowed: bool) -> (SignalReply, Option<String>) {
    // No process control in the simulator builds.
    if !allowed {
        return (SignalReply::of(SignalState::Disabled), None);
    }
    (
        SignalReply::new(
            SignalState::Failed,
            None,
            Some("not supported on this system".into()),
        ),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        std::iter::once("Thermo.exe")
            .chain(v.iter().copied())
            .map(String::from)
            .collect()
    }

    /// The elevated helper takes exactly a known action, a PID and a start time, nothing else.
    #[test]
    fn elevated_helper_command_line() {
        assert_eq!(elevated_helper(&args(&["--background"])), None);
        for bad in [
            &[
                "--process-action",
                "kill",
                "--pid",
                "4242",
                "--birth",
                "1763000000123456",
            ][..],
            &[
                "--process-action",
                "quit",
                "--pid",
                "x",
                "--birth",
                "1763000000123456",
            ],
            &[
                "--process-action",
                "quit",
                "--pid",
                "1",
                "--birth",
                "1763000000123456",
            ],
            &["--process-action", "quit", "--pid", "4242", "--birth", "0"],
            &["--process-action", "quit", "--pid", "4242"],
            &[
                "--process-action",
                "quit",
                "--pid",
                "4242",
                "--birth",
                "9223372036854775809",
            ],
            &[
                "--process-action",
                "quit",
                "--pid",
                "4242",
                "--birth",
                "1763000000123456",
                "--x",
            ],
        ] {
            assert_eq!(elevated_helper(&args(bad)), Some(exit::USAGE), "{bad:?}");
        }
    }

    /// Review round 1, finding 6: the elevated helper's outcomes say what happened — a missing
    /// debug privilege (policy) is not reported as a protected process, and neither is a refusal
    /// with the privilege held reported as something the user could fix with another approval.
    #[test]
    fn elevated_helper_outcomes_are_distinct() {
        let msg = |code| {
            helper_outcome(code)["message"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        let no_debug = msg(exit::NO_DEBUG_PRIVILEGE);
        let denied = msg(exit::DENIED);
        assert!(no_debug.contains("SeDebugPrivilege"), "{no_debug}");
        assert!(!no_debug.contains("protected"), "{no_debug}");
        assert!(denied.contains("protected"), "{denied}");
        assert_ne!(no_debug, denied);
        assert_eq!(helper_outcome(exit::REFUSED)["result"], "refused");
        assert_eq!(helper_outcome(exit::GONE)["result"], "gone");
    }

    /// Fault injection for the elevated helper's control flow (review round 2, finding 10).
    struct Fake {
        alive: bool,
        entry: Result<Option<(String, u64)>, ()>,
        privilege: DebugPrivilege,
        act: Act,
        calls: std::sync::Mutex<Vec<&'static str>>,
    }
    impl HelperOps for Fake {
        fn alive(&self, _: u32, _: u64) -> bool {
            self.calls.lock().unwrap().push("alive");
            self.alive
        }
        fn entry(&self, _: u32) -> Result<Option<(String, u64)>, ()> {
            self.calls.lock().unwrap().push("entry");
            self.entry.clone()
        }
        fn enable_debug(&self) -> DebugPrivilege {
            self.calls.lock().unwrap().push("debug");
            self.privilege
        }
        fn act(&self, _: u32, _: u64, _: ProcessAction) -> Act {
            self.calls.lock().unwrap().push("act");
            self.act
        }
    }
    const B: u64 = 1_763_000_000_123_456;
    fn fake(entry: Result<Option<(&str, u64)>, ()>) -> Fake {
        Fake {
            alive: true,
            entry: entry.map(|e| e.map(|(n, b)| (n.to_string(), b))),
            privilege: DebugPrivilege::Enabled,
            act: Act::Done,
            calls: Default::default(),
        }
    }
    fn run(f: &Fake) -> (i32, Vec<&'static str>) {
        let code = helper_flow(f, 4242, B, ProcessAction::ForceQuit);
        (code, f.calls.lock().unwrap().clone())
    }

    /// Review round 2, finding 10: a process list or name that cannot be read after the liveness
    /// check refuses before the debug privilege is enabled and before any action; an updater runner
    /// and a protected name are refused the same way; an ordinary process goes ahead.
    #[test]
    fn the_helper_fails_closed_before_any_privilege() {
        for (entry, want) in [
            (Err(()), exit::UNVERIFIED),
            (Ok(Some(("", B))), exit::UNVERIFIED),
            (Ok(Some(("thermo-update-runner-r1.exe", B))), exit::REFUSED),
            (Ok(Some(("csrss.exe", B))), exit::REFUSED),
            (Ok(None), exit::GONE),
        ] {
            let f = fake(entry);
            let (code, calls) = run(&f);
            assert_eq!(code, want, "{entry:?}");
            assert!(
                !calls.contains(&"debug") && !calls.contains(&"act"),
                "{entry:?}: {calls:?}"
            );
        }
        let f = fake(Ok(Some(("notepad.exe", B))));
        assert_eq!(
            run(&f),
            (exit::DONE, vec!["alive", "entry", "debug", "act"])
        );
        // Gone before anything else.
        let mut gone = fake(Ok(Some(("notepad.exe", B))));
        gone.alive = false;
        assert_eq!(run(&gone), (exit::GONE, vec!["alive"]));
        // The handle-side name policy refused at the action, or could not read the name there.
        let mut refused = fake(Ok(Some(("notepad.exe", B))));
        refused.act = Act::Refused;
        assert_eq!(run(&refused).0, exit::REFUSED);
        let mut unverified = fake(Ok(Some(("notepad.exe", B))));
        unverified.act = Act::Unverified;
        assert_eq!(run(&unverified).0, exit::UNVERIFIED);
    }

    /// Review round 2, note to finding 6: only a token that lacks the privilege is "may not debug";
    /// a failed privilege API call followed by a refusal is a plain failure (7).
    #[test]
    fn denied_is_diagnosed_by_the_privilege_result() {
        for (p, want) in [
            (DebugPrivilege::Enabled, exit::DENIED),
            (DebugPrivilege::NotHeld, exit::NO_DEBUG_PRIVILEGE),
            (DebugPrivilege::Failed, exit::FAILED),
        ] {
            let mut f = fake(Ok(Some(("notepad.exe", B))));
            f.privilege = p;
            f.act = Act::Denied;
            assert_eq!(run(&f).0, want, "{p:?}");
        }
    }

    #[test]
    fn birth_strings() {
        assert_eq!(parse_birth("1763000000123456"), 1_763_000_000_123_456);
        assert_eq!(parse_birth(" 12 "), 12);
        assert_eq!(parse_birth("-1"), 0);
        assert_eq!(parse_birth(""), 0);
    }

    /// With the setting off the asked PC answers `disabled` and looks at nothing.
    #[test]
    fn disabled_says_nothing() {
        let r = SignalRequest::new(4242, 1_763_000_000_123_456, ProcessAction::ForceQuit);
        let (reply, name) = answer(&r, false);
        assert_eq!(reply.known(), Some(SignalState::Disabled));
        assert!(reply.name.is_none() && reply.message.is_none() && name.is_none());
    }
}

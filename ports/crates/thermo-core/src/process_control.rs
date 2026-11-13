//! The process menu's rules (Mac 0.16 `ProcessControl.swift`) and the "signal" request (Mac 0.17
//! `RemoteProcessControl.swift`), for every platform the port runs on.
//!
//! * [`refusal`]: which rows the menu never offers quit / force quit / suspend / resume for;
//! * [`decide`]: what the **asked** host answers before it touches anything (off by default, same
//!   start time, protected, same user, not elevated — in that order, so a host that has it off says
//!   nothing about its processes);
//! * [`supported`]: which hosts are asked at all (an older Thermo drops the connection on the
//!   unknown request type);
//! * [`Throttle`]: at most 5 requests per 10 s on the asked host;
//! * [`summary`]: the asking host's banner line.
//!
//! Windows protected list (decision of the port, Reports/ports/phase4-windows-parity.md): processes
//! whose end crashes, logs off or blanks the session — `System`, `Idle` (`System Idle Process`),
//! `Registry`, `Secure System`, `Memory Compression`, `smss.exe`, `csrss.exe`, `wininit.exe`,
//! `winlogon.exe`, `services.exe`, `lsass.exe`, `LsaIso.exe`, `dwm.exe`, `fontdrvhost.exe` — and
//! Thermo itself: the app (`Thermo.exe`, `thermo-app.exe` in a dev build, also the `thermo.exe` CLI,
//! same name), the `ThermoCollector` service (`thermo-service.exe`) and the updater's copies of it
//! (`thermo-update-recover.exe`, `thermo-update-runner-<run id>.exe`). Names compare without case and
//! with or without `.exe`, as Windows does.

use crate::update_plan::HostPlatform;
use thermo_wire::{ProcessAction, SignalReply, SignalRequest, SignalState};

/// Settings key (Settings → General, off by default), the same name as the Mac's defaults key.
pub const SETTINGS_KEY: &str = "remoteProcessControl";

/// First Mac build that answers "signal" (0.17.0).
pub const MINIMUM_BUILD_MAC: i64 = 119;
/// First build of Thermo for Windows that answers "signal": the first release after all platforms
/// share one build numbering (0.17.1 = 120 does not have it). Thermo for Linux has no handler yet.
pub const MINIMUM_PORT_BUILD: i64 = 121;

/// Whether a host may be asked: a Mac from build 119, Windows from [`MINIMUM_PORT_BUILD`], nothing
/// else (Swift `RemoteProcessControl.supported`).
pub fn supported(platform: HostPlatform, build: Option<i64>) -> bool {
    let build = build.unwrap_or(0);
    match platform {
        HostPlatform::Mac => build >= MINIMUM_BUILD_MAC,
        HostPlatform::Windows => build >= MINIMUM_PORT_BUILD,
        _ => false,
    }
}

/// Mac `ProcessControl.protectedNames`.
pub const PROTECTED_MAC: [&str; 4] = ["kernel_task", "launchd", "WindowServer", "loginwindow"];
/// See the module documentation.
pub const PROTECTED_WINDOWS: [&str; 16] = [
    "System",
    "Idle",
    "System Idle Process",
    "Registry",
    "Secure System",
    "Memory Compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "LsaIso.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "LogonUI.exe",
];
/// Thermo's own processes on Windows (refused like the Mac refuses Thermo itself), and the updater's
/// protected recovery entry point (a copy of `thermo-service.exe`, `update::layout::RECOVER_EXE`).
pub const THERMO_WINDOWS: [&str; 4] = [
    "Thermo.exe",
    "thermo-app.exe",
    "thermo-service.exe",
    "thermo-update-recover.exe",
];
/// The updater's per-transaction runner copies: `thermo-update-runner-<run id>.exe`
/// (`update::service::spawn_runner`), run id = 1–64 ASCII letters, digits or `-`
/// (`update::fsutil::valid_run_id`). Matched exactly, never as a substring.
pub const RUNNER_PREFIX: &str = "thermo-update-runner-";

fn is_runner(windows_name: &str) -> bool {
    windows_name.strip_prefix(RUNNER_PREFIX).is_some_and(|id| {
        (1..=64).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    })
}

fn windows_name(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

/// Whether `name` is one of the platform's protected processes.
pub fn is_protected(platform: HostPlatform, name: &str) -> bool {
    match platform {
        HostPlatform::Mac => PROTECTED_MAC.contains(&name),
        HostPlatform::Windows => {
            let n = windows_name(name);
            PROTECTED_WINDOWS.iter().any(|p| windows_name(p) == n)
        }
        _ => false,
    }
}

/// Whether `name` is a Thermo process on Windows (the app, the service, the updater's runner and
/// recovery copies).
pub fn is_thermo(platform: HostPlatform, name: &str) -> bool {
    platform == HostPlatform::Windows && {
        let n = windows_name(name);
        THERMO_WINDOWS.iter().any(|p| windows_name(p) == n) || is_runner(&n)
    }
}

/// Why a UAC prompt is not offered for the elevated helper (review round 1, finding 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationRefusal {
    /// No `HKLM\SOFTWARE\Thermo\InstallDir` or Program Files location.
    NotInstalled,
    /// The registered install directory is not `<Program Files>\Thermo`.
    NotInProgramFiles,
    /// The running Thermo is not the installed copy (a development, portable or copied build).
    NotTheInstalledCopy,
}

/// Lowercase, `/` → `\`, without the `\\?\` prefix or trailing separators; nothing is resolved, so
/// a `..` never matches.
fn windows_path(p: &str) -> String {
    let s = p.trim().replace('/', "\\").to_lowercase();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches('\\').to_string()
}

/// The executable a UAC prompt may start for the one-action elevated helper: only the installed
/// `<Program Files>\Thermo\Thermo.exe`, and only when it is the copy that runs (`running_exe`,
/// canonical). `install_dir` (`HKLM\SOFTWARE\Thermo\InstallDir`) and `program_files`
/// (`HKLM\…\CurrentVersion\ProgramFilesDir`) come from keys only administrators can write; the
/// caller still checks the files' ACLs before it launches the returned path.
pub fn elevation_target(
    running_exe: &str,
    install_dir: Option<&str>,
    program_files: Option<&str>,
) -> Result<String, ElevationRefusal> {
    let (Some(dir), Some(pf)) = (install_dir, program_files) else {
        return Err(ElevationRefusal::NotInstalled);
    };
    let (dir_n, pf_n) = (windows_path(dir), windows_path(pf));
    if pf_n.len() < 3 || dir_n != format!("{pf_n}\\thermo") {
        return Err(ElevationRefusal::NotInProgramFiles);
    }
    if windows_path(running_exe) != format!("{dir_n}\\thermo.exe") {
        return Err(ElevationRefusal::NotTheInstalledCopy);
    }
    Ok(format!(
        "{}\\Thermo.exe",
        dir.trim().trim_end_matches(['\\', '/'])
    ))
}

/// Swift `ProcessControl.Refusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a real process: idle time, the kernel's own work, "other processes" and similar rows.
    NotAProcess,
    /// One the operating system needs ([`is_protected`]).
    Protected,
    /// Thermo itself.
    Thermo,
    /// The row has no reliable start time, so a reused PID could not be told apart.
    Unverified,
}

impl Refusal {
    pub fn raw(self) -> &'static str {
        match self {
            Refusal::NotAProcess => "notAProcess",
            Refusal::Protected => "protected",
            Refusal::Thermo => "thermo",
            Refusal::Unverified => "unverified",
        }
    }
}

/// None = the menu may offer quit, force quit, suspend and resume for this row. `birth` is the start
/// time in µs since 1970 the row was recorded with (bit 63 set = unknown). `platform` is the platform
/// of the host the process runs on; `own_pid` this app's PID there (-1 for another host).
pub fn refusal(
    pid: i64,
    birth: u64,
    kind: &str,
    name: &str,
    own_pid: i64,
    platform: HostPlatform,
) -> Option<Refusal> {
    if kind != "application" || pid <= 1 {
        return Some(Refusal::NotAProcess);
    }
    if pid == own_pid || is_thermo(platform, name) {
        return Some(Refusal::Thermo);
    }
    if is_protected(platform, name) {
        return Some(Refusal::Protected);
    }
    if birth == 0 || birth >> 63 != 0 {
        return Some(Refusal::Unverified);
    }
    None
}

/// What the live process list says about a PID before anything is done to it (review round 2,
/// finding 10): an unreadable list or name is **not** permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    Allowed,
    Refused(Refusal),
    /// No process with this PID and start time.
    Gone,
    /// The list or the name could not be read: refuse.
    Unreadable,
}

/// `entry`: `Ok(Some((name, birth)))` = the PID is listed, `Ok(None)` = not listed, `Err` = the list
/// could not be read.
pub fn verify(
    entry: Result<Option<(&str, u64)>, ()>,
    pid: i64,
    birth: u64,
    own_pid: i64,
    platform: HostPlatform,
) -> Verification {
    match entry {
        Err(()) => Verification::Unreadable,
        Ok(None) => Verification::Gone,
        Ok(Some((_, b))) if b != birth => Verification::Gone,
        Ok(Some((name, _))) if name.trim().is_empty() => Verification::Unreadable,
        Ok(Some((name, _))) => match refusal(pid, birth, "application", name, own_pid, platform) {
            Some(r) => Verification::Refused(r),
            None => Verification::Allowed,
        },
    }
}

/// What the asked host knows about the PID right now (Swift `RemoteProcessControl.Target`, with the
/// owner as a string: a Mac UID or a Windows SID).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    /// Start time, Unix µs; None = no such process.
    pub start: Option<u64>,
    /// None = unreadable (another user's or a protected process).
    pub owner: Option<String>,
    pub name: Option<String>,
    /// Windows: the process token is above medium integrity (elevated, or a service). None = not
    /// known. Only `Some(false)` may be quit remotely (review round 1, finding 2): that never
    /// depends on whether this app itself runs elevated. A Mac host passes `Some(false)`.
    pub elevated: Option<bool>,
}

/// None = go ahead. Checked in this order so a host that has it off says nothing about its processes.
pub fn decide(
    r: &SignalRequest,
    allowed: bool,
    own_pid: i64,
    own_owner: &str,
    target: &Target,
    platform: HostPlatform,
) -> Option<SignalState> {
    if !allowed {
        return Some(SignalState::Disabled);
    }
    if r.validate().is_err() {
        return Some(SignalState::Refused);
    }
    if target.start != Some(r.birth) {
        return Some(SignalState::Gone);
    }
    if refusal(
        r.pid,
        r.birth,
        "application",
        target.name.as_deref().unwrap_or(""),
        own_pid,
        platform,
    )
    .is_some()
    {
        return Some(SignalState::Refused);
    }
    if target.owner.as_deref() != Some(own_owner) || own_owner.is_empty() {
        return Some(SignalState::NotOwned);
    }
    // Same user, but elevated (or not known): nobody can approve a UAC prompt from another computer,
    // so another computer never gets more than an unelevated user would.
    if target.elevated != Some(false) {
        return Some(SignalState::NotOwned);
    }
    None
}

/// Swift `RemoteProcessControl.Throttle`: at most [`Throttle::LIMIT`] requests per
/// [`Throttle::WINDOW`] seconds per host (`now` = monotonic seconds).
#[derive(Debug, Clone, Default)]
pub struct Throttle {
    times: Vec<f64>,
}

impl Throttle {
    pub const LIMIT: usize = 5;
    pub const WINDOW: f64 = 10.0;
    pub fn allow(&mut self, now: f64) -> bool {
        self.times.retain(|&t| now >= t && now - t < Self::WINDOW);
        if self.times.len() >= Self::LIMIT {
            return false;
        }
        self.times.push(now);
        true
    }
}

/// The asking host's banner line (Swift `RemoteProcessControl.summary`). `reply` None = no answer
/// within the timeout. `platform` is the asked host's platform (its own wording for "needs it").
pub fn summary(
    reply: Option<&SignalReply>,
    action: ProcessAction,
    host: &str,
    process: &str,
    platform: HostPlatform,
    en: bool,
) -> String {
    let t = |e: String, c: String| if en { e } else { c };
    let who = t(
        format!("{process} on {host}"),
        format!("{process} na {host}"),
    );
    let Some(reply) = reply else {
        return t(
            format!("{host} did not answer; {process} was not quit"),
            format!("{host} neodpověděl; {process} nebyl ukončen"),
        );
    };
    let system = if platform == HostPlatform::Windows {
        "Windows"
    } else {
        "macOS"
    };
    let machine = if platform == HostPlatform::Mac {
        t("that Mac".into(), "tom Macu".into())
    } else {
        t("that computer".into(), "tom počítači".into())
    };
    match reply.known() {
        Some(SignalState::Sent) => {
            if action == ProcessAction::ForceQuit {
                t(format!("{who} was force quit"), format!("{who} byl ukončen"))
            } else {
                t(
                    format!("{who} was asked to quit"),
                    format!("{who} dostal pokyn k ukončení"),
                )
            }
        }
        Some(SignalState::Gone) => t(
            format!("{who} is no longer running"),
            format!("{who} už neběží"),
        ),
        Some(SignalState::NotOwned) if platform == HostPlatform::Windows => t(
            format!("{who} belongs to another user or runs as administrator there; end it on {machine}"),
            format!("{who} tam patří jinému uživateli nebo běží jako správce; ukonči ho přímo na {machine}"),
        ),
        Some(SignalState::NotOwned) => t(
            format!("{who} belongs to another user there; quit it on {machine}"),
            format!("{who} tam patří jinému uživateli; ukonči ho přímo na {machine}"),
        ),
        Some(SignalState::Refused) => t(
            format!("{host} does not quit {process}: {system} needs it"),
            format!("{host} neukončí {process}: {system} ho potřebuje"),
        ),
        Some(SignalState::Disabled) => t(
            format!("Quitting from other computers is off on {host}: turn on Settings → General → “Let my other computers quit my processes here” there"),
            format!("Ukončování z jiných počítačů je na {host} vypnuté: zapni tam Nastavení → Obecné → „Moje ostatní počítače tu smí ukončovat moje procesy“"),
        ),
        Some(SignalState::Busy) => t(
            format!("{host} is busy; try again in a few seconds"),
            format!("{host} je zaneprázdněný; zkus to za pár sekund"),
        ),
        Some(SignalState::Failed) => {
            t(format!("{who}: did not work"), format!("{who}: nepodařilo se"))
                + &reply
                    .message
                    .as_ref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default()
        }
        Some(SignalState::NoWindow) => t(
            format!("{who} has no window to close, so it was not quit; Force End ends it"),
            format!("{who} nemá okno, které by šlo zavřít, takže nebyl ukončen; ukončí ho Vynutit ukončení"),
        ),
        None => reply.message.clone().unwrap_or_else(|| reply.state.clone()),
    }
}

/// The reply message for [`SignalState::NoWindow`], for a Mac that does not know the state and shows
/// only `message` (English, like the Mac's own `strerror` messages).
pub fn no_window_message(name: &str, pid: i64) -> String {
    format!("{name} (PID {pid}) has no window to close, so it was not quit; Force Quit ends it")
}

/// Swift `ProcessControl.uptime`: "2 d 4 h", "3 h 12 min", "5 min", "40 s".
pub fn uptime(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "—".into();
    }
    let s = seconds as i64;
    if s >= 86_400 {
        format!("{} d {} h", s / 86_400, s % 86_400 / 3600)
    } else if s >= 3600 {
        format!("{} h {} min", s / 3600, s % 3600 / 60)
    } else if s >= 60 {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIRTH: u64 = 1_763_000_000_123_456;
    const ME: &str = "S-1-5-21-1-2-3-1001";
    const W: HostPlatform = HostPlatform::Windows;

    fn request(pid: i64, action: ProcessAction) -> SignalRequest {
        SignalRequest::new(pid, BIRTH, action)
    }
    fn target(start: Option<u64>, owner: Option<&str>, name: &str) -> Target {
        Target {
            start,
            owner: owner.map(str::to_string),
            name: Some(name.into()),
            elevated: Some(false),
        }
    }

    #[test]
    fn the_asked_host_decides() {
        let ok = target(Some(BIRTH), Some(ME), "notepad.exe");
        let d = |r: &SignalRequest, allowed: bool, t: &Target| decide(r, allowed, 100, ME, t, W);
        assert_eq!(d(&request(4242, ProcessAction::Quit), true, &ok), None);
        assert_eq!(d(&request(4242, ProcessAction::ForceQuit), true, &ok), None);
        // Off by default: says nothing else about the process.
        assert_eq!(
            d(
                &request(4242, ProcessAction::Quit),
                false,
                &target(None, Some("S-1-5-18"), "lsass.exe")
            ),
            Some(SignalState::Disabled)
        );
        // PID reused or exited.
        assert_eq!(
            d(
                &request(4242, ProcessAction::Quit),
                true,
                &target(Some(BIRTH + 1), Some(ME), "notepad.exe")
            ),
            Some(SignalState::Gone)
        );
        assert_eq!(
            d(
                &request(4242, ProcessAction::Quit),
                true,
                &Target::default()
            ),
            Some(SignalState::Gone)
        );
        // What Windows needs, whoever owns it, and Thermo itself.
        for name in [
            "csrss.exe",
            "LogonUI.exe",
            "LSASS.EXE",
            "dwm",
            "winlogon.exe",
            "System",
            "Registry",
            "fontdrvhost.exe",
            "Thermo.exe",
            "thermo-service.exe",
        ] {
            assert_eq!(
                d(
                    &request(4242, ProcessAction::Quit),
                    true,
                    &target(Some(BIRTH), Some(ME), name)
                ),
                Some(SignalState::Refused),
                "{name}"
            );
        }
        assert_eq!(
            d(
                &request(100, ProcessAction::Quit),
                true,
                &target(Some(BIRTH), Some(ME), "anything.exe")
            ),
            Some(SignalState::Refused)
        );
        // Another user's (SYSTEM, a service account) or unreadable: never remotely.
        assert_eq!(
            d(
                &request(4242, ProcessAction::Quit),
                true,
                &target(Some(BIRTH), Some("S-1-5-18"), "svchost.exe")
            ),
            Some(SignalState::NotOwned)
        );
        assert_eq!(
            d(
                &request(4242, ProcessAction::Quit),
                true,
                &target(Some(BIRTH), None, "x.exe")
            ),
            Some(SignalState::NotOwned)
        );
        assert_eq!(
            decide(
                &request(4242, ProcessAction::Quit),
                true,
                100,
                "",
                &target(Some(BIRTH), Some(""), "x.exe"),
                W
            ),
            Some(SignalState::NotOwned),
            "an unknown own SID never matches"
        );
        // Suspend and resume stay local.
        assert_eq!(
            d(&request(4242, ProcessAction::Suspend), true, &ok),
            Some(SignalState::Refused)
        );
    }

    /// Review round 1, finding 2: a same-user process above medium integrity (elevated) is never
    /// quit remotely, even when this app itself runs elevated and Windows would allow it; an
    /// unknown integrity fails closed.
    #[test]
    fn elevated_targets_are_never_quit_remotely() {
        let r = SignalRequest::new(4242, BIRTH, ProcessAction::ForceQuit);
        let mut t = target(Some(BIRTH), Some(ME), "notepad.exe");
        assert_eq!(decide(&r, true, 100, ME, &t, W), None);
        t.elevated = Some(true);
        assert_eq!(
            decide(&r, true, 100, ME, &t, W),
            Some(SignalState::NotOwned)
        );
        t.elevated = None;
        assert_eq!(
            decide(&r, true, 100, ME, &t, W),
            Some(SignalState::NotOwned)
        );
        // Off still says nothing, protected names still come first.
        assert_eq!(
            decide(&r, false, 100, ME, &t, W),
            Some(SignalState::Disabled)
        );
        let mut csrss = target(Some(BIRTH), Some(ME), "csrss.exe");
        csrss.elevated = Some(true);
        assert_eq!(
            decide(&r, true, 100, ME, &csrss, W),
            Some(SignalState::Refused)
        );
    }

    /// Review round 2, finding 10: an unreadable process list or name is not permission.
    #[test]
    fn verification_fails_closed() {
        let v = |e: Result<Option<(&str, u64)>, ()>| verify(e, 4242, BIRTH, 100, W);
        assert_eq!(v(Ok(Some(("notepad.exe", BIRTH)))), Verification::Allowed);
        assert_eq!(v(Err(())), Verification::Unreadable);
        assert_eq!(v(Ok(Some(("", BIRTH)))), Verification::Unreadable);
        assert_eq!(v(Ok(Some(("   ", BIRTH)))), Verification::Unreadable);
        assert_eq!(v(Ok(None)), Verification::Gone);
        assert_eq!(v(Ok(Some(("notepad.exe", BIRTH + 1)))), Verification::Gone);
        assert_eq!(
            v(Ok(Some(("thermo-update-runner-run1.exe", BIRTH)))),
            Verification::Refused(Refusal::Thermo)
        );
        assert_eq!(
            v(Ok(Some(("csrss.exe", BIRTH)))),
            Verification::Refused(Refusal::Protected)
        );
    }

    #[test]
    fn mac_rules_match_swift() {
        let d = |name: &str, uid: &str| {
            decide(
                &request(4242, ProcessAction::Quit),
                true,
                100,
                "501",
                &target(Some(BIRTH), Some(uid), name),
                HostPlatform::Mac,
            )
        };
        assert_eq!(d("ChatGPT", "501"), None);
        assert_eq!(d("WindowServer", "501"), Some(SignalState::Refused));
        assert_eq!(d("configd", "0"), Some(SignalState::NotOwned));
        // Mac names are case-sensitive there, Windows names are not.
        assert_eq!(d("windowserver", "501"), None);
    }

    #[test]
    fn what_the_menu_refuses() {
        assert_eq!(
            refusal(4242, BIRTH, "application", "notepad.exe", 100, W),
            None
        );
        assert_eq!(
            refusal(0, BIRTH, "system", "Idle", 100, W),
            Some(Refusal::NotAProcess)
        );
        assert_eq!(
            refusal(4, BIRTH, "system", "System", 100, W),
            Some(Refusal::NotAProcess)
        );
        assert_eq!(
            refusal(-2, 0, "other", "Ostatní", 100, W),
            Some(Refusal::NotAProcess)
        );
        assert_eq!(
            refusal(600, BIRTH, "application", "csrss.exe", 100, W),
            Some(Refusal::Protected)
        );
        assert_eq!(
            refusal(100, BIRTH, "application", "Thermo.exe", 100, W),
            Some(Refusal::Thermo)
        );
        assert_eq!(
            refusal(700, BIRTH, "application", "thermo-service", 100, W),
            Some(Refusal::Thermo)
        );
        assert_eq!(
            refusal(4242, 0, "application", "x.exe", 100, W),
            Some(Refusal::Unverified)
        );
        assert_eq!(
            refusal(4242, 77 | (1 << 63), "application", "x.exe", 100, W),
            Some(Refusal::Unverified)
        );
        // A Mac's processes from Windows: the Mac's list, and no own PID there.
        assert_eq!(
            refusal(
                300,
                BIRTH,
                "application",
                "loginwindow",
                -1,
                HostPlatform::Mac
            ),
            Some(Refusal::Protected)
        );
        assert_eq!(
            refusal(300, BIRTH, "application", "dwm.exe", -1, HostPlatform::Mac),
            None
        );
    }

    /// Review round 1, finding 3: the updater's runner copies (`thermo-update-runner-<run>.exe`) and
    /// the recovery entry point (`thermo-update-recover.exe`) are Thermo too; names that only look
    /// alike are not.
    #[test]
    fn updater_runner_and_recovery_are_thermo() {
        for name in [
            "thermo-update-recover.exe",
            "THERMO-UPDATE-RECOVER.EXE",
            "thermo-update-recover",
            "thermo-update-runner-0f8e6c3a-5b1d-4c2e-9a7f-112233445566.exe",
            "Thermo-Update-Runner-RUN1.EXE",
            "thermo-update-runner-abc",
        ] {
            assert_eq!(
                refusal(4242, BIRTH, "application", name, 100, W),
                Some(Refusal::Thermo),
                "{name}"
            );
            let r = SignalRequest::new(4242, BIRTH, ProcessAction::ForceQuit);
            let t = target(Some(BIRTH), Some(ME), name);
            assert_eq!(
                decide(&r, true, 100, ME, &t, W),
                Some(SignalState::Refused),
                "{name}"
            );
        }
        for name in [
            "thermo-update-runner-.exe",
            "thermo-update-runner-a b.exe",
            "thermo-update-runner-a_b.exe",
            &format!("thermo-update-runner-{}.exe", "a".repeat(65)),
            "my-thermo-update-runner-1.exe",
            "thermo-update-recover2.exe",
        ] {
            assert_eq!(
                refusal(4242, BIRTH, "application", name, 100, W),
                None,
                "{name}"
            );
        }
    }

    /// Review round 1, finding 1: a UAC prompt only ever starts the installed, admin-protected
    /// `<Program Files>\Thermo\Thermo.exe`, and only when that is the copy that runs.
    #[test]
    fn only_the_installed_copy_is_elevated() {
        let pf = Some(r"C:\Program Files");
        let dir = Some(r"C:\Program Files\Thermo\");
        assert_eq!(
            elevation_target(r"C:\Program Files\Thermo\Thermo.exe", dir, pf),
            Ok(r"C:\Program Files\Thermo\Thermo.exe".to_string())
        );
        // Case, a verbatim prefix and separators do not matter.
        assert!(elevation_target(r"\\?\c:\program files\thermo\THERMO.EXE", dir, pf).is_ok());
        // A development, portable or copied Thermo is never elevated (it may be user-writable).
        for running in [
            r"D:\thermo-dev\p4\ports\target\release\Thermo.exe",
            r"C:\Users\me\Downloads\Thermo.exe",
            r"C:\Program Files\Thermo\bin\thermo.exe",
            r"C:\Program Files\Thermo\Thermo.exe.old",
        ] {
            assert_eq!(
                elevation_target(running, dir, pf),
                Err(ElevationRefusal::NotTheInstalledCopy),
                "{running}"
            );
        }
        // The registered install directory must be <Program Files>\Thermo itself.
        for install in [
            r"C:\Users\me\Thermo",
            r"C:\Program Files\Thermo\..\Evil",
            r"C:\Program Files\Other",
            r"\\server\share\Thermo",
        ] {
            assert_eq!(
                elevation_target(r"C:\Users\me\Thermo\Thermo.exe", Some(install), pf),
                Err(ElevationRefusal::NotInProgramFiles),
                "{install}"
            );
        }
        assert_eq!(
            elevation_target(r"C:\Program Files\Thermo\Thermo.exe", None, pf),
            Err(ElevationRefusal::NotInstalled)
        );
        assert_eq!(
            elevation_target(r"C:\Program Files\Thermo\Thermo.exe", dir, None),
            Err(ElevationRefusal::NotInstalled)
        );
    }

    #[test]
    fn only_hosts_with_the_handler_are_asked() {
        assert!(supported(HostPlatform::Mac, Some(MINIMUM_BUILD_MAC)));
        assert!(!supported(HostPlatform::Mac, Some(118)));
        assert!(!supported(HostPlatform::Mac, None));
        assert_eq!(MINIMUM_PORT_BUILD, 121);
        assert!(supported(HostPlatform::Windows, Some(121)));
        assert!(!supported(HostPlatform::Windows, Some(120)));
        assert!(!supported(HostPlatform::Linux, Some(500)));
        assert!(!supported(HostPlatform::Unknown, Some(500)));
    }

    #[test]
    fn throttle() {
        let mut t = Throttle::default();
        for i in 0..Throttle::LIMIT {
            assert!(t.allow(100.0 + i as f64 * 0.1));
        }
        assert!(!t.allow(101.0));
        assert!(t.allow(100.0 + Throttle::WINDOW + 0.01));
        assert!(
            t.allow(3.0),
            "a clock that went backwards does not block for ever"
        );
    }

    #[test]
    fn summary_lines() {
        let s = |st: Option<SignalState>, a: ProcessAction, p: HostPlatform| {
            summary(
                st.map(SignalReply::of).as_ref(),
                a,
                "mini",
                "ChatGPT (PID 2523)",
                p,
                true,
            )
        };
        let m = HostPlatform::Mac;
        assert_eq!(
            s(Some(SignalState::Sent), ProcessAction::Quit, m),
            "ChatGPT (PID 2523) on mini was asked to quit"
        );
        assert_eq!(
            s(Some(SignalState::Sent), ProcessAction::ForceQuit, m),
            "ChatGPT (PID 2523) on mini was force quit"
        );
        assert!(s(Some(SignalState::Disabled), ProcessAction::Quit, m)
            .contains("Let my other computers quit my processes here"));
        assert_eq!(
            s(None, ProcessAction::Quit, m),
            "mini did not answer; ChatGPT (PID 2523) was not quit"
        );
        assert!(s(Some(SignalState::Refused), ProcessAction::Quit, m).ends_with("macOS needs it"));
        assert!(s(Some(SignalState::Refused), ProcessAction::Quit, W).ends_with("Windows needs it"));
        assert!(s(Some(SignalState::NotOwned), ProcessAction::Quit, W).ends_with("that computer"));
        for st in SignalState::ALL {
            for en in [true, false] {
                assert!(!summary(
                    Some(&SignalReply::of(st)),
                    ProcessAction::Quit,
                    "h",
                    "p",
                    W,
                    en
                )
                .is_empty());
            }
        }
        let future = SignalReply {
            state: "later".into(),
            name: None,
            message: Some("newer Thermo".into()),
        };
        assert_eq!(
            summary(Some(&future), ProcessAction::Quit, "mini", "x", m, true),
            "newer Thermo"
        );
    }

    #[test]
    fn uptime_text() {
        assert_eq!(uptime(40.0), "40 s");
        assert_eq!(uptime(300.0), "5 min");
        assert_eq!(uptime((3 * 3600 + 12 * 60 + 5) as f64), "3 h 12 min");
        assert_eq!(uptime((2 * 86400 + 4 * 3600) as f64), "2 d 4 h");
        assert_eq!(uptime(-1.0), "—");
        assert_eq!(uptime(f64::NAN), "—");
    }
}

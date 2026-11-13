//! What the installer changes on the system, as data and pure functions (OS-neutral, unit-tested on
//! every platform). The Windows side that applies it is `win::msi` (the `msi-hook` custom actions),
//! `win::group` and `win::logfile`; the MSI itself is `ports/installer/wix`. Docs/WINDOWS-INSTALL.md
//! lists every change.

use std::path::{Path, PathBuf};

/// The collector's Windows service.
pub const SERVICE_NAME: &str = "ThermoCollector";

/// Local group whose members may use the collector pipe (the Mac authorises one UID; Windows
/// authorises this group). Created by the installer, the installing user added.
pub const GROUP_NAME: &str = "Thermo Users";
pub const GROUP_COMMENT: &str =
    "Members may read Thermo's collector service (per-core and per-process CPU data).";

/// The inbound rule the installer owns (phase 2 created one of the same name by hand: replaced).
pub const FIREWALL_RULE_NAME: &str = "Thermo (TCP 49286)";
pub const FIREWALL_GROUPING: &str = "Thermo";
pub const FIREWALL_DESCRIPTION: &str =
    "Thermo sharing (TLS, pinned certificate) for other computers on the local subnet. Created by the Thermo installer.";
pub const SHARE_PORT: u16 = 49286;

/// `HKLM\SOFTWARE\Thermo`: `InstallDir`, `Version`, `Build`, `ProductVersion` (written by the MSI).
pub const PRODUCT_KEY: &str = r"SOFTWARE\Thermo";
/// `HKLM\SOFTWARE\Thermo\Installer`: state of the custom actions (`CreatedGroup` = 1 when the
/// installer created [`GROUP_NAME`], so uninstall removes only a group it created).
pub const INSTALLER_KEY: &str = r"SOFTWARE\Thermo\Installer";
pub const CREATED_GROUP_VALUE: &str = "CreatedGroup";

/// HKCU `Run` value of the app's login item.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const RUN_VALUE: &str = "Thermo";
/// `HKCU\Software\Thermo\LoginItemDecided` = 1 once the installed app has applied the default
/// (login item on) for this user; later the user's own choice stands. Uninstall (not upgrade)
/// clears it with the `Run` value in signed-in users' hives, so a reinstall defaults to on again.
pub const USER_KEY: &str = r"Software\Thermo";
pub const LOGIN_DECIDED_VALUE: &str = "LoginItemDecided";

/// `%ProgramData%\Thermo\Logs`. Users may create folders in `%ProgramData%`, so the service takes
/// ownership of both levels and replaces their DACL before it writes there (`win::logfile`).
pub const LOG_SUBDIRS: [&str; 2] = ["Thermo", "Logs"];
pub const LOG_FILE: &str = "thermo-service.log";
pub const LOG_MAX_BYTES: u64 = 4 << 20;
/// Owner Administrators; SYSTEM + Administrators full, Users read; protected (no inheritance from
/// `%ProgramData%`, whose CREATOR OWNER ACE would let a pre-creating user keep control).
pub const LOG_DIR_SDDL: &str = "O:BAG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";

/// Service recovery: restart after 5 s, 30 s, then 2 min; the failure count resets after a day.
/// Also applied to a non-crash stop with an error exit code (`FailureActionsOnNonCrashFailures`).
pub const RESTART_DELAYS_S: [u64; 3] = [5, 30, 120];
pub const FAILURE_RESET_S: u64 = 86_400;

/// Optional feature "Teploty CPU a ventilátory (nainstaluje ovladač PawnIO)", default off: the MSI
/// carries the official, unmodified `PawnIO_setup.exe` (its own text: "This installer can be
/// redistributed unmodified") and, on opt-in, the install hook runs it only after checking this
/// exact SHA-256 and a valid Authenticode signature. Thermo never uninstalls PawnIO (other
/// monitoring tools share the driver). Source: <https://github.com/namazso/PawnIO.Setup>.
pub const PAWNIO_SETUP_FILE: &str = "PawnIO_setup.exe";
pub const PAWNIO_SETUP_VERSION: &str = "2.2.0";
pub const PAWNIO_SETUP_SHA256: &str =
    "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
pub const PAWNIO_SETUP_URL: &str =
    "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
/// The setup's own silent install switches; exit 0 or 3010 (reboot recommended) = success.
pub const PAWNIO_SETUP_ARGS: [&str; 2] = ["-install", "-silent"];
/// `HKLM\…\Uninstall\PawnIO` `DisplayVersion` (e.g. `2.2.0.0`) of an installed PawnIO.
pub const PAWNIO_UNINSTALL_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO";
/// Where the pinned PawnIO modules are installed (`<service exe dir>\pawnio`, the first location
/// `thermo_sys::windows::pawnio::module_dirs` looks in after explicit overrides).
pub const PAWNIO_MODULE_SUBDIR: &str = "pawnio";

/// Whether an installed PawnIO `DisplayVersion` is at least `wanted` (numeric dotted compare;
/// missing fields count as 0, garbage as "not installed").
pub fn version_at_least(installed: &str, wanted: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> {
        let mut out: Vec<u64> = v
            .trim()
            .split('.')
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        out.resize(4, 0);
        Some(out)
    };
    match (parse(installed), parse(wanted)) {
        (Some(a), Some(b)) => a >= b,
        _ => false,
    }
}

/// The SID of a real person's account that may be added to [`GROUP_NAME`]: a local or domain
/// account (`S-1-5-21-…`) or an Entra ID account (`S-1-12-1-…`). Never SYSTEM, LocalService,
/// NetworkService, a BUILTIN alias or a well-known group — the updater runs `msiexec` as SYSTEM,
/// and that must not put SYSTEM (already allowed) or anything else into the group.
pub fn addable_user_sid(sid: &str) -> bool {
    let rest = if let Some(r) = sid.strip_prefix("S-1-5-21-") {
        r
    } else if let Some(r) = sid.strip_prefix("S-1-12-1-") {
        r
    } else {
        return false;
    };
    let parts: Vec<&str> = rest.split('-').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 10 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The executable a `Run` command line starts: the quoted first token, or (unquoted) everything up
/// to `.exe`, as `CreateProcess` would resolve a path with spaces.
pub fn run_command_program(command: &str) -> Option<String> {
    let c = command.trim();
    if let Some(r) = c.strip_prefix('"') {
        return r
            .split('"')
            .next()
            .map(str::to_string)
            .filter(|s| !s.is_empty());
    }
    let lower = c.to_ascii_lowercase();
    let end = lower.find(".exe")? + 4;
    Some(c[..end].to_string())
}

/// Whether a `Run` value starts `exe` (case-insensitive, `/` = `\`).
pub fn run_command_starts(command: &str, exe: &Path) -> bool {
    let norm = |s: &str| s.replace('/', "\\").to_ascii_lowercase();
    run_command_program(command)
        .map(|p| norm(&p) == norm(&exe.display().to_string()))
        .unwrap_or(false)
}

/// The `Run` value the app writes: quoted path (no unquoted-path search), `--background`.
pub fn run_command(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

/// Per-user data that `PURGE=1` removes for the uninstalling user (run impersonated, never as
/// SYSTEM): Thermo's sharing identity, accounts and history, the app's settings/log and its
/// WebView2 data. Only these fixed children of the given folders, never the folders themselves.
pub fn user_data_dirs(roaming: &Path, local: &Path) -> Vec<PathBuf> {
    vec![
        roaming.join("Thermo"),
        roaming.join("cz.sgdovin.Thermo"),
        local.join("Thermo"),
        local.join("cz.sgdovin.Thermo"),
    ]
}

/// One `thermo-service.exe msi-hook …` call (deferred custom actions, `ports/installer/wix`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hook {
    /// After InstallServices, before StartServices (as SYSTEM): group (+ installing user when
    /// given and addable), firewall rule, service recovery, log directory.
    Install { add_user: Option<String> },
    /// Uninstall that is not part of an upgrade, after the service is deleted (as SYSTEM): firewall
    /// rule, the group if the installer created it, login items pointing at `exe` in loaded user
    /// hives; with `purge_logs` also `%ProgramData%\Thermo\Logs`. `keep_shared` (`--keep-shared`, the
    /// MSI passes it when the updater's msiexec sets `THERMO_UPDATE` or `THERMO_KEEP_GROUP`): an
    /// uninstall that is one step of an update (the downgrade fallback = uninstall, then install) —
    /// the group, its members, the firewall rule, the login items and the logs all stay.
    Uninstall {
        purge_logs: bool,
        app_exe: Option<PathBuf>,
        keep_shared: bool,
    },
    /// Rollback of a failed first install: as `Uninstall` without the purge.
    Rollback,
    /// `PURGE=1` uninstall, impersonated as the uninstalling user: [`user_data_dirs`].
    PurgeUserData { roaming: PathBuf, local: PathBuf },
    /// The PawnIO feature is selected (as SYSTEM): verify the bundled setup ([`PAWNIO_SETUP_SHA256`]
    /// and Authenticode), then run it unless PawnIO >= [`PAWNIO_SETUP_VERSION`] is installed already.
    PawnIo { setup: PathBuf },
}

/// Parses the arguments after `msi-hook`.
pub fn parse_hook(args: &[String]) -> Result<Hook, String> {
    let value = |flag: &str| -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
            .filter(|v| !v.is_empty())
    };
    let known = |allowed: &[&str]| -> Result<(), String> {
        let mut i = 1;
        while i < args.len() {
            let a = args[i].as_str();
            if !allowed.contains(&a) {
                return Err(format!("msi-hook {}: unknown argument {a}", args[0]));
            }
            i += if a == "--purge-logs" || a == "--keep-shared" {
                1
            } else {
                2
            };
        }
        Ok(())
    };
    match args.first().map(String::as_str) {
        Some("install") => {
            known(&["--add-user"])?;
            Ok(Hook::Install {
                add_user: value("--add-user"),
            })
        }
        Some("uninstall") => {
            known(&["--purge-logs", "--keep-shared", "--app-exe"])?;
            let keep_shared = args.iter().any(|a| a == "--keep-shared");
            Ok(Hook::Uninstall {
                // An update step never purges, whatever else the command line says.
                purge_logs: !keep_shared && args.iter().any(|a| a == "--purge-logs"),
                app_exe: value("--app-exe").map(PathBuf::from),
                keep_shared,
            })
        }
        Some("rollback") => {
            known(&[])?;
            Ok(Hook::Rollback)
        }
        Some("purge-user-data") => {
            known(&["--roaming", "--local"])?;
            let roaming = value("--roaming").ok_or("purge-user-data needs --roaming")?;
            let local = value("--local").ok_or("purge-user-data needs --local")?;
            let (roaming, local) = (PathBuf::from(roaming), PathBuf::from(local));
            if !roaming.is_absolute() || !local.is_absolute() {
                return Err("purge-user-data needs absolute folders".into());
            }
            Ok(Hook::PurgeUserData { roaming, local })
        }
        Some("pawnio") => {
            known(&["--setup"])?;
            let setup = PathBuf::from(value("--setup").ok_or("pawnio needs --setup")?);
            if !setup.is_absolute() {
                return Err("pawnio needs an absolute --setup path".into());
            }
            Ok(Hook::PawnIo { setup })
        }
        other => Err(format!(
            "msi-hook: expected install, uninstall, rollback, purge-user-data or pawnio, got {other:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn only_personal_accounts_are_added_to_the_group() {
        assert!(addable_user_sid(
            "S-1-5-21-1004336348-1177238915-682003330-1001"
        ));
        assert!(addable_user_sid("S-1-12-1-1234567-2345678-3456789-4567890"));
        for sid in [
            "S-1-5-18",     // SYSTEM (the updater's msiexec)
            "S-1-5-19",     // LocalService
            "S-1-5-20",     // NetworkService
            "S-1-5-32-544", // Administrators
            "S-1-5-32-545", // Users
            "S-1-1-0",      // Everyone
            "S-1-5-11",     // Authenticated Users
            "S-1-5-21",
            "S-1-5-21-",
            "S-1-5-21-1",
            "S-1-5-21-1--2",
            "S-1-5-21-1-x",
            "[UserSID]",
            "",
        ] {
            assert!(!addable_user_sid(sid), "{sid}");
        }
    }

    #[test]
    fn run_values_are_matched_by_program() {
        let exe = Path::new(r"C:\Program Files\Thermo\Thermo.exe");
        assert_eq!(
            run_command(exe),
            r#""C:\Program Files\Thermo\Thermo.exe" --background"#
        );
        assert!(run_command_starts(&run_command(exe), exe));
        // tauri-plugin-autostart (phase 2) wrote it unquoted.
        assert!(run_command_starts(
            r"C:\Program Files\Thermo\thermo.EXE --background",
            exe
        ));
        assert!(!run_command_starts(
            r#""D:\thermo-dev\app\Thermo.exe" --background"#,
            exe
        ));
        assert!(!run_command_starts("", exe));
        assert_eq!(run_command_program(r#""""#), None);
    }

    #[test]
    fn hooks_parse_strictly() {
        assert_eq!(
            parse_hook(&s(&["install", "--add-user", "S-1-5-21-1-2-3-1001"])).unwrap(),
            Hook::Install {
                add_user: Some("S-1-5-21-1-2-3-1001".into())
            }
        );
        assert_eq!(
            parse_hook(&s(&["install"])).unwrap(),
            Hook::Install { add_user: None }
        );
        // An empty formatted MSI property ([UserSID] unset) means "nobody to add".
        assert_eq!(
            parse_hook(&s(&["install", "--add-user", ""])).unwrap(),
            Hook::Install { add_user: None }
        );
        assert_eq!(
            parse_hook(&s(&[
                "uninstall",
                "--purge-logs",
                "--app-exe",
                r"C:\P\Thermo.exe"
            ]))
            .unwrap(),
            Hook::Uninstall {
                purge_logs: true,
                app_exe: Some(PathBuf::from(r"C:\P\Thermo.exe")),
                keep_shared: false,
            }
        );
        // The updater's uninstall step: everything shared stays, and it never purges.
        assert_eq!(
            parse_hook(&s(&[
                "uninstall",
                "--keep-shared",
                "--purge-logs",
                "--app-exe",
                r"C:\P\Thermo.exe"
            ]))
            .unwrap(),
            Hook::Uninstall {
                purge_logs: false,
                app_exe: Some(PathBuf::from(r"C:\P\Thermo.exe")),
                keep_shared: true,
            }
        );
        assert_eq!(parse_hook(&s(&["rollback"])).unwrap(), Hook::Rollback);
        assert!(parse_hook(&s(&["install", "--bogus", "x"])).is_err());
        assert!(parse_hook(&s(&["rollback", "x"])).is_err());
        assert!(parse_hook(&s(&[
            "purge-user-data",
            "--roaming",
            "rel",
            "--local",
            "rel"
        ]))
        .is_err());
        assert!(parse_hook(&s(&["frobnicate"])).is_err());
        let setup = if cfg!(windows) {
            r"C:\P\Thermo\pawnio\PawnIO_setup.exe"
        } else {
            "/P/Thermo/pawnio/PawnIO_setup.exe"
        };
        assert_eq!(
            parse_hook(&s(&["pawnio", "--setup", setup])).unwrap(),
            Hook::PawnIo {
                setup: PathBuf::from(setup)
            }
        );
        assert!(parse_hook(&s(&["pawnio"])).is_err());
        assert!(parse_hook(&s(&["pawnio", "--setup", "rel.exe"])).is_err());
        assert!(parse_hook(&[]).is_err());
    }

    #[test]
    fn pawnio_versions_compare_numerically() {
        assert!(version_at_least("2.2.0.0", "2.2.0"));
        assert!(version_at_least("2.10.0", "2.2.0"));
        assert!(version_at_least("3", "2.2.0"));
        assert!(!version_at_least("2.1.9.9", "2.2.0"));
        assert!(!version_at_least("", "2.2.0"));
        assert!(!version_at_least("2.x", "2.2.0"));
        assert_eq!(PAWNIO_SETUP_SHA256.len(), 64);
        assert!(PAWNIO_SETUP_URL.contains(PAWNIO_SETUP_VERSION));
    }

    #[test]
    fn purge_touches_only_thermo_children() {
        let dirs = user_data_dirs(Path::new("/r"), Path::new("/l"));
        assert_eq!(dirs.len(), 4);
        for d in dirs {
            let name = d.file_name().unwrap().to_string_lossy().to_string();
            assert!(name == "Thermo" || name == "cz.sgdovin.Thermo", "{name}");
        }
    }

    #[test]
    fn log_dir_acl_is_protected_and_users_read_only() {
        assert!(LOG_DIR_SDDL.starts_with("O:BA"));
        assert!(LOG_DIR_SDDL.contains("D:PAI"), "protected DACL");
        assert!(LOG_DIR_SDDL.contains("(A;OICI;FRFX;;;BU)"));
        assert!(!LOG_DIR_SDDL.contains(";;;CO)"), "no CREATOR OWNER");
    }
}

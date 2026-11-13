//! `thermo-service.exe msi-hook <action>`: the installer's custom actions (`ports/installer/wix`).
//!
//! The MSI runs them through `WixQuietExec64` (no window; stdout/stderr go to the MSI log) as
//! **deferred** actions from the installed `%ProgramFiles%\Thermo\thermo-service.exe`, which only
//! administrators can write. `install`, `uninstall` and `rollback` run as SYSTEM (no impersonation);
//! `purge-user-data` runs impersonated as the uninstalling user, because deleting a user-writable
//! tree as SYSTEM would let that user redirect the delete. See `crate::install` for the data and
//! Docs/WINDOWS-INSTALL.md for every change.

use super::group;
use crate::install::{
    self, addable_user_sid, Hook, CREATED_GROUP_VALUE, FAILURE_RESET_S, FIREWALL_DESCRIPTION,
    FIREWALL_GROUPING, FIREWALL_RULE_NAME, GROUP_NAME, INSTALLER_KEY, LOGIN_DECIDED_VALUE,
    RESTART_DELAYS_S, RUN_APPROVED_KEY, RUN_KEY, RUN_VALUE, SHARE_PORT, USER_KEY,
};
use std::path::Path;
use std::time::Duration;
use thermo_sys::windows::util::wide;
use windows::core::{Interface, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, VARIANT_TRUE};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, NetFwPolicy2, NetFwRule, NET_FW_ACTION_ALLOW, NET_FW_PROFILE2_ALL,
    NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_QUERY_VALUE,
    KEY_SET_VALUE, KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_SZ,
};
use windows::Win32::System::Variant::VARIANT;

/// Entry point for `msi-hook …`; returns the process exit code (0 = success).
pub fn run(args: &[String]) -> i32 {
    let hook = match install::parse_hook(args) {
        Ok(h) => h,
        Err(e) => {
            println!("thermo msi-hook: {e}");
            return 2;
        }
    };
    // No square brackets in output: the MSI log formats them as property references.
    println!("thermo msi-hook {hook:?} ({})", thermo_version::display());
    let mut failures = Vec::new();
    let mut step = |name: &str, r: Result<String, String>| match r {
        Ok(msg) => println!("  {name}: {msg}"),
        Err(e) => {
            println!("  {name}: FAILED: {e}");
            failures.push(name.to_string());
        }
    };
    match hook {
        Hook::Install { add_user } => {
            step("group", ensure_group());
            if let Some(sid) = add_user {
                step("member", add_installing_user(&sid));
            }
            step("firewall", with_com(replace_firewall_rule));
            step("service recovery", service_recovery());
            step(
                "log directory",
                super::logfile::secure_log_dirs().map(|(p, _)| p.display().to_string()),
            );
        }
        Hook::Uninstall {
            keep_shared: true, ..
        } => step(
            "update step",
            Ok(format!(
                "THERMO_UPDATE/THERMO_KEEP_GROUP set: kept \"{GROUP_NAME}\" and its members, \"{FIREWALL_RULE_NAME}\", login items and logs"
            )),
        ),
        Hook::Uninstall {
            purge_logs,
            app_exe,
            keep_shared: false,
        } => {
            step("firewall", with_com(remove_firewall_rules));
            step("group", remove_group_if_created());
            if let Some(exe) = app_exe {
                step("login items", remove_login_items(&exe));
            }
            if purge_logs {
                step("logs", purge_logs_dir());
            }
        }
        Hook::Rollback => {
            step("firewall", with_com(remove_firewall_rules));
            step("group", remove_group_if_created());
        }
        Hook::PawnIo { setup } => step("PawnIO", pawnio(&setup)),
        Hook::PurgeUserData { roaming, local } => {
            for dir in install::user_data_dirs(&roaming, &local) {
                let name = dir.display().to_string();
                step(&name, remove_tree(&dir));
            }
        }
    }
    if failures.is_empty() {
        0
    } else {
        println!("thermo msi-hook: failed steps: {}", failures.join(", "));
        1
    }
}

// MARK: registry

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(
    root: HKEY,
    path: &str,
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
) -> Option<Key> {
    let p = wide(path);
    let mut k = HKEY::default();
    (unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(p.as_ptr()),
            None,
            access | KEY_WOW64_64KEY,
            &mut k,
        )
    } == ERROR_SUCCESS)
        .then_some(Key(k))
}

fn read_string(k: &Key, name: &str) -> Option<String> {
    let n = wide(name);
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            k.0,
            PCWSTR::null(),
            PCWSTR(n.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if r != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn created_marker() -> bool {
    open(HKEY_LOCAL_MACHINE, INSTALLER_KEY, KEY_QUERY_VALUE)
        .map(|k| {
            let n = wide(CREATED_GROUP_VALUE);
            let mut v = 0u32;
            let mut size = 4u32;
            let r = unsafe {
                RegGetValueW(
                    k.0,
                    PCWSTR::null(),
                    PCWSTR(n.as_ptr()),
                    windows::Win32::System::Registry::RRF_RT_REG_DWORD,
                    None,
                    Some(&mut v as *mut u32 as *mut _),
                    Some(&mut size),
                )
            };
            r == ERROR_SUCCESS && v == 1
        })
        .unwrap_or(false)
}

fn set_created_marker() -> Result<(), String> {
    let p = wide(INSTALLER_KEY);
    let mut k = HKEY::default();
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(p.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE | KEY_WOW64_64KEY,
            None,
            &mut k,
            None,
        )
    };
    if r != ERROR_SUCCESS {
        return Err(format!("create HKLM\\{INSTALLER_KEY}: error {}", r.0));
    }
    let k = Key(k);
    let n = wide(CREATED_GROUP_VALUE);
    let r = unsafe {
        RegSetValueExW(
            k.0,
            PCWSTR(n.as_ptr()),
            None,
            REG_DWORD,
            Some(&1u32.to_le_bytes()),
        )
    };
    if r != ERROR_SUCCESS {
        return Err(format!("set {CREATED_GROUP_VALUE}: error {}", r.0));
    }
    Ok(())
}

fn delete_installer_key() {
    let p = wide(INSTALLER_KEY);
    unsafe {
        let _ = RegDeleteKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(p.as_ptr()),
            KEY_WOW64_64KEY.0,
            None,
        );
    }
}

// MARK: group

fn ensure_group() -> Result<String, String> {
    if group::create()? {
        set_created_marker()?;
        Ok(format!(
            "created \"{GROUP_NAME}\" ({})",
            group::group_sid()?
        ))
    } else if created_marker() {
        Ok(format!(
            "\"{GROUP_NAME}\" exists (created by an earlier Thermo install)"
        ))
    } else {
        Ok(format!(
            "\"{GROUP_NAME}\" already existed before Thermo; kept, uninstall will not delete it"
        ))
    }
}

fn add_installing_user(sid: &str) -> Result<String, String> {
    if !addable_user_sid(sid) {
        return Ok(format!(
            "{sid} is not a personal account (e.g. SYSTEM for an update); not added"
        ));
    }
    let name = super::security::account_name(sid);
    Ok(if group::add_member(sid)? {
        format!("added {name} ({sid}); it takes effect at that account's next sign-in")
    } else {
        format!("{name} ({sid}) already a member")
    })
}

fn remove_group_if_created() -> Result<String, String> {
    if !created_marker() {
        return Ok(format!("\"{GROUP_NAME}\" was not created by Thermo; kept"));
    }
    group::delete()?;
    delete_installer_key();
    Ok(format!("deleted \"{GROUP_NAME}\""))
}

// MARK: firewall

fn with_com(
    f: impl FnOnce(&INetFwPolicy2) -> windows::core::Result<String>,
) -> Result<String, String> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let r = (|| {
            let policy: INetFwPolicy2 =
                CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            f(&policy)
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        r.map_err(|e| format!("Windows Firewall: {e}"))
    }
}

fn count_named(policy: &INetFwPolicy2) -> windows::core::Result<usize> {
    let rules = unsafe { policy.Rules()? };
    let e: IEnumVARIANT = unsafe { rules._NewEnum()? }.cast()?;
    let mut n = 0;
    loop {
        let mut v = [VARIANT::default()];
        let mut fetched = 0u32;
        if unsafe { e.Next(&mut v, &mut fetched) }.is_err() || fetched == 0 {
            break;
        }
        // The rules enumerator hands out VT_DISPATCH; windows-rs converts only the exact type.
        let Ok(unknown) = windows::Win32::System::Com::IDispatch::try_from(&v[0])
            .and_then(|d| d.cast::<windows::core::IUnknown>())
            .or_else(|_| windows::core::IUnknown::try_from(&v[0]))
        else {
            continue;
        };
        let Ok(rule) = unknown.cast::<INetFwRule>() else {
            continue;
        };
        if unsafe { rule.Name() }
            .map(|b| b.to_string())
            .unwrap_or_default()
            == FIREWALL_RULE_NAME
        {
            n += 1;
        }
    }
    Ok(n)
}

/// Removes every rule named [`FIREWALL_RULE_NAME`] (the phase-2 hand-made one included).
fn remove_firewall_rules(policy: &INetFwPolicy2) -> windows::core::Result<String> {
    let rules = unsafe { policy.Rules()? };
    let name = BSTR::from(FIREWALL_RULE_NAME);
    let mut removed = 0;
    for _ in 0..64 {
        if count_named(policy)? == 0 {
            break;
        }
        unsafe { rules.Remove(&name)? };
        removed += 1;
    }
    Ok(format!(
        "removed {removed} rule(s) named \"{FIREWALL_RULE_NAME}\""
    ))
}

/// Replaces any rule of our name with exactly one: inbound TCP 49286 from the local subnet, all
/// profiles, for the installed Thermo.exe only when its path is known.
fn replace_firewall_rule(policy: &INetFwPolicy2) -> windows::core::Result<String> {
    let removed = remove_firewall_rules(policy)?;
    let rule: INetFwRule = unsafe { CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)? };
    unsafe {
        rule.SetName(&BSTR::from(FIREWALL_RULE_NAME))?;
        rule.SetDescription(&BSTR::from(FIREWALL_DESCRIPTION))?;
        rule.SetGrouping(&BSTR::from(FIREWALL_GROUPING))?;
        rule.SetDirection(NET_FW_RULE_DIR_IN)?;
        rule.SetProtocol(6)?; // TCP
        rule.SetLocalPorts(&BSTR::from(SHARE_PORT.to_string()))?;
        rule.SetRemoteAddresses(&BSTR::from("LocalSubnet"))?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetAction(NET_FW_ACTION_ALLOW)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        policy.Rules()?.Add(&rule)?;
    }
    Ok(format!(
        "{removed}; added \"{FIREWALL_RULE_NAME}\" (inbound TCP {SHARE_PORT}, LocalSubnet, all profiles)"
    ))
}

// MARK: service

fn service_recovery() -> Result<String, String> {
    use windows_service::service::{
        ServiceAccess, ServiceAction, ServiceActionType, ServiceFailureActions,
        ServiceFailureResetPeriod,
    };
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("service manager: {e}"))?;
    let s = m
        .open_service(
            install::SERVICE_NAME,
            // SERVICE_START: required to set SC_ACTION_RESTART actions.
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::QUERY_CONFIG | ServiceAccess::START,
        )
        .map_err(|e| format!("open {}: {e}", install::SERVICE_NAME))?;
    s.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(FAILURE_RESET_S)),
        reboot_msg: None,
        command: None,
        actions: Some(
            RESTART_DELAYS_S
                .iter()
                .map(|d| ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(*d),
                })
                .collect(),
        ),
    })
    .map_err(|e| format!("failure actions: {e}"))?;
    s.set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| format!("failure actions flag: {e}"))?;
    Ok(format!(
        "restart after {} s, reset after {} s, also on error exits",
        RESTART_DELAYS_S.map(|d| d.to_string()).join("/"),
        FAILURE_RESET_S
    ))
}

// MARK: login items

fn remove_run_value(root: HKEY, prefix: &str, exe: &Path) -> Result<bool, String> {
    let run = format!("{prefix}{RUN_KEY}");
    let Some(k) = open(root, &run, KEY_QUERY_VALUE | KEY_SET_VALUE) else {
        return Ok(false);
    };
    let Some(cmd) = read_string(&k, RUN_VALUE) else {
        return Ok(false);
    };
    if !install::run_command_starts(&cmd, exe) {
        return Ok(false); // a Thermo from elsewhere (e.g. a development build): not ours
    }
    let n = wide(RUN_VALUE);
    let r = unsafe { RegDeleteValueW(k.0, PCWSTR(n.as_ptr())) };
    if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
        return Err(format!("delete {run}\\{RUN_VALUE}: error {}", r.0));
    }
    if let Some(a) = open(root, &format!("{prefix}{RUN_APPROVED_KEY}"), KEY_SET_VALUE) {
        unsafe {
            let _ = RegDeleteValueW(a.0, PCWSTR(n.as_ptr()));
        }
    }
    Ok(true)
}

/// Deletes `Run\Thermo` values that start the uninstalled Thermo.exe: in every user hive that is
/// loaded now (signed-in users) and in HKLM. Hives of signed-out users are not loaded; a stale
/// value there is ignored by Windows (the program is gone) — see Docs/WINDOWS-INSTALL.md.
fn remove_login_items(exe: &Path) -> Result<String, String> {
    let mut removed = Vec::new();
    if remove_run_value(HKEY_LOCAL_MACHINE, "", exe)? {
        removed.push("HKLM".to_string());
    }
    for i in 0..1024u32 {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                HKEY_USERS,
                i,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut n,
                None,
                None,
                None,
                None,
            )
        } != ERROR_SUCCESS
        {
            break;
        }
        let sid = String::from_utf16_lossy(&buf[..n as usize]);
        if !addable_user_sid(&sid) {
            continue; // `_Classes` hives, service accounts, .DEFAULT
        }
        if remove_run_value(HKEY_USERS, &format!("{sid}\\"), exe)? {
            removed.push(sid.clone());
        }
        if let Some(k) = open(HKEY_USERS, &format!("{sid}\\{USER_KEY}"), KEY_SET_VALUE) {
            let n = wide(LOGIN_DECIDED_VALUE);
            unsafe {
                let _ = RegDeleteValueW(k.0, PCWSTR(n.as_ptr()));
            }
        }
    }
    Ok(if removed.is_empty() {
        "none found".into()
    } else {
        format!("removed from {}", removed.join(", "))
    })
}

// MARK: files

/// Deletes a directory tree without following junctions or symbolic links (std's `remove_dir_all`
/// removes a link, never its target). Missing = fine.
fn remove_tree(dir: &Path) -> Result<String, String> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok("not present".into()),
        Err(e) => Err(e.to_string()),
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
            // A link or file where our folder should be: remove only the entry itself.
            std::fs::remove_dir(dir)
                .or_else(|_| std::fs::remove_file(dir))
                .map(|_| "removed (link)".into())
                .map_err(|e| e.to_string())
        }
        Ok(_) => std::fs::remove_dir_all(dir)
            .map(|_| "removed".into())
            .map_err(|e| e.to_string()),
    }
}

/// `%ProgramData%\Thermo\Logs` (then `%ProgramData%\Thermo` when empty). The directories are
/// first secured exactly as the service does, so nothing a user planted can redirect the delete.
fn purge_logs_dir() -> Result<String, String> {
    let dir = super::logfile::log_dir()?;
    if !dir.exists() {
        return Ok("not present".into());
    }
    let (dir, held) = super::logfile::secure_log_dirs()?;
    drop(held); // release our own handles, or the directories cannot be removed
    let r = remove_tree(&dir)?;
    if let Some(parent) = dir.parent() {
        let _ = std::fs::remove_dir(parent); // only when empty
    }
    Ok(format!("{}: {r}", dir.display()))
}

// MARK: PawnIO (optional feature)

/// `WinVerifyTrust` (Authenticode, whole chain to a trusted root; revocation from the cache only,
/// so an offline install still works — the pinned SHA-256 already fixes the exact bytes).
fn authenticode_valid(path: &Path) -> Result<(), String> {
    use windows::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
        WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };
    let w = wide(&path.display().to_string());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(w.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let r = unsafe {
        WinVerifyTrust(
            windows::Win32::Foundation::HWND(-1isize as *mut _), // INVALID_HANDLE_VALUE: no UI
            &mut action,
            &mut data as *mut _ as *mut _,
        )
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe {
        let _ = WinVerifyTrust(
            windows::Win32::Foundation::HWND(-1isize as *mut _),
            &mut action,
            &mut data as *mut _ as *mut _,
        );
    }
    if r == 0 {
        Ok(())
    } else {
        Err(format!("Authenticode check failed (0x{:08x})", r as u32))
    }
}

fn installed_pawnio() -> Option<String> {
    open(
        HKEY_LOCAL_MACHINE,
        install::PAWNIO_UNINSTALL_KEY,
        KEY_QUERY_VALUE,
    )
    .and_then(|k| read_string(&k, "DisplayVersion"))
}

/// Verifies the bundled setup (pinned SHA-256, then Authenticode), then installs PawnIO unless a
/// version at least as new is installed. The setup runs from `%ProgramFiles%\Thermo\pawnio`
/// (administrators only). PawnIO is never uninstalled by Thermo.
fn pawnio(setup: &Path) -> Result<String, String> {
    let bytes = std::fs::read(setup).map_err(|e| format!("{}: {e}", setup.display()))?;
    let hash = thermo_sys::windows::pawnio::sha256(&bytes)?;
    if !hash.eq_ignore_ascii_case(install::PAWNIO_SETUP_SHA256) {
        return Err(format!(
            "{} has SHA-256 {hash}, expected the pinned {} (PawnIO {}); not run",
            setup.display(),
            install::PAWNIO_SETUP_SHA256,
            install::PAWNIO_SETUP_VERSION
        ));
    }
    authenticode_valid(setup)?;
    if let Some(v) = installed_pawnio() {
        if install::version_at_least(&v, install::PAWNIO_SETUP_VERSION) {
            return Ok(format!(
                "setup verified (SHA-256, Authenticode); PawnIO {v} is already installed, not run"
            ));
        }
    }
    let status = std::process::Command::new(setup)
        .args(install::PAWNIO_SETUP_ARGS)
        .status()
        .map_err(|e| format!("start {}: {e}", setup.display()))?;
    match status.code() {
        Some(0) => Ok(format!(
            "installed PawnIO {} (verified setup, exit 0)",
            install::PAWNIO_SETUP_VERSION
        )),
        Some(3010) => Ok(format!(
            "installed PawnIO {} (exit 3010: restart Windows to finish)",
            install::PAWNIO_SETUP_VERSION
        )),
        other => Err(format!("PawnIO setup failed (exit {other:?})")),
    }
}

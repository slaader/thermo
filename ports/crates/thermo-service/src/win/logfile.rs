//! The service log, `%ProgramData%\Thermo\Logs\thermo-service.log` (rotated to `.log.1` at 4 MiB).
//!
//! Writing as SYSTEM into `%ProgramData%` needs care: ordinary users may create folders there and
//! own them (CREATOR OWNER), so a user could pre-create `Thermo` or `Logs`, plant a junction, or a
//! hard link named like the log file, and make SYSTEM write somewhere else. Before the first write
//! the service therefore, for each of the two levels:
//! 1. opens it **without following reparse points** and refuses one that is a junction/symlink or
//!    not a directory,
//! 2. sets owner Administrators and the protected DACL [`LOG_DIR_SDDL`] on that handle (SYSTEM +
//!    Administrators full, Users read; `SeRestore`/`SeTakeOwnership` are enabled for this, so a DACL
//!    the pre-creating user locked down is no obstacle),
//! 3. keeps the handle open **without `FILE_SHARE_DELETE`** for the life of the process, so the
//!    directory cannot be renamed and replaced afterwards.
//!
//! The log file itself is opened without following reparse points and must have one link and a
//! SYSTEM/Administrators owner; anything else (left from before the directory was secured) is
//! deleted — which removes only that directory entry — and created anew.

use crate::install::{LOG_DIR_SDDL, LOG_FILE, LOG_MAX_BYTES, LOG_SUBDIRS};
use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thermo_sys::windows::util::{wide, OwnedHandle, SecurityDescriptor};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, LUID};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    LookupPrivilegeValueW, ACL, DACL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, DeleteFileW, GetFileInformationByHandle, MoveFileExW,
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, FILE_APPEND_DATA, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING,
    OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

/// `%ProgramData%` from the shell (not the environment, which the caller controls in tests).
pub fn program_data() -> Result<PathBuf, String> {
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("SHGetKnownFolderPath(ProgramData): {e}"))?;
        let s = p.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// `%ProgramData%\Thermo\Logs`.
pub fn log_dir() -> Result<PathBuf, String> {
    let mut p = program_data()?;
    for s in LOG_SUBDIRS {
        p.push(s);
    }
    Ok(p)
}

fn enable_privileges(names: &[&str]) {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .is_err()
        {
            return;
        }
        let token = OwnedHandle(token);
        for n in names {
            let w = wide(n);
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(w.as_ptr()), &mut luid).is_err() {
                continue;
            }
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token.raw(), false, Some(&tp), 0, None, None);
        }
    }
}

fn file_info(h: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, String> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(h, &mut info) }
        .map_err(|e| format!("GetFileInformationByHandle: {e}"))?;
    Ok(info)
}

/// Opens `path` (an existing directory) without following a reparse point, refuses anything but a
/// plain directory, and replaces its owner and DACL. The returned handle must stay open.
pub fn secure_dir(path: &Path) -> Result<OwnedHandle, String> {
    enable_privileges(&[
        "SeRestorePrivilege",
        "SeTakeOwnershipPrivilege",
        "SeBackupPrivilege",
    ]);
    let sd = SecurityDescriptor::from_sddl(LOG_DIR_SDDL)?;
    let w = wide(&path.display().to_string());
    // Create with the final security descriptor when missing (no window with inherited rights).
    unsafe {
        let sa = sd.attributes();
        if CreateDirectoryW(PCWSTR(w.as_ptr()), Some(&sa)).is_err()
            && GetLastError() != ERROR_ALREADY_EXISTS
        {
            return Err(format!(
                "create {}: {}",
                path.display(),
                windows::core::Error::from_thread()
            ));
        }
    }
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            (READ_CONTROL | WRITE_DAC | WRITE_OWNER).0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|e| format!("open {}: {e}", path.display()))?;
    let h = OwnedHandle(h);
    let info = file_info(h.raw())?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(format!(
            "{} is a junction or symbolic link; refusing to write the service log through it",
            path.display()
        ));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
        return Err(format!("{} is not a directory", path.display()));
    }
    unsafe {
        let psd = PSECURITY_DESCRIPTOR(sd.attributes().lpSecurityDescriptor);
        let mut owner = PSID::default();
        let mut defaulted = windows::core::BOOL(0);
        GetSecurityDescriptorOwner(psd, &mut owner, &mut defaulted)
            .map_err(|e| format!("owner: {e}"))?;
        let mut present = windows::core::BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(psd, &mut present, &mut dacl, &mut defaulted)
            .map_err(|e| format!("dacl: {e}"))?;
        let r = SetSecurityInfo(
            h.raw(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            Some(owner),
            None,
            Some(dacl),
            None,
        );
        if r.is_err() {
            return Err(format!("set security on {}: error {}", path.display(), r.0));
        }
    }
    Ok(h)
}

/// `%ProgramData%\Thermo` then `…\Logs`, each secured; handles kept by the caller.
pub fn secure_log_dirs() -> Result<(PathBuf, Vec<OwnedHandle>), String> {
    let mut p = program_data()?;
    let mut held = Vec::new();
    for s in LOG_SUBDIRS {
        p.push(s);
        held.push(secure_dir(&p)?);
    }
    Ok((p, held))
}

fn owner_sid(h: HANDLE) -> Option<String> {
    unsafe {
        let mut owner = PSID::default();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let r = GetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut sd),
        );
        if r.is_err() {
            return None;
        }
        let s = super::security::sid_to_string(owner);
        let _ =
            windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(sd.0)));
        s
    }
}

fn open_raw(
    path: &Path,
    disposition: windows::Win32::Storage::FileSystem::FILE_CREATION_DISPOSITION,
) -> Result<HANDLE, String> {
    let w = wide(&path.display().to_string());
    unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_APPEND_DATA.0 | READ_CONTROL.0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ,
            None,
            disposition,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|e| format!("open {}: {e}", path.display()))
}

/// Opens the log for appending; a file that is a link, has several names, or is not owned by SYSTEM
/// or Administrators is replaced by a new one.
fn open_log(path: &Path) -> Result<std::fs::File, String> {
    let h = open_raw(path, OPEN_ALWAYS)?;
    let ok = file_info(h)
        .map(|i| {
            i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
                && i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
                && i.nNumberOfLinks == 1
        })
        .unwrap_or(false)
        && owner_sid(h).is_some_and(|o| o == "S-1-5-18" || o == "S-1-5-32-544");
    let h = if ok {
        h
    } else {
        unsafe {
            let _ = CloseHandle(h);
            let w = wide(&path.display().to_string());
            DeleteFileW(PCWSTR(w.as_ptr()))
                .map_err(|e| format!("remove untrusted {}: {e}", path.display()))?;
        }
        open_raw(path, CREATE_NEW)?
    };
    Ok(unsafe { std::fs::File::from_raw_handle(h.0 as _) })
}

struct Sink {
    path: PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    _dirs: Vec<OwnedHandle>,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Service mode: secure the directories and send [`write`] there from now on.
pub fn init() -> Result<PathBuf, String> {
    let (dir, dirs) = secure_log_dirs()?;
    let path = dir.join(LOG_FILE);
    let file = open_log(&path)?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    if let Ok(mut s) = SINK.lock() {
        *s = Some(Sink {
            path: path.clone(),
            file: Some(file),
            written,
            _dirs: dirs,
        });
    }
    Ok(path)
}

/// `thermo-service.log` → `thermo-service.log.1` (replacing the previous generation), new file.
fn rotate(sink: &mut Sink) {
    sink.file = None; // closed: the rename needs no open handle on it
    let old = sink.path.with_extension("log.1");
    let (from, to) = (
        wide(&sink.path.display().to_string()),
        wide(&old.display().to_string()),
    );
    let renamed = unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .is_ok();
    sink.file = open_log(&sink.path).ok();
    sink.written = match (&sink.file, renamed) {
        (Some(_), true) => 0,
        (Some(f), false) => f.metadata().map(|m| m.len()).unwrap_or(0),
        (None, _) => 0,
    };
}

/// Appends one line to the service log; `false` when no log file is active (console mode).
pub fn write(line: &str) -> bool {
    let Ok(mut guard) = SINK.lock() else {
        return false;
    };
    let Some(sink) = guard.as_mut() else {
        return false;
    };
    if sink.written + line.len() as u64 + 2 > LOG_MAX_BYTES {
        rotate(sink);
    }
    let Some(f) = sink.file.as_mut() else {
        return false;
    };
    let ok = writeln!(f, "{line}").is_ok();
    sink.written += line.len() as u64 + 2;
    ok
}

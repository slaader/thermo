//! Who may write what the updater trusts (Windows).
//!
//! * The store `%ProgramData%\Thermo\Updates` gets owner Administrators and the protected DACL
//!   [`STORE_SDDL`] (SYSTEM and Administrators only) on a handle opened **without following reparse
//!   points**; the handle is kept open without `FILE_SHARE_DELETE` for the life of the process, so the
//!   directory cannot be renamed and replaced afterwards. `%ProgramData%` lets ordinary users create
//!   folders (and own them), so a pre-created `Thermo` or `Updates` is taken over the same way as the
//!   service log directory (`win::logfile`), and the parent gets the log directory's DACL.
//! * The trusted keys file and the install directory must not be writable by anyone but SYSTEM,
//!   Administrators and TrustedInstaller ([`admin_only`]).

use std::path::Path;
use thermo_core::trust;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SetSecurityInfo, SE_FILE_OBJECT, SE_OBJECT_TYPE, SE_REGISTRY_KEY,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, AdjustTokenPrivileges, GetAce, GetAclInformation,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, LookupPrivilegeValueW,
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
    LUID_AND_ATTRIBUTES, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL, SYNCHRONIZE, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
    KEY_WOW64_64KEY, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// SYSTEM and Administrators only (inherited by everything inside).
pub const STORE_SDDL: &str = "O:BAG:SYD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// `%ProgramData%\Thermo`: the service log directory's DACL (phase 3a `LOG_DIR_SDDL`).
pub const DATA_SDDL: &str = "O:BAG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";

use thermo_core::trust::{ADMINS, SYSTEM, TRUSTED_INSTALLER};
// GENERIC_WRITE

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn path_wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// An open handle (closed on drop).
pub struct Handle(pub HANDLE);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct Sd(PSECURITY_DESCRIPTOR);
impl Drop for Sd {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0 as _) };
        }
    }
}

fn sd_from_sddl(sddl: &str) -> Result<Sd, String> {
    let w = wide(sddl);
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!(
            "security descriptor {sddl}: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Sd(sd))
}

fn enable_privileges(names: &[&str]) {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return;
        }
        let token = Handle(token);
        for n in names {
            let w = wide(n);
            let mut tp: TOKEN_PRIVILEGES = std::mem::zeroed();
            tp.PrivilegeCount = 1;
            if LookupPrivilegeValueW(std::ptr::null(), w.as_ptr(), &mut tp.Privileges[0].Luid) == 0
            {
                continue;
            }
            tp.Privileges[0] = LUID_AND_ATTRIBUTES {
                Luid: tp.Privileges[0].Luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            };
            AdjustTokenPrivileges(
                token.0,
                0,
                &tp,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
}

fn info(h: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, String> {
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(h, &mut i) } == 0 {
        return Err(format!(
            "GetFileInformationByHandle: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(i)
}

/// Creates (with the final security descriptor) or takes over `path`, refusing a reparse point or a
/// non-directory; sets owner and the protected DACL of `sddl` on the opened handle. Keep the handle.
pub fn secure_dir(path: &Path, sddl: &str) -> Result<Handle, String> {
    enable_privileges(&[
        "SeRestorePrivilege",
        "SeTakeOwnershipPrivilege",
        "SeBackupPrivilege",
    ]);
    let sd = sd_from_sddl(sddl)?;
    let w = path_wide(path);
    unsafe {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        if CreateDirectoryW(w.as_ptr(), &sa) == 0 && GetLastError() != ERROR_ALREADY_EXISTS {
            return Err(format!(
                "create {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        let h = CreateFileW(
            w.as_ptr(),
            READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(format!(
                "open {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        let h = Handle(h);
        let i = info(h.0)?;
        if i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "{} is a junction or symbolic link; refusing to use it",
                path.display()
            ));
        }
        if i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(format!("{} is not a directory", path.display()));
        }
        let mut owner: PSID = std::ptr::null_mut();
        let mut defaulted = 0;
        GetSecurityDescriptorOwner(sd.0, &mut owner, &mut defaulted);
        let mut present = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted);
        let r = SetSecurityInfo(
            h.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        );
        if r != 0 {
            return Err(format!("set security on {}: error {r}", path.display()));
        }
        Ok(h)
    }
}

/// What is at `path`, looked at without following a reparse point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub reparse: bool,
    pub dir: bool,
    pub links: u32,
    /// Owner is SYSTEM, Administrators, TrustedInstaller (or the simulation user).
    pub owner_trusted: bool,
}

/// None = nothing there (or not openable).
pub fn entry(path: &Path, extra: Option<&str>) -> Option<Entry> {
    let w = path_wide(path);
    unsafe {
        let h = CreateFileW(
            w.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | 0x4,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let h = Handle(h);
        let i = info(h.0).ok()?;
        let mut owner: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let r = GetSecurityInfo(
            h.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        let sd = Sd(sd);
        let owner_s = if r == 0 {
            sid_string(owner).unwrap_or_default()
        } else {
            String::new()
        };
        drop(sd);
        Some(Entry {
            reparse: i.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            dir: i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            links: i.nNumberOfLinks,
            owner_trusted: [SYSTEM, ADMINS, TRUSTED_INSTALLER].contains(&owner_s.as_str())
                || (Some(owner_s.as_str()) == extra && !owner_s.is_empty()),
        })
    }
}

/// Removes something somebody else planted at `path`: a link is removed as a link (never
/// followed), a foreign directory tree (after taking it over) with `remove_dir_all`, which does not
/// follow links either.
pub fn remove_planted(path: &Path) -> Result<(), String> {
    match entry(path, None) {
        None => Ok(()),
        Some(e) if e.reparse && e.dir => {
            std::fs::remove_dir(path).map_err(|x| format!("{}: {x}", path.display()))
        }
        Some(e) if e.dir => {
            drop(secure_dir(path, STORE_SDDL)?);
            std::fs::remove_dir_all(path).map_err(|x| format!("{}: {x}", path.display()))
        }
        Some(_) => std::fs::remove_file(path).map_err(|x| format!("{}: {x}", path.display())),
    }
}

fn sid_string(sid: PSID) -> Option<String> {
    unsafe {
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        Some(out)
    }
}

/// Owner SID and DACL entries of the object behind `h` (`kind`: `SE_FILE_OBJECT` or
/// `SE_REGISTRY_KEY`); a null DACL is `None`.
fn security(
    h: HANDLE,
    kind: SE_OBJECT_TYPE,
    what: &str,
) -> Result<(String, Option<Vec<trust::Ace>>), String> {
    unsafe {
        let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let r = GetSecurityInfo(
            h,
            kind,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        );
        if r != 0 {
            return Err(format!("{what}: GetSecurityInfo error {r}"));
        }
        let _sd = Sd(sd);
        let owner = sid_string(owner).unwrap_or_default();
        if dacl.is_null() {
            return Ok((owner, None));
        }
        let mut ai: ACL_SIZE_INFORMATION = std::mem::zeroed();
        if GetAclInformation(
            dacl,
            (&mut ai as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        ) == 0
        {
            return Err(format!("{what}: GetAclInformation failed"));
        }
        let mut aces = Vec::with_capacity(ai.AceCount as usize);
        for i in 0..ai.AceCount {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            if GetAce(dacl, i, &mut ace) == 0 {
                return Err(format!("{what}: GetAce failed"));
            }
            let header = *(ace as *const ACE_HEADER);
            // ACCESS_ALLOWED_ACE and ACCESS_DENIED_ACE share this layout.
            let (mask, sid) = if header.AceType <= 1 {
                let a = ace as *const ACCESS_ALLOWED_ACE;
                let sid = std::ptr::addr_of!((*a).SidStart) as PSID;
                ((*a).Mask, sid_string(sid).unwrap_or_default())
            } else {
                (0, String::new())
            };
            aces.push(trust::Ace {
                kind: header.AceType,
                flags: header.AceFlags,
                mask,
                sid,
            });
        }
        Ok((owner, Some(aces)))
    }
}

/// `path` (a file or directory, not a reparse point) is owned by SYSTEM, Administrators or
/// TrustedInstaller (or `extra`) and no allow entry gives anyone else a write right
/// (`thermo_core::trust::verdict` with `FILE_WRITE`). Inherit-only entries are ignored.
pub fn admin_only(path: &Path, extra: Option<&str>) -> Result<(), String> {
    let w = path_wide(path);
    let what = path.display().to_string();
    unsafe {
        let h = CreateFileW(
            w.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | 0x4,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(format!("{what}: {}", std::io::Error::last_os_error()));
        }
        let h = Handle(h);
        if info(h.0)?.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!("{what} is a link"));
        }
        let (owner, dacl) = security(h.0, SE_FILE_OBJECT, &what)?;
        trust::verdict(&what, &owner, dacl.as_deref(), trust::FILE_WRITE, extra)
    }
}

/// Opens every object of `chain` (`thermo_core::trust::launch_chain`: the volume root down to the
/// executable) with [`hold`] and checks each on its own handle: owner/DACL by its rule (review
/// round 2, finding 7). While the returned handles are open nothing in the chain can be renamed,
/// deleted or replaced (and the executable not written). Hold them until the launched process has
/// been created.
pub fn pin_chain(chain: &[(String, u32)]) -> Result<Vec<Handle>, String> {
    let mut pins = Vec::with_capacity(chain.len());
    for (i, (path, mask)) in chain.iter().enumerate() {
        let h = hold(path, i + 1 == chain.len())?;
        let (owner, dacl) = security(h.0, SE_FILE_OBJECT, path)?;
        trust::verdict(path, &owner, dacl.as_deref(), *mask, None)?;
        pins.push(h);
    }
    Ok(pins)
}

/// Opens `path` without following a reparse point and **without `FILE_SHARE_DELETE`**, with a data
/// right so that share mode binds (the executable, `file`, also without `FILE_SHARE_WRITE`): while
/// the handle is open the object cannot be renamed, deleted or replaced. Refuses a link and the
/// wrong kind of object (a directory unless `file`).
pub fn hold(path: &str, file: bool) -> Result<Handle, String> {
    let w = wide(path);
    let share = if file {
        FILE_SHARE_READ
    } else {
        FILE_SHARE_READ | FILE_SHARE_WRITE
    };
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_READ_DATA | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(format!(
            "{path}: cannot hold it ({})",
            std::io::Error::last_os_error()
        ));
    }
    let h = Handle(h);
    let attributes = info(h.0)?.dwFileAttributes;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("{path} is a link"));
    }
    if (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) == file {
        return Err(format!("{path}: not the expected kind of object"));
    }
    Ok(h)
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// A `REG_SZ` value of an `HKLM` key whose owner and DACL let only SYSTEM, Administrators and
/// TrustedInstaller change it (`trust::KEY_WRITE`), read on the same verified handle.
fn trusted_value(subkey: &str, value: &str) -> Result<String, String> {
    let what = format!("HKLM\\{subkey}");
    unsafe {
        let mut k: HKEY = std::ptr::null_mut();
        let r = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(subkey).as_ptr(),
            0,
            KEY_QUERY_VALUE | READ_CONTROL | KEY_WOW64_64KEY,
            &mut k,
        );
        if r != 0 {
            return Err(format!("{what}: cannot open it ({r})"));
        }
        let key = Key(k);
        let (owner, dacl) = security(key.0 as HANDLE, SE_REGISTRY_KEY, &what)?;
        trust::verdict(&what, &owner, dacl.as_deref(), trust::KEY_WRITE, None)?;
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            key.0,
            std::ptr::null(),
            wide(value).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        );
        if r != 0 {
            return Err(format!("{what}\\{value}: cannot read it ({r})"));
        }
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        Ok(String::from_utf16_lossy(&buf[..n]))
    }
}

/// `HKLM\SOFTWARE\Thermo\InstallDir` and `HKLM\…\CurrentVersion\ProgramFilesDir`, each from a key
/// verified to be changeable by administrators only (review round 2, finding 7).
pub fn trusted_install_locations() -> Result<(String, String), String> {
    Ok((
        trusted_value(r"SOFTWARE\Thermo", "InstallDir")?,
        trusted_value(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion",
            "ProgramFilesDir",
        )?,
    ))
}

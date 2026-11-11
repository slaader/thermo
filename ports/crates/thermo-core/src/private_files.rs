//! `PrivateFiles` from `Sources/ThermoApp/Sharing.swift`: the private sharing directory with
//! `config.json`, `accounts.json` (+ `accounts.lock`) and the TLS identity folder.
//!
//! Default roots: Windows `%APPDATA%\Thermo\Sharing`, Linux `$XDG_CONFIG_HOME/thermo/Sharing`
//! (`~/.config/thermo/Sharing`), macOS `~/Library/Application Support/Thermo/Sharing` (the Mac app's
//! own directory: only for tests against copies). On Unix the directory is 0700 and files 0600 (the
//! Mac's `chmod` rules). On Windows the directory and every secret file get an explicit protected
//! DACL (inheritance off) that grants only the current user and SYSTEM; a broader one is repaired on
//! use, and anything that cannot be made private is refused (see [`ensure_private_file`]).

use crate::accounts::{new_record, random_bytes};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use thermo_wire::{AccountFile, ShareConfig, WireError};

/// Largest file `boundedRead` accepts (64 KiB).
pub const MAX_FILE: usize = 65_536;

/// Error of a private-file operation.
#[derive(Debug)]
pub enum FileError {
    Io(io::Error),
    Wire(WireError),
    Json(serde_json::Error),
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Io(e) => write!(f, "{e}"),
            FileError::Wire(e) => write!(f, "{e}"),
            FileError::Json(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for FileError {}
impl From<io::Error> for FileError {
    fn from(e: io::Error) -> Self {
        FileError::Io(e)
    }
}
impl From<WireError> for FileError {
    fn from(e: WireError) -> Self {
        FileError::Wire(e)
    }
}
impl From<serde_json::Error> for FileError {
    fn from(e: serde_json::Error) -> Self {
        FileError::Json(e)
    }
}

/// The platform's default private sharing directory.
pub fn default_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Thermo").join("Sharing"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/Thermo/Sharing"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("thermo").join("Sharing"))
    }
}

/// `WidgetFiles.boundedRead`: at most 64 KiB, larger files are `Oversized`.
pub fn bounded_read(path: &Path) -> Result<Vec<u8>, FileError> {
    let mut f = File::open(path)?;
    let mut data = Vec::new();
    Read::take(&mut f, MAX_FILE as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_FILE {
        return Err(WireError::Oversized.into());
    }
    Ok(data)
}

/// Writes atomically (temp file + rename) with owner-only permissions.
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), FileError> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(".{name}.{}.tmp", crate::accounts::new_uuid()));
    let result = (|| {
        let mut f = private_options().open(&temp)?;
        // Windows: the protected DACL goes on before any secret byte is written; rename keeps it.
        #[cfg(windows)]
        ensure_private_file(&temp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)?;
        ensure_private_file(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(Into::into)
}

fn private_options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    o
}

/// Makes `path` a private directory, like the Mac's `chmod 0700`: Unix mode 0700; Windows a
/// protected DACL (no inherited entries) granting only the current user and SYSTEM, inherited by
/// new children. An already private directory is left untouched; one that cannot be made private
/// is an error (`PermissionDenied`), so callers fail closed.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        win::ensure(path, true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Makes `path` a private file, like the Mac's `chmod 0600`: Unix mode 0600; Windows a protected
/// DACL granting only the current user and SYSTEM, with the user as owner. A file whose DACL grants
/// anyone else (for example inherited from a broader parent, or moved in with its own ACL) is
/// repaired; if it cannot be repaired it is refused (`PermissionDenied`) and must not be read.
pub fn ensure_private_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        win::ensure(path, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// True when only the owner can use `path`: Unix no group/other bits; Windows owner = current
/// user, a protected DACL, and no allow entry for anyone but the current user and SYSTEM.
pub fn is_private(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(fs::metadata(path)?.permissions().mode() & 0o077 == 0)
    }
    #[cfg(windows)]
    {
        Ok(win::inspect(path)?.private())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(true)
    }
}

/// Windows DACL handling for the private sharing directory (`%APPDATA%\Thermo\Sharing`).
///
/// Granted: the current user (the process token's user) and SYSTEM, full control. Administrators
/// are deliberately not granted: the Mac's 0700/0600 does not give the admin group access either,
/// and SYSTEM (= root) plus an administrator's take-ownership privilege already cover recovery.
#[cfg(windows)]
pub(crate) mod win {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, AddAccessAllowedAceEx, CreateWellKnownSid, EqualSid, GetAce,
        GetAclInformation, GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation,
        InitializeAcl, TokenUser, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        ACL_REVISION, ACL_SIZE_INFORMATION, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
        OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY,
        TOKEN_USER, WELL_KNOWN_SID_TYPE,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;

    /// An owned, 4-byte aligned SID.
    pub struct Sid(Vec<u32>);

    impl Sid {
        pub fn ptr(&self) -> PSID {
            self.0.as_ptr() as PSID
        }
        fn len(&self) -> u32 {
            unsafe { GetLengthSid(self.ptr()) }
        }
        fn equals(&self, other: PSID) -> bool {
            !other.is_null() && unsafe { EqualSid(self.ptr(), other) } != 0
        }
        /// Copies a SID owned by someone else.
        unsafe fn copy(sid: PSID) -> Sid {
            let n = GetLengthSid(sid) as usize;
            let mut buf = vec![0u32; n.div_ceil(4)];
            std::ptr::copy_nonoverlapping(sid as *const u8, buf.as_mut_ptr() as *mut u8, n);
            Sid(buf)
        }
        pub fn well_known(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Sid> {
            let mut buf = vec![0u32; (SECURITY_MAX_SID_SIZE as usize).div_ceil(4)];
            let mut size = SECURITY_MAX_SID_SIZE;
            if unsafe { CreateWellKnownSid(kind, null_mut(), buf.as_mut_ptr() as PSID, &mut size) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Sid(buf))
        }
        /// The user of this process's token.
        pub fn current_user() -> io::Result<Sid> {
            unsafe {
                let mut token: HANDLE = null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut len = 0u32;
                GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
                let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
                let ok =
                    GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
                let err = io::Error::last_os_error();
                CloseHandle(token);
                if ok == 0 {
                    return Err(err);
                }
                Ok(Sid::copy((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid))
            }
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// The parts of a security descriptor that decide privacy.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Inspection {
        pub owner_is_user: bool,
        pub protected: bool,
        /// Non-null DACL whose allow entries name only the current user or SYSTEM (deny entries
        /// only take access away; any other entry type counts as foreign).
        pub only_private_entries: bool,
    }

    impl Inspection {
        pub fn private(&self) -> bool {
            self.owner_is_user && self.protected && self.only_private_entries
        }
    }

    pub fn inspect(path: &Path) -> io::Result<Inspection> {
        let (user, system) = (Sid::current_user()?, Sid::well_known(WinLocalSystemSid)?);
        let name = wide(path);
        let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) =
            (null_mut(), null_mut(), null_mut());
        let rc = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let result = unsafe {
            let mut control = 0u16;
            let mut revision = 0u32;
            let protected = GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
                && control & SE_DACL_PROTECTED != 0;
            let mut only = !dacl.is_null();
            if only {
                let mut info: ACL_SIZE_INFORMATION = std::mem::zeroed();
                only = GetAclInformation(
                    dacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                ) != 0;
                for i in 0..if only { info.AceCount } else { 0 } {
                    let mut ace: *mut core::ffi::c_void = null_mut();
                    if GetAce(dacl, i, &mut ace) == 0 {
                        only = false;
                        break;
                    }
                    let header = *(ace as *const ACE_HEADER);
                    match header.AceType {
                        ACCESS_DENIED_ACE_TYPE => {}
                        ACCESS_ALLOWED_ACE_TYPE => {
                            let sid = std::ptr::addr_of_mut!(
                                (*(ace as *mut ACCESS_ALLOWED_ACE)).SidStart
                            ) as PSID;
                            if !(user.equals(sid) || system.equals(sid)) {
                                only = false;
                            }
                        }
                        _ => only = false,
                    }
                }
            }
            Inspection {
                owner_is_user: user.equals(owner),
                protected,
                only_private_entries: only,
            }
        };
        unsafe { LocalFree(sd) };
        Ok(result)
    }

    /// Replaces the DACL of `path` with a protected one made of `entries` (sid, access mask, ACE
    /// flags) and, when given, sets the owner.
    pub fn set_dacl(
        path: &Path,
        entries: &[(&Sid, u32, u32)],
        owner: Option<&Sid>,
    ) -> io::Result<()> {
        let size = std::mem::size_of::<ACL>()
            + entries
                .iter()
                .map(|(sid, _, _)| {
                    std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>()
                        + sid.len() as usize
                })
                .sum::<usize>();
        let mut buf = vec![0u32; size.div_ceil(4)];
        let acl = buf.as_mut_ptr() as *mut ACL;
        unsafe {
            if InitializeAcl(acl, (buf.len() * 4) as u32, ACL_REVISION) == 0 {
                return Err(io::Error::last_os_error());
            }
            for (sid, mask, flags) in entries {
                if AddAccessAllowedAceEx(acl, ACL_REVISION, *flags, *mask, sid.ptr()) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        let mut info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if owner.is_some() {
            info |= OWNER_SECURITY_INFORMATION;
        }
        let name = wide(path);
        let rc = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                info,
                owner.map_or(null_mut(), Sid::ptr),
                null_mut(),
                acl,
                std::ptr::null(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    #[cfg(test)]
    thread_local! {
        /// Fail-injection point for tests: the repair step fails.
        pub static FAIL_REPAIR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Check → repair → check again; fail closed.
    pub fn ensure(path: &Path, dir: bool) -> io::Result<()> {
        let before = inspect(path)?;
        if before.private() {
            return Ok(());
        }
        let (user, system) = (Sid::current_user()?, Sid::well_known(WinLocalSystemSid)?);
        let flags = if dir {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        };
        let mut entries = vec![(&user, FILE_ALL_ACCESS, flags)];
        if !user.equals(system.ptr()) {
            entries.push((&system, FILE_ALL_ACCESS, flags));
        }
        let owner = (!before.owner_is_user).then_some(&user);
        let refused = |why: String| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} cannot be made private: {why}", path.display()),
            )
        };
        #[cfg(test)]
        if FAIL_REPAIR.with(|f| f.get()) {
            return Err(refused("injected repair failure".into()));
        }
        set_dacl(path, &entries, owner).map_err(|e| refused(e.to_string()))?;
        let after = inspect(path)?;
        if !after.private() {
            return Err(refused(format!("{after:?}")));
        }
        Ok(())
    }
}

/// One private sharing directory.
#[derive(Debug, Clone)]
pub struct PrivateDir {
    pub root: PathBuf,
}

impl PrivateDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        PrivateDir { root: root.into() }
    }

    /// Creates the directory and makes it private ([`ensure_private_dir`]: 0700 on Unix, a
    /// user + SYSTEM protected DACL on Windows). Fails when it cannot be made private.
    pub fn prepare(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        ensure_private_dir(&self.root)
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }
    pub fn accounts_path(&self) -> PathBuf {
        self.root.join("accounts.json")
    }
    /// `identity-v4` (key.pem + cert.der).
    pub fn identity_dir(&self) -> PathBuf {
        self.root.join("identity-v4")
    }
    /// Minute files live next to the sharing directory (`…/Thermo/History`).
    pub fn history_dir(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("History")
    }

    /// `PrivateFiles.load` without the GUI alert: a missing file is a fresh config with a new host
    /// UUID; an invalid one is an error (the caller must not overwrite it).
    pub fn load_config(&self) -> Result<ShareConfig, FileError> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(ShareConfig::new(crate::accounts::new_uuid()));
        }
        ensure_private_file(&path)?;
        let c: ShareConfig = serde_json::from_slice(&bounded_read(&path)?)?;
        c.validate()?;
        Ok(c)
    }

    /// `PrivateFiles.save`: drops seen times of removed tokens, writes atomically.
    pub fn save_config(&self, c: &ShareConfig) -> Result<(), FileError> {
        self.prepare()?;
        write_private(
            &self.config_path(),
            &serde_json::to_vec(&c.normalized_for_save())?,
        )
    }

    pub fn load_accounts(&self) -> Result<AccountFile, FileError> {
        let path = self.accounts_path();
        if !path.exists() {
            return Ok(AccountFile::default());
        }
        ensure_private_file(&path)?;
        let file: AccountFile = serde_json::from_slice(&bounded_read(&path)?)?;
        file.validate()?;
        Ok(file)
    }

    /// Read-modify-write of `accounts.json` under an exclusive lock on `accounts.lock` (the same
    /// flock the Mac CLI and app use, so they never interleave).
    pub fn update_accounts<T>(
        &self,
        change: impl FnOnce(&mut AccountFile) -> Result<T, FileError>,
    ) -> Result<T, FileError> {
        self.prepare()?;
        let mut o = OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let lock = o.open(self.root.join("accounts.lock"))?;
        lock.lock()?;
        let mut file = self.load_accounts()?;
        let result = change(&mut file)?;
        file.validate()?;
        write_private(&self.accounts_path(), &serde_json::to_vec(&file)?)?;
        drop(lock);
        Ok(result)
    }

    /// `PrivateFiles.setAccount`: adds or replaces (password change) an account.
    pub fn set_account(&self, username: &str, password: &str) -> Result<(), FileError> {
        let record =
            new_record(username, password, crate::clock::unix_now()).ok_or(WireError::Invalid)?;
        self.update_accounts(|file| {
            file.accounts.retain(|a| a.username != username);
            if file.accounts.len() >= AccountFile::LIMIT {
                return Err(WireError::Oversized.into());
            }
            file.accounts.push(record);
            Ok(())
        })
    }

    /// `PrivateFiles.removeAccount`: true when the account existed.
    pub fn remove_account(&self, username: &str) -> Result<bool, FileError> {
        self.update_accounts(|file| {
            let found = file.accounts.iter().any(|a| a.username == username);
            file.accounts.retain(|a| a.username != username);
            Ok(found)
        })
    }

    /// Random bytes (`PrivateFiles.random`).
    pub fn random(n: usize) -> Result<Vec<u8>, FileError> {
        random_bytes(n).map_err(|_| FileError::Wire(WireError::Invalid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_and_accounts() {
        let dir =
            std::env::temp_dir().join(format!("thermo-core-pf-{}", crate::accounts::new_uuid()));
        let p = PrivateDir::new(&dir);
        let mut c = p.load_config().unwrap();
        assert!(thermo_wire::util::is_uuid(&c.host_id));
        c.clients.insert("a".repeat(64), "x".into());
        c.token_seen = Some(
            [("a".repeat(64), 5.0), ("b".repeat(64), 6.0)]
                .into_iter()
                .collect(),
        );
        p.save_config(&c).unwrap();
        let back = p.load_config().unwrap();
        assert_eq!(back.token_seen.unwrap().len(), 1);
        p.update_accounts(|f| {
            f.accounts.push(
                crate::accounts::record("homehub", "password1", &[1; 16], 100_000, 5.0).unwrap(),
            );
            Ok(())
        })
        .unwrap();
        assert!(p.load_accounts().unwrap().record("homehub").is_some());
        assert!(p.remove_account("homehub").unwrap());
        assert!(!p.remove_account("homehub").unwrap());
        assert!(p.set_account("Bad", "password1").is_err());
        fs::write(p.config_path(), b"{}").unwrap();
        assert!(p.load_config().is_err());
        fs::write(p.config_path(), vec![b' '; MAX_FILE + 1]).unwrap();
        assert!(matches!(
            p.load_config(),
            Err(FileError::Wire(WireError::Oversized))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(p.accounts_path())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Test-only: a directory whose ACL also lets an ordinary group in, inherited by everything
    /// created below it (Windows: `BUILTIN\Users` full control via icacls; Unix: mode 0777).
    pub(crate) fn broad_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("thermo-{tag}-{}", crate::accounts::new_uuid()));
        fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&dir)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)F"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        }
        dir
    }

    pub(crate) fn make_broad_file(path: &Path, data: &[u8]) {
        fs::write(path, data).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        assert!(
            !is_private(path).unwrap(),
            "{} starts out broad",
            path.display()
        );
    }

    /// `icacls` of a path (printed for the report; Windows only).
    #[cfg(windows)]
    fn icacls(path: &Path) -> String {
        let out = std::process::Command::new("icacls")
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Review finding 5: a pre-existing Sharing directory and secret files with a broader inherited
    /// ACL are made private before anything is read or written, and new files are private too.
    #[test]
    fn broad_existing_directory_and_files_are_made_private() {
        let parent = broad_dir("pf-broad");
        let root = parent.join("Sharing");
        fs::create_dir_all(&root).unwrap();
        assert!(!is_private(&root).unwrap());
        let p = PrivateDir::new(&root);
        let mut c = ShareConfig::new(crate::accounts::new_uuid());
        c.clients.insert("a".repeat(64), "x".into());
        make_broad_file(&p.config_path(), &serde_json::to_vec(&c).unwrap());
        let record =
            crate::accounts::record("homehub", "password1", &[1; 16], 100_000, 5.0).unwrap();
        let mut file = AccountFile::default();
        file.accounts.push(record);
        make_broad_file(&p.accounts_path(), &serde_json::to_vec(&file).unwrap());

        // Loading repairs the existing files (the Mac chmods its secrets on use).
        assert_eq!(p.load_config().unwrap().clients.len(), 1);
        assert!(is_private(&p.config_path()).unwrap());
        assert!(p.load_accounts().unwrap().record("homehub").is_some());
        assert!(is_private(&p.accounts_path()).unwrap());
        // prepare (every save) repairs the directory; saved files are private.
        p.save_config(&c).unwrap();
        assert!(is_private(&root).unwrap());
        assert!(is_private(&p.config_path()).unwrap());
        p.set_account("mini", "password1").unwrap();
        assert!(is_private(&p.accounts_path()).unwrap());
        // A file created later in the repaired directory is private from creation (inheritance).
        let later = root.join("later.txt");
        fs::write(&later, b"x").unwrap();
        #[cfg(windows)]
        {
            let inspected = win::inspect(&later).unwrap();
            assert!(inspected.only_private_entries, "{inspected:?}");
            for path in [&root, &p.config_path(), &p.accounts_path()] {
                let text = icacls(path);
                println!("{text}");
                assert!(
                    !text.contains("S-1-5-32-545") && !text.contains("BUILTIN\\"),
                    "{text}"
                );
            }
        }
        fs::remove_dir_all(parent).unwrap();
    }

    /// Fail closed: a secret file whose ACL lets someone else in and that this process cannot
    /// repair is refused, never read. Windows: an `OWNER RIGHTS` entry takes away the owner's
    /// implicit WRITE_DAC, so the DACL cannot be replaced; Unix: chmod of a file of another owner
    /// fails the same way, but needs root to set up, so only Windows runs it.
    #[cfg(windows)]
    #[test]
    fn unrepairable_secret_file_is_refused() {
        use windows_sys::Win32::Security::{WinBuiltinUsersSid, WinCreatorOwnerRightsSid};
        let root =
            std::env::temp_dir().join(format!("thermo-pf-refuse-{}", crate::accounts::new_uuid()));
        let p = PrivateDir::new(&root);
        p.prepare().unwrap();
        let c = ShareConfig::new(crate::accounts::new_uuid());
        fs::write(p.config_path(), serde_json::to_vec(&c).unwrap()).unwrap();
        const READ: u32 = 0x0012_0089; // FILE_GENERIC_READ
        let users = win::Sid::well_known(WinBuiltinUsersSid).unwrap();
        let owner_rights = win::Sid::well_known(WinCreatorOwnerRightsSid).unwrap();
        win::set_dacl(
            &p.config_path(),
            &[(&users, READ, 0), (&owner_rights, READ, 0)],
            None,
        )
        .unwrap();
        println!("{}", icacls(&p.config_path()));
        println!("before: {:?}", win::inspect(&p.config_path()).unwrap());
        let result = p.load_config();
        println!("load of an unrepairable file: {result:?}");
        match result {
            Err(FileError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}"),
            // An elevated token may hold a privilege that still allows the repair: then it must
            // really be private before it was read.
            Ok(_) => assert!(is_private(&p.config_path()).unwrap()),
            Err(e) => panic!("{e}"),
        }
        // The parent grants delete-child, so the test can clean up.
        fs::remove_dir_all(root).unwrap();
    }

    /// Fail closed, deterministically (fail-injection point `win::FAIL_REPAIR`): when the repair
    /// does not succeed, nothing is read or written and the secret stays untouched.
    #[cfg(windows)]
    #[test]
    fn failed_repair_refuses_load_and_save() {
        let parent = broad_dir("pf-inject");
        let root = parent.join("Sharing");
        fs::create_dir_all(&root).unwrap();
        let p = PrivateDir::new(&root);
        let c = ShareConfig::new(crate::accounts::new_uuid());
        make_broad_file(&p.config_path(), &serde_json::to_vec(&c).unwrap());
        win::FAIL_REPAIR.with(|f| f.set(true));
        for result in [
            p.load_config().map(|_| ()),
            p.save_config(&c),
            p.set_account("mini", "password1"),
        ] {
            match result {
                Err(FileError::Io(e)) => {
                    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}")
                }
                r => panic!("expected a refusal, got {r:?}"),
            }
        }
        assert!(
            !p.accounts_path().exists(),
            "nothing written into a non-private directory"
        );
        assert!(!is_private(&p.config_path()).unwrap());
        win::FAIL_REPAIR.with(|f| f.set(false));
        assert!(p.load_config().is_ok());
        assert!(is_private(&p.config_path()).unwrap());
        fs::remove_dir_all(parent).unwrap();
    }
}

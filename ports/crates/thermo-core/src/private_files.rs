//! `PrivateFiles` from `Sources/ThermoApp/Sharing.swift`: the private sharing directory with
//! `config.json`, `accounts.json` (+ `accounts.lock`) and the TLS identity folder.
//!
//! Default roots: Windows `%APPDATA%\Thermo\Sharing`, Linux `$XDG_CONFIG_HOME/thermo/Sharing`
//! (`~/.config/thermo/Sharing`), macOS `~/Library/Application Support/Thermo/Sharing` (the Mac app's
//! own directory: only for tests against copies). On Unix the directory is 0700 and files 0600 (the
//! Mac's `chmod` rules). On Windows the directory and every secret file get an explicit protected
//! DACL (inheritance off) that grants only the current user and SYSTEM; a broader one is repaired on
//! use, and anything that cannot be made private is refused (see [`ensure_private_file`]). Checks,
//! repairs and reads go through one handle of the object itself ([`read_private`]), never a second
//! path lookup, and never through a link.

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
impl From<FileError> for io::Error {
    fn from(e: FileError) -> Self {
        match e {
            FileError::Io(e) => e,
            e => io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
        }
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

/// Reads a secret file **through the same handle that was checked**: the file itself is opened
/// (never a symbolic link / reparse point), its owner and permissions are verified and, when
/// broader than private, repaired on that handle ([`ensure_private_file`] rules), and the bytes
/// come from that handle (at most 64 KiB). Renaming or replacing the path or its directory after
/// the check cannot substitute another object (review round 2, finding 13).
pub fn read_private(path: &Path) -> Result<Vec<u8>, FileError> {
    let mut f = open_private(path, false)?;
    hook("checked", path);
    let mut data = Vec::new();
    Read::take(&mut f, MAX_FILE as u64 + 1).read_to_end(&mut data)?;
    if data.len() > MAX_FILE {
        return Err(WireError::Oversized.into());
    }
    Ok(data)
}

/// Writes atomically (temp file + rename) with owner-only permissions. The temporary file is
/// **born private** ([`create_private`]): no moment exists in which another principal could open it
/// and keep a handle that later reads the secret (review round 3, finding 17); rename keeps that
/// protection.
pub fn write_private(path: &Path, data: &[u8]) -> Result<(), FileError> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no parent"))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(".{name}.{}.tmp", crate::accounts::new_uuid()));
    let result = (|| {
        let mut f = create_private(&temp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(Into::into)
}

/// Creates a new file that is private from its first instant, for writing: Unix
/// `O_CREAT | O_EXCL | O_NOFOLLOW` with mode 0600; Windows `CreateFileW(CREATE_NEW)` with the
/// protected user + SYSTEM security descriptor passed in `SECURITY_ATTRIBUTES` (nothing inherited
/// from a possibly broad directory) and share mode 0 (no other handle at all while it is written).
/// Fails if anything already exists at `path`; the result is verified on the handle.
pub fn create_private(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    let f = {
        use std::os::unix::fs::OpenOptionsExt;
        let mut o = OpenOptions::new();
        o.write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let f = o.open(path)?;
        use std::os::unix::fs::PermissionsExt;
        if f.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(refused(path, "created with group/other access"));
        }
        f
    };
    #[cfg(windows)]
    let f = win::create_private(path)?;
    #[cfg(not(any(unix, windows)))]
    let f = OpenOptions::new().write(true).create_new(true).open(path)?;
    hook("created", path);
    Ok(f)
}

/// Makes `path` a private directory, like the Mac's `chmod 0700`: Unix mode 0700; Windows a
/// protected DACL (no inherited entries) granting only the current user and SYSTEM, inherited by
/// new children. Checked and repaired on one handle of the directory itself; a symbolic link /
/// junction, a directory owned by someone else, or one that cannot be made private is an error
/// (`PermissionDenied`), so callers fail closed.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    open_private(path, true).map(drop)
}

/// Makes `path` a private file, like the Mac's `chmod 0600`: Unix mode 0600; Windows a protected
/// DACL granting only the current user and SYSTEM. A file whose permissions are broader (for
/// example inherited from a broader parent, or moved in with its own ACL) is repaired on its own
/// handle; a link, a file owned by someone else (taking it over would trust its content), or one
/// that cannot be repaired is refused (`PermissionDenied`) and must not be read.
pub fn ensure_private_file(path: &Path) -> io::Result<()> {
    open_private(path, false).map(drop)
}

/// True when only the owner can use `path`: Unix no group/other bits; Windows a trusted owner
/// (current user, SYSTEM or Administrators), a protected DACL, and no allow entry for anyone but
/// the current user and SYSTEM. Diagnostic: it inspects without repairing.
pub fn is_private(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o077 == 0)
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

fn refused(path: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} cannot be made private: {why}", path.display()),
    )
}

/// Test-only injection points (also for dependent crates' tests via the `test-hooks` feature).
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_hooks {
    use std::cell::{Cell, RefCell};
    use std::path::Path;

    type Hook = Box<dyn Fn(&str, &Path)>;
    thread_local! {
        static FAIL_REPAIR: Cell<bool> = const { Cell::new(false) };
        static AT: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Every repair on this thread fails (the object stays as it is).
    pub fn fail_repair(on: bool) {
        FAIL_REPAIR.with(|f| f.set(on));
    }
    /// Called on this thread at `"repair"` (a broad object is about to be repaired, handle open),
    /// `"checked"` (a secret passed its check, before it is read from the handle) and `"created"`
    /// (a new private file exists, nothing written yet).
    pub fn on_stage(hook: Option<Hook>) {
        AT.with(|h| *h.borrow_mut() = hook);
    }
    pub(crate) fn repair_fails() -> bool {
        FAIL_REPAIR.with(|f| f.get())
    }
    pub(crate) fn stage(name: &str, path: &Path) {
        AT.with(|h| {
            if let Some(f) = &*h.borrow() {
                f(name, path)
            }
        });
    }

    /// Windows: can a token restricted to `BUILTIN\Users` (an ordinary other principal) open
    /// `path` for reading? Impersonates on this thread only.
    #[cfg(windows)]
    pub fn users_can_read(path: &Path) -> bool {
        super::win::users_can_read(path)
    }
    /// Windows: such a principal's read handle on `path`, kept open, if it can get one.
    #[cfg(windows)]
    pub fn users_open_for_read(path: &Path) -> Option<std::fs::File> {
        super::win::users_open_for_read(path)
    }

    /// The finding-17 attack, armed on this thread for writes under `root`: when `root` is
    /// about to be repaired (inside `prepare`/`pin`), it is renamed aside and replaced by a fresh
    /// directory; at the first observable new temporary file (`"created"`, or `"repair"` of a
    /// `.tmp` file in older code) another principal tries to open it for reading and keeps the
    /// handle. Windows: a token restricted to `BUILTIN\Users`; Unix: only the creation mode is
    /// recorded (no second principal in a test).
    pub struct ForeignReader {
        swap: std::rc::Rc<Cell<Option<bool>>>,
        temp: std::rc::Rc<RefCell<Option<SeenTemp>>>,
    }

    /// The temporary file seen, the foreign handle on it (if one was obtained) and its
    /// protection at that moment (`is_private`, plus `icacls` on Windows).
    type SeenTemp = (std::path::PathBuf, Option<std::fs::File>, bool, String);

    impl ForeignReader {
        pub fn arm(root: &Path) -> ForeignReader {
            let swap = std::rc::Rc::new(Cell::new(None));
            let temp = std::rc::Rc::new(RefCell::new(None));
            let (root, sw, tp) = (root.to_path_buf(), swap.clone(), temp.clone());
            on_stage(Some(Box::new(move |at, path| {
                if at == "repair" && path == root && sw.get().is_none() {
                    let aside = root.with_file_name(format!(
                        "{}.aside",
                        root.file_name().unwrap().to_string_lossy()
                    ));
                    let moved = std::fs::rename(&root, &aside).is_ok();
                    if moved {
                        std::fs::create_dir(&root).unwrap();
                    }
                    sw.set(Some(!moved));
                }
                let is_temp = path.extension().is_some_and(|e| e == "tmp");
                if (at == "created" || at == "repair") && is_temp && tp.borrow().is_none() {
                    #[cfg(windows)]
                    let handle = super::win::users_open_for_read(path);
                    #[cfg(not(windows))]
                    let handle = None;
                    let private = super::is_private(path).unwrap_or(false);
                    #[cfg(windows)]
                    let acl = std::process::Command::new("icacls")
                        .arg(path)
                        .output()
                        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                        .unwrap_or_default();
                    #[cfg(not(windows))]
                    let acl = String::new();
                    *tp.borrow_mut() = Some((path.to_path_buf(), handle, private, acl));
                }
            })));
            ForeignReader { swap, temp }
        }
        /// Some(true) = renaming the checked directory was refused; None = never attempted.
        pub fn swap_refused(&self) -> Option<bool> {
            self.swap.get()
        }
        /// The temporary file seen, if any.
        pub fn temp(&self) -> Option<std::path::PathBuf> {
            self.temp.borrow().as_ref().map(|t| t.0.clone())
        }
        /// Whether the temporary file was private when it was first observable, and its icacls.
        pub fn temp_at_creation(&self) -> Option<(bool, String)> {
            self.temp.borrow().as_ref().map(|t| (t.2, t.3.clone()))
        }
        /// Everything the foreign handle can read now (None = it never got a handle).
        pub fn leaked(&self) -> Option<Vec<u8>> {
            use std::io::Read;
            let mut guard = self.temp.borrow_mut();
            let f = guard.as_mut()?.1.as_mut()?;
            let mut data = Vec::new();
            let _ = f.read_to_end(&mut data);
            Some(data)
        }
    }

    impl Drop for ForeignReader {
        fn drop(&mut self) {
            on_stage(None);
        }
    }
}

#[inline]
fn hook(_name: &str, _path: &Path) {
    #[cfg(any(test, feature = "test-hooks"))]
    test_hooks::stage(_name, _path);
}

#[inline]
fn repair_fails() -> bool {
    #[cfg(any(test, feature = "test-hooks"))]
    return test_hooks::repair_fails();
    #[cfg(not(any(test, feature = "test-hooks")))]
    false
}

/// Opens the object at `path` itself, checks it, repairs it on that handle when its owner is
/// trusted, re-checks, and returns the handle.
fn open_private(path: &Path, dir: bool) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        let mut o = OpenOptions::new();
        o.read(true).custom_flags(
            libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | libc::O_CLOEXEC
                | if dir { libc::O_DIRECTORY } else { 0 },
        );
        let f = o.open(path).map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                refused(path, "it is a symbolic link")
            } else {
                e
            }
        })?;
        let m = f.metadata()?;
        if (dir && !m.is_dir()) || (!dir && !m.is_file()) {
            return Err(refused(path, "unexpected file type"));
        }
        if m.uid() != unsafe { libc::geteuid() } {
            return Err(refused(path, format!("owned by uid {}", m.uid())));
        }
        let want = if dir { 0o700 } else { 0o600 };
        if m.mode() & 0o7777 != want {
            hook("repair", path);
            if repair_fails() {
                return Err(refused(path, "injected repair failure"));
            }
            f.set_permissions(fs::Permissions::from_mode(want))?;
        }
        Ok(f)
    }
    #[cfg(windows)]
    {
        let f = win::open(path, dir)?;
        win::ensure_handle(&f, path, dir)?;
        Ok(f)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        File::open(path)
    }
}

/// Windows DACL handling for the private sharing directory (`%APPDATA%\Thermo\Sharing`).
///
/// Granted: the current user (the process token's user) and SYSTEM, full control. Administrators
/// are deliberately not granted: the Mac's 0700/0600 does not give the admin group access either,
/// and SYSTEM (= root) plus an administrator's take-ownership privilege already cover recovery.
/// Trusted owners are the current user, SYSTEM and Administrators (an elevated process creates
/// objects owned by Administrators); an object owned by anyone else is refused, never taken over.
#[cfg(windows)]
pub(crate) mod win {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, AddAccessAllowedAceEx, CreateWellKnownSid, EqualSid, GetAce,
        GetAclInformation, GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation,
        InitializeAcl, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, ACL_SIZE_INFORMATION,
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SECURITY_MAX_SID_SIZE, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
        WELL_KNOWN_SID_TYPE,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    pub const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const READ_CONTROL: u32 = 0x0002_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const FILE_READ_DATA: u32 = 0x0001; // = FILE_LIST_DIRECTORY
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const READ_ACCESS: u32 = READ_CONTROL | SYNCHRONIZE | FILE_READ_DATA | FILE_READ_ATTRIBUTES;
    /// A new secret: write it and verify its protection on the same handle.
    const WRITE_ACCESS: u32 = READ_CONTROL
        | SYNCHRONIZE
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_ATTRIBUTES
        | FILE_READ_ATTRIBUTES;
    /// Others may read, and our own atomic rename may replace the path, but nobody may write the
    /// object while it is open.
    const SHARE_FILE: u32 = FILE_SHARE_READ | FILE_SHARE_DELETE;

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

    /// The parts of a security descriptor that decide privacy.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Inspection {
        /// Owner is the current user, SYSTEM or Administrators.
        pub owner_trusted: bool,
        pub protected: bool,
        /// Non-null DACL whose allow entries name only the current user or SYSTEM (deny entries
        /// only take access away; any other entry type counts as foreign).
        pub only_private_entries: bool,
    }

    impl Inspection {
        pub fn private(&self) -> bool {
            self.owner_trusted && self.protected && self.only_private_entries
        }
    }

    fn options(access: u32, dir: bool) -> OpenOptions {
        let mut o = OpenOptions::new();
        o.access_mode(access)
            // A directory handle does not share delete: while it is open (a pin), nobody can
            // rename or replace that directory.
            .share_mode(if dir {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            } else {
                SHARE_FILE
            })
            .custom_flags(
                FILE_FLAG_OPEN_REPARSE_POINT | if dir { FILE_FLAG_BACKUP_SEMANTICS } else { 0 },
            );
        o
    }

    /// Opens the object itself (a reparse point is opened as such and refused), with WRITE_DAC
    /// when granted so a repair can use the same handle.
    pub fn open(path: &Path, dir: bool) -> io::Result<File> {
        let f = match options(READ_ACCESS | WRITE_DAC, dir).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                options(READ_ACCESS, dir).open(path)?
            }
            Err(e) => return Err(e),
        };
        let m = f.metadata()?;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(super::refused(path, "it is a symbolic link or junction"));
        }
        if m.is_dir() != dir {
            return Err(super::refused(path, "unexpected file type"));
        }
        Ok(f)
    }

    pub fn inspect(path: &Path) -> io::Result<Inspection> {
        inspect_handle(&options(READ_CONTROL, path.is_dir()).open(path)?)
    }

    pub fn inspect_handle(f: &File) -> io::Result<Inspection> {
        let user = Sid::current_user()?;
        let system = Sid::well_known(WinLocalSystemSid)?;
        let admins = Sid::well_known(WinBuiltinAdministratorsSid)?;
        let (mut owner, mut dacl, mut sd): (PSID, *mut ACL, PSECURITY_DESCRIPTOR) =
            (null_mut(), null_mut(), null_mut());
        let rc = unsafe {
            GetSecurityInfo(
                f.as_raw_handle() as HANDLE,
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
                owner_trusted: user.equals(owner) || system.equals(owner) || admins.equals(owner),
                protected,
                only_private_entries: only,
            }
        };
        unsafe { LocalFree(sd) };
        Ok(result)
    }

    /// A protected ACL made of `entries` (sid, access mask, ACE flags).
    fn build_acl(entries: &[(&Sid, u32, u32)]) -> io::Result<Vec<u32>> {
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
        Ok(buf)
    }

    /// Replaces the DACL on an open handle (needs WRITE_DAC on it).
    pub fn set_dacl_handle(f: &File, entries: &[(&Sid, u32, u32)]) -> io::Result<()> {
        let acl = build_acl(entries)?;
        let rc = unsafe {
            SetSecurityInfo(
                f.as_raw_handle() as HANDLE,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl.as_ptr() as *const ACL,
                std::ptr::null(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        Ok(())
    }

    /// Test helper: replaces the DACL of `path` (opened with WRITE_DAC).
    #[cfg(test)]
    pub fn set_dacl(path: &Path, entries: &[(&Sid, u32, u32)]) -> io::Result<()> {
        set_dacl_handle(
            &options(READ_CONTROL | WRITE_DAC, path.is_dir()).open(path)?,
            entries,
        )
    }

    /// Check → repair (same handle, trusted owner only) → check again; fail closed.
    pub fn ensure_handle(f: &File, path: &Path, dir: bool) -> io::Result<()> {
        let before = inspect_handle(f)?;
        if before.private() {
            return Ok(());
        }
        if !before.owner_trusted {
            return Err(super::refused(path, "owned by another account"));
        }
        super::hook("repair", path);
        if super::repair_fails() {
            return Err(super::refused(path, "injected repair failure"));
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
        set_dacl_handle(f, &entries).map_err(|e| super::refused(path, e))?;
        let after = inspect_handle(f)?;
        if !after.private() {
            return Err(super::refused(path, format!("{after:?}")));
        }
        Ok(())
    }

    /// `CreateFileW(CREATE_NEW)` with an explicit protected user + SYSTEM DACL and share mode 0.
    pub fn create_private(path: &Path) -> io::Result<File> {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Security::{
            InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
            SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
        };
        const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
        let (user, system) = (Sid::current_user()?, Sid::well_known(WinLocalSystemSid)?);
        let mut entries = vec![(&user, FILE_ALL_ACCESS, 0)];
        if !user.equals(system.ptr()) {
            entries.push((&system, FILE_ALL_ACCESS, 0));
        }
        let acl = build_acl(&entries)?;
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let handle = unsafe {
            let mut sd: SECURITY_DESCRIPTOR = std::mem::zeroed();
            let psd = (&mut sd as *mut SECURITY_DESCRIPTOR).cast();
            if InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION) == 0
                || SetSecurityDescriptorDacl(psd, 1, acl.as_ptr() as *const ACL, 0) == 0
                || SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd,
                bInheritHandle: 0,
            };
            CreateFileW(
                name.as_ptr(),
                WRITE_ACCESS,
                0,
                &sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let f = unsafe { File::from_raw_handle(handle as _) };
        if !inspect_handle(&f)?.private() {
            return Err(super::refused(path, "not private at creation"));
        }
        Ok(f)
    }

    /// Test helper: a read handle on `path` opened by a token restricted to `BUILTIN\Users`
    /// (an ordinary other principal), if it can get one. The handle stays usable afterwards.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn users_open_for_read(path: &Path) -> Option<File> {
        users_try(|| File::open(path).ok())
    }

    /// Test helper: whether a token restricted to `BUILTIN\Users` can open `path` for reading.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn users_can_read(path: &Path) -> bool {
        users_try(|| File::open(path).ok()).is_some()
    }

    /// Runs `f` impersonating a token restricted to `BUILTIN\Users` (this thread only).
    #[cfg(any(test, feature = "test-hooks"))]
    fn users_try<T>(f: impl FnOnce() -> T) -> T {
        use windows_sys::Win32::Security::{
            CreateRestrictedToken, ImpersonateLoggedOnUser, RevertToSelf, WinBuiltinUsersSid,
            SID_AND_ATTRIBUTES, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
        };
        let users = Sid::well_known(WinBuiltinUsersSid).unwrap();
        unsafe {
            let mut token: HANDLE = null_mut();
            assert!(
                OpenProcessToken(
                    GetCurrentProcess(),
                    TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_ASSIGN_PRIMARY,
                    &mut token,
                ) != 0
            );
            let restrict = SID_AND_ATTRIBUTES {
                Sid: users.ptr(),
                Attributes: 0,
            };
            let mut restricted: HANDLE = null_mut();
            assert!(
                CreateRestrictedToken(
                    token,
                    0,
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    1,
                    &restrict,
                    &mut restricted
                ) != 0,
                "{}",
                io::Error::last_os_error()
            );
            CloseHandle(token);
            assert!(ImpersonateLoggedOnUser(restricted) != 0);
            let result = f();
            assert!(RevertToSelf() != 0);
            CloseHandle(restricted);
            result
        }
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
        self.pin().map(drop)
    }

    /// [`prepare`](Self::prepare) and keep the checked directory's handle: while it is held the
    /// directory cannot be renamed or replaced (Windows: opened without delete sharing), so writes
    /// under `root` land in the directory that was checked (review round 3, finding 17).
    pub fn pin(&self) -> io::Result<File> {
        fs::create_dir_all(&self.root)?;
        open_private(&self.root, true)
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
    /// `History` next to this root (`…/Thermo/History`): right for the Mac and for a custom root
    /// (tests, `THERMO_CONFIG_ROOT`). The platform default for the minute files is
    /// [`crate::paths::history_dir`], which on Windows is `%LOCALAPPDATA%\Thermo\History` (machine
    /// data does not roam), not next to `%APPDATA%\Thermo\Sharing`.
    pub fn history_dir(&self) -> PathBuf {
        if crate::paths::sharing_dir().as_deref() == Some(self.root.as_path()) {
            if let Some(p) = crate::paths::history_dir() {
                return p;
            }
        }
        self.root.parent().unwrap_or(&self.root).join("History")
    }

    /// `instance.lock` in this directory (Mac: the app holds a flock on it while it runs, and CLI
    /// pairing changes refuse while it is held).
    pub fn instance_lock_path(&self) -> PathBuf {
        self.root.join("instance.lock")
    }

    /// Takes the exclusive app-instance lock without waiting: `Ok(Some(file))` = held until the file
    /// is dropped (the app keeps it for its lifetime), `Ok(None)` = another process holds it (the
    /// app is running, or a CLI pairing change is in progress). Same file and semantics as the Mac
    /// (`instance.lock`, LOCK_EX|LOCK_NB) and the Windows CLI (`thermo-cli` `mutation_lock`).
    pub fn lock_instance(&self) -> io::Result<Option<File>> {
        self.prepare()?;
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let f = o.open(self.instance_lock_path())?;
        match f.try_lock() {
            Ok(()) => Ok(Some(f)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// `PrivateFiles.load` without the GUI alert: a missing file is a fresh config with a new host
    /// UUID; an invalid one is an error (the caller must not overwrite it).
    pub fn load_config(&self) -> Result<ShareConfig, FileError> {
        let data = match read_private(&self.config_path()) {
            Err(FileError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(ShareConfig::new(crate::accounts::new_uuid()))
            }
            r => r?,
        };
        let c: ShareConfig = serde_json::from_slice(&data)?;
        c.validate()?;
        Ok(c)
    }

    /// `PrivateFiles.save`: drops seen times of removed tokens, writes atomically.
    pub fn save_config(&self, c: &ShareConfig) -> Result<(), FileError> {
        let _pin = self.pin()?;
        write_private(
            &self.config_path(),
            &serde_json::to_vec(&c.normalized_for_save())?,
        )
    }

    pub fn load_accounts(&self) -> Result<AccountFile, FileError> {
        let data = match read_private(&self.accounts_path()) {
            Err(FileError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(AccountFile::default())
            }
            r => r?,
        };
        let file: AccountFile = serde_json::from_slice(&data)?;
        file.validate()?;
        Ok(file)
    }

    /// Read-modify-write of `accounts.json` under an exclusive lock on `accounts.lock` (the same
    /// flock the Mac CLI and app use, so they never interleave).
    pub fn update_accounts<T>(
        &self,
        change: impl FnOnce(&mut AccountFile) -> Result<T, FileError>,
    ) -> Result<T, FileError> {
        let _pin = self.pin()?;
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

    /// Fail closed, deterministically (fail-injection point `test_hooks::fail_repair`): when the repair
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
        test_hooks::fail_repair(true);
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
        test_hooks::fail_repair(false);
        assert!(p.load_config().is_ok());
        assert!(is_private(&p.config_path()).unwrap());
        fs::remove_dir_all(parent).unwrap();
    }

    /// Runs `swap` once, the first time `stage` is reached for a path ending in `name`.
    fn swap_once(stage: &'static str, name: &'static str, swap: impl Fn() + 'static) {
        let done = std::cell::Cell::new(false);
        test_hooks::on_stage(Some(Box::new(move |at, path| {
            if at == stage && path.ends_with(name) && !done.replace(true) {
                swap();
            }
        })));
    }

    /// Moves the Sharing directory aside and puts an attacker's directory with `name` in its
    /// place. Returns whether the rename was possible at all.
    fn swap_directory(root: &Path, name: &str, data: &[u8]) -> bool {
        let aside = root.with_file_name(format!("Sharing.moved-{}", crate::accounts::new_uuid()));
        if let Err(e) = fs::rename(root, &aside) {
            println!("directory swap refused while the secret is open: {e}");
            return false;
        }
        fs::create_dir(root).unwrap();
        fs::write(root.join(name), data).unwrap();
        true
    }

    fn config_with(host: &str) -> Vec<u8> {
        let mut c = ShareConfig::new(host.into());
        c.clients.insert("b".repeat(64), "attacker".into());
        serde_json::to_vec(&c).unwrap()
    }

    const CHECKED: &str = "A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF";
    const REPLACEMENT: &str = "B1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF";

    /// Review round 2, finding 13: the directory is swapped after the file passed its check and
    /// before it is read. The loader must return the checked bytes (or refuse), never the
    /// replacement.
    #[test]
    fn swap_after_check_cannot_substitute_config_or_accounts() {
        let parent = broad_dir("pf-swap");
        let root = parent.join("Sharing");
        let p = PrivateDir::new(&root);
        p.save_config(&ShareConfig::new(CHECKED.into())).unwrap();
        p.set_account("homehub", "password1").unwrap();

        let r = root.clone();
        swap_once("checked", "config.json", move || {
            swap_directory(&r, "config.json", &config_with(REPLACEMENT));
        });
        match p.load_config() {
            Ok(c) => assert_eq!(
                c.host_id, CHECKED,
                "loaded an object that was never checked"
            ),
            Err(e) => println!("refused: {e}"),
        }

        // Same for accounts.json, against whatever directory is now at the path.
        p.prepare().unwrap();
        p.set_account("homehub", "password1").unwrap();
        let mut other = AccountFile::default();
        other.accounts.push(
            crate::accounts::record("intruder", "password1", &[9; 16], 100_000, 5.0).unwrap(),
        );
        let (r, data) = (root.clone(), serde_json::to_vec(&other).unwrap());
        swap_once("checked", "accounts.json", move || {
            swap_directory(&r, "accounts.json", &data);
        });
        match p.load_accounts() {
            Ok(f) => {
                assert!(f.record("homehub").is_some());
                assert!(
                    f.record("intruder").is_none(),
                    "loaded an object that was never checked"
                );
            }
            Err(e) => println!("refused: {e}"),
        }
        test_hooks::on_stage(None);
        fs::remove_dir_all(parent).unwrap();
    }

    /// Finding 13, replacement during the repair of a broad pre-existing file.
    #[test]
    fn swap_during_repair_cannot_substitute_config() {
        let parent = broad_dir("pf-swap-repair");
        let root = parent.join("Sharing");
        fs::create_dir_all(&root).unwrap();
        let p = PrivateDir::new(&root);
        make_broad_file(&p.config_path(), &config_with(CHECKED));
        let r = root.clone();
        swap_once("repair", "config.json", move || {
            swap_directory(&r, "config.json", &config_with(REPLACEMENT));
        });
        match p.load_config() {
            Ok(c) => assert_eq!(c.host_id, CHECKED),
            Err(e) => println!("refused: {e}"),
        }
        test_hooks::on_stage(None);
        fs::remove_dir_all(parent).unwrap();
    }

    /// Finding 13: a link in place of a secret (or of the directory) is refused, not followed.
    #[test]
    fn links_are_refused() {
        let root =
            std::env::temp_dir().join(format!("thermo-pf-link-{}", crate::accounts::new_uuid()));
        let p = PrivateDir::new(&root);
        p.prepare().unwrap();
        let elsewhere = root.join("elsewhere.json");
        write_private(&elsewhere, &config_with(REPLACEMENT)).unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&elsewhere, p.config_path()).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&elsewhere, p.config_path()).is_ok();
        if made {
            match p.load_config() {
                Err(FileError::Io(e)) => {
                    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}")
                }
                r => panic!("followed a link: {r:?}"),
            }
        } else {
            println!("symbolic links not permitted here; file case skipped");
        }
        #[cfg(unix)]
        {
            let real = root.join("real");
            fs::create_dir(&real).unwrap();
            let link = root.join("linked");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(PrivateDir::new(&link).prepare().is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// Review round 3, finding 17: a broad pre-existing Sharing directory; during `prepare`'s
    /// repair the directory is swapped, and at the first new temporary file another principal
    /// tries to open it and keep the handle. Required: the swap is refused (the checked directory
    /// is pinned) or the write still lands privately, and no foreign handle can read the secret
    /// written afterwards. Covers config and accounts (the shared `write_private`).
    #[test]
    fn foreign_reader_gets_no_handle_on_new_secrets() {
        for target in ["config", "accounts"] {
            let parent = broad_dir("pf-reader");
            let root = parent.join("Sharing");
            fs::create_dir_all(&root).unwrap();
            assert!(!is_private(&root).unwrap());
            let p = PrivateDir::new(&root);
            let attack = test_hooks::ForeignReader::arm(&root);
            let marker = "SECRET-MARKER-0123456789";
            match target {
                "config" => {
                    let mut c = ShareConfig::new(CHECKED.into());
                    c.clients.insert("c".repeat(64), marker.into());
                    p.save_config(&c).unwrap();
                }
                _ => p.set_account("homehub", marker).unwrap(),
            }
            let temp = attack.temp().expect("no temporary file observed");
            println!(
                "{target}: swap refused {:?}, temp {}",
                attack.swap_refused(),
                temp.display()
            );
            let (born_private, acl) = attack.temp_at_creation().unwrap();
            println!("{acl}");
            if let Some(data) = attack.leaked() {
                let text = String::from_utf8_lossy(&data).into_owned();
                assert!(
                    !text.contains(marker) && !text.contains("homehub"),
                    "{target}: a handle opened before the DACL repair read {} bytes of the secret",
                    data.len()
                );
                panic!("{target}: another principal got a read handle on the new file");
            }
            assert!(
                born_private,
                "{target}: temporary file not private when created"
            );
            #[cfg(windows)]
            assert_eq!(
                attack.swap_refused(),
                Some(true),
                "{target}: checked directory not pinned"
            );
            let file = if target == "config" {
                p.config_path()
            } else {
                p.accounts_path()
            };
            assert!(is_private(&file).unwrap());
            drop(attack);
            fs::remove_dir_all(parent).unwrap();
        }
    }
}

#[cfg(test)]
mod instance_lock_tests {
    use super::*;

    #[test]
    fn second_holder_is_refused_until_the_first_drops() {
        let root = std::env::temp_dir().join(format!("thermo-instance-{}", std::process::id()));
        let dir = PrivateDir::new(root.join("Sharing"));
        let first = dir.lock_instance().unwrap();
        assert!(first.is_some());
        assert!(dir.lock_instance().unwrap().is_none(), "held");
        drop(first);
        assert!(dir.lock_instance().unwrap().is_some(), "free again");
        let _ = std::fs::remove_dir_all(root);
    }
}

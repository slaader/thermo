//! PawnIO device client: open the device, load one pinned signed module, call its `ioctl_*`
//! functions. An independent implementation of the device IO control protocol described in
//! [`crate::pawnio_proto`] — PawnIOLib is never loaded or linked.
//!
//! Also the system-wide named mutex other monitoring tools use around PCI configuration access
//! (`Global\Access_PCI`), so an SMN index/data pair is never interleaved with theirs.

use super::util::{wide, OwnedHandle, SecurityDescriptor};
use crate::pawnio_proto::{self as proto, PawnIoFailure, PinnedModule};
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::System::IO::DeviceIoControl;

/// Win32 error code inside a `windows::core::Error` (HRESULT_FROM_WIN32 → the low 16 bits).
pub fn win32_code(e: &windows::core::Error) -> u32 {
    let h = e.code().0 as u32;
    if h & 0xFFFF_0000 == 0x8007_0000 {
        h & 0xFFFF
    } else {
        h
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PawnIoError {
    pub failure: PawnIoFailure,
    pub message: String,
}

impl std::fmt::Display for PawnIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn err(failure: PawnIoFailure, message: impl Into<String>) -> PawnIoError {
    PawnIoError {
        failure,
        message: message.into(),
    }
}

/// One open handle on the PawnIO device, holding at most one module.
pub struct PawnIo {
    handle: OwnedHandle,
    pub path: &'static str,
    pub module: Option<PinnedModule>,
    pub module_path: Option<PathBuf>,
}

impl PawnIo {
    pub fn open() -> Result<PawnIo, PawnIoError> {
        let mut last = None;
        for path in proto::DEVICE_PATHS {
            let w = wide(path);
            let r = unsafe {
                CreateFileW(
                    PCWSTR(w.as_ptr()),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(0),
                    None,
                )
            };
            match r {
                Ok(h) => {
                    return Ok(PawnIo {
                        handle: OwnedHandle(h),
                        path,
                        module: None,
                        module_path: None,
                    })
                }
                Err(e) => {
                    let code = win32_code(&e);
                    let failure = proto::classify_open_error(code);
                    // Access denied on the preferred path is the answer; do not mask it with the
                    // deprecated name's "not found".
                    if failure == PawnIoFailure::AccessDenied {
                        return Err(err(
                            failure,
                            format!("open {path}: access denied (error 5)"),
                        ));
                    }
                    last = Some(err(
                        failure,
                        format!("open {path}: {} (error {code})", e.message()),
                    ));
                }
            }
        }
        Err(last.unwrap_or_else(|| err(PawnIoFailure::Other, "no device path")))
    }

    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> Result<u32, (u32, String)> {
        let mut ret = 0u32;
        unsafe {
            DeviceIoControl(
                self.handle.raw(),
                code,
                (!input.is_empty()).then_some(input.as_ptr() as *const _),
                input.len() as u32,
                (!out.is_empty()).then_some(out.as_mut_ptr() as *mut _),
                out.len() as u32,
                Some(&mut ret),
                None,
            )
            .map_err(|e| (win32_code(&e), e.message().to_string()))?;
        }
        Ok(ret)
    }

    /// Driver version (`major << 16 | minor << 8 | patch`).
    pub fn version(&self) -> Result<u32, PawnIoError> {
        let mut out = [0u8; 4];
        self.ioctl(proto::IOCTL_PIO_VERSION, &[], &mut out)
            .map_err(|(c, m)| {
                err(
                    PawnIoFailure::Other,
                    format!("PawnIO version: {m} (error {c})"),
                )
            })?;
        Ok(u32::from_le_bytes(out))
    }

    /// Sends a module image. The driver verifies its signature and runs its `main`.
    pub fn load_bytes(&mut self, image: &[u8]) -> Result<(), PawnIoError> {
        proto::check_module_layout(image).map_err(|m| err(PawnIoFailure::ModuleFile, m))?;
        self.ioctl(proto::IOCTL_PIO_LOAD_BINARY, image, &mut [])
            .map_err(|(c, m)| {
                err(
                    proto::classify_load_error(c),
                    format!("PawnIO refused the module: {m} (error {c})"),
                )
            })?;
        Ok(())
    }

    /// Finds the pinned module in `dirs`, checks size and SHA-256, and loads exactly those bytes
    /// (hashed and sent from the same buffer, so the file cannot change in between).
    pub fn load_pinned(&mut self, m: PinnedModule, dirs: &[PathBuf]) -> Result<(), PawnIoError> {
        let mut tried = Vec::new();
        for d in dirs {
            let p = d.join(m.file);
            let Ok(meta) = std::fs::metadata(&p) else {
                tried.push(p.display().to_string());
                continue;
            };
            if meta.len() != m.size {
                return Err(err(
                    PawnIoFailure::ModuleFile,
                    format!(
                        "{}: {} bytes, expected the pinned {} ({} from PawnIO.Modules {})",
                        p.display(),
                        meta.len(),
                        m.size,
                        m.file,
                        m.release
                    ),
                ));
            }
            let b = std::fs::read(&p)
                .map_err(|e| err(PawnIoFailure::ModuleFile, format!("{}: {e}", p.display())))?;
            let h = sha256(&b).map_err(|e| err(PawnIoFailure::ModuleFile, e))?;
            if h != m.sha256 {
                return Err(err(
                    PawnIoFailure::ModuleFile,
                    format!(
                        "{}: SHA-256 {h} differs from the pinned {}",
                        p.display(),
                        m.sha256
                    ),
                ));
            }
            self.load_bytes(&b)?;
            self.module = Some(m);
            self.module_path = Some(p);
            return Ok(());
        }
        Err(err(
            PawnIoFailure::ModuleFile,
            format!(
                "PawnIO module {} not found (looked in {})",
                m.file,
                tried.join(", ")
            ),
        ))
    }

    /// Calls `ioctl_<name>` with `input` cells and returns `out_cells` output cells.
    pub fn execute(&self, name: &str, input: &[u64], out_cells: usize) -> Result<Vec<u64>, String> {
        let inb = proto::encode_execute(name, input)?;
        let mut out = vec![0u8; out_cells * 8];
        let n = self
            .ioctl(proto::IOCTL_PIO_EXECUTE_FN, &inb, &mut out)
            .map_err(|(c, m)| format!("PawnIO {name}: {m} (error {c})"))?;
        if n as usize != out.len() {
            return Err(format!(
                "PawnIO {name}: {n} bytes returned, expected {}",
                out.len()
            ));
        }
        Ok(proto::decode_cells(&out))
    }
}

/// Where the pinned module files are looked for, in order: an explicit directory, the
/// `THERMO_PAWNIO_MODULES` environment variable, `<exe dir>\pawnio`, `<exe dir>`, and the source
/// tree's `ports/third_party/pawnio-modules` (development builds). The SHA-256 pin makes every
/// location equally safe; the order only decides which copy is found first.
pub fn module_dirs(explicit: Option<&Path>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = explicit {
        v.push(d.to_path_buf());
    }
    if let Some(d) = std::env::var_os("THERMO_PAWNIO_MODULES") {
        v.push(PathBuf::from(d));
    }
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        v.push(dir.join("pawnio"));
        v.push(dir);
    }
    v.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/pawnio-modules"));
    v
}

/// SHA-256 via Windows CNG (no hashing crate in thermo-sys).
pub fn sha256(data: &[u8]) -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    if st.is_err() {
        return Err(format!("BCryptHash: NTSTATUS 0x{:08X}", st.0 as u32));
    }
    Ok(proto::hex(&out))
}

/// A named system-wide mutex shared with other hardware-monitoring tools.
pub struct GlobalMutex {
    handle: OwnedHandle,
    pub name: &'static str,
    /// We created it (no other tool had it open) rather than opened an existing one.
    pub created: bool,
}

/// What [`GlobalMutex::lock`] got.
pub enum Lock<'a> {
    Held(MutexGuard<'a>),
    TimedOut,
}

pub struct MutexGuard<'a>(&'a GlobalMutex);

impl Drop for MutexGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0.handle.raw());
        }
    }
}

/// PCI configuration access (SMN index/data at PCI 0:0.0 0x60/0x64 on AMD).
pub const PCI_MUTEX: &str = r"Global\Access_PCI";

impl GlobalMutex {
    /// Opens the mutex if another program created it, else creates it. Our own copy grants
    /// SYSTEM and Administrators full access and authenticated users SYNCHRONIZE|MUTEX_MODIFY_STATE,
    /// so an unelevated tool can still take part in the protocol (creating a `Global\` object needs
    /// SeCreateGlobalPrivilege, which plain users lack, so it cannot be pre-squatted by them).
    pub fn open_or_create(name: &'static str) -> Result<GlobalMutex, String> {
        let w = wide(name);
        let sd = SecurityDescriptor::from_sddl("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;AU)")?;
        let sa = sd.attributes();
        unsafe {
            match CreateMutexW(Some(&sa), false, PCWSTR(w.as_ptr())) {
                Ok(h) => {
                    let existed = windows::Win32::Foundation::GetLastError()
                        == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
                    Ok(GlobalMutex {
                        handle: OwnedHandle(h),
                        name,
                        created: !existed,
                    })
                }
                Err(_) => {
                    // Exists with a DACL that refuses MUTEX_ALL_ACCESS: SYNCHRONIZE is enough to
                    // wait on and release a mutex.
                    let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(w.as_ptr()))
                        .map_err(|e| format!("{name}: {}", e.message()))?;
                    Ok(GlobalMutex {
                        handle: OwnedHandle(h),
                        name,
                        created: false,
                    })
                }
            }
        }
    }

    /// Waits up to `timeout_ms`. An abandoned mutex (its owner died while holding it) counts as
    /// acquired, as Windows hands ownership to the waiter.
    pub fn lock(&self, timeout_ms: u32) -> Result<Lock<'_>, String> {
        let r = unsafe { WaitForSingleObject(self.handle.raw(), timeout_ms) };
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            Ok(Lock::Held(MutexGuard(self)))
        } else if r.0 == 0x102 {
            Ok(Lock::TimedOut)
        } else {
            Err(format!("{}: wait failed (0x{:X})", self.name, r.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio_proto::{AMD_FAMILY_17, INTEL_MSR};

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn committed_modules_hash_to_pins() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/pawnio-modules");
        for m in [AMD_FAMILY_17, INTEL_MSR] {
            let b = std::fs::read(dir.join(m.file)).unwrap();
            assert_eq!(sha256(&b).unwrap(), m.sha256, "{}", m.file);
        }
    }

    #[test]
    fn mutex_lock_and_timeout() {
        // A private name so the test never interferes with real tools.
        let a = GlobalMutex::open_or_create(r"Local\ThermoTestMutex-pawnio").unwrap();
        let held = match a.lock(10).unwrap() {
            Lock::Held(g) => g,
            Lock::TimedOut => panic!("fresh mutex timed out"),
        };
        let other = std::thread::spawn(|| {
            let b = GlobalMutex::open_or_create(r"Local\ThermoTestMutex-pawnio").unwrap();
            let timed_out = matches!(b.lock(20).unwrap(), Lock::TimedOut);
            timed_out
        });
        assert!(other.join().unwrap(), "second owner must time out");
        drop(held);
        assert!(matches!(a.lock(10).unwrap(), Lock::Held(_)));
    }
}

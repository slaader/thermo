//! Small file primitives of the updater: durable replace, bounded reads, the exclusive update lock,
//! run ids and timestamps. Platform-neutral (the unit tests run on the Mac too).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Atomic, durable replace: temporary file in the same directory, flush to disk, rename over the
/// target (on Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING)` through std, then the directory is
/// not separately flushable; on Unix the directory is fsync'd).
pub fn write_durably(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))?;
    // Unique per write: two threads of one process may replace the same file at once.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = dir.join(format!(
        ".{}.tmp.{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Whole file, refusing anything larger than `max` bytes (and non-regular files).
pub fn read_bounded(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let f = File::open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    if meta.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is larger than {max} bytes", path.display()),
        ));
    }
    let mut out = Vec::with_capacity(meta.len() as usize);
    f.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file grew while reading",
        ));
    }
    Ok(out)
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path, max: u64) -> Option<T> {
    read_bounded(path, max)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    write_durably(path, &bytes)
}

/// The update lock: an exclusively opened file. Windows: share mode 0, so while any handle of this
/// process is open nobody else can open it (released by the OS when the holder dies). Unix (tests):
/// `flock` through `File::try_lock`.
pub struct Lock {
    _file: File,
    pub path: PathBuf,
}

impl Lock {
    /// `Ok(None)` = held by someone else.
    pub fn try_acquire(path: &Path) -> io::Result<Option<Lock>> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const ERROR_SHARING_VIOLATION: i32 = 32;
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(path)
            {
                Ok(f) => Ok(Some(Lock {
                    _file: f,
                    path: path.to_path_buf(),
                })),
                Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
                Err(e) => Err(e),
            }
        }
        #[cfg(not(windows))]
        {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            match f.try_lock() {
                Ok(()) => Ok(Some(Lock {
                    _file: f,
                    path: path.to_path_buf(),
                })),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(e)) => Err(e),
            }
        }
    }

    /// Bounded retry (another process may probe the lock for a moment).
    pub fn acquire_within(path: &Path, attempts: u32) -> io::Result<Option<Lock>> {
        for i in 0..attempts.max(1) {
            if let Some(l) = Lock::try_acquire(path)? {
                return Ok(Some(l));
            }
            if i + 1 < attempts {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        Ok(None)
    }

    /// Whether someone holds it right now (probe = acquire + release).
    pub fn held(path: &Path) -> bool {
        matches!(Lock::try_acquire(path), Ok(None))
    }
}

/// Run ids: `[A-Za-z0-9-]{1,64}` (they name files).
pub fn valid_run_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

/// A fresh random run id (UUID v4 form).
pub fn new_run_id() -> String {
    let mut b = [0u8; 16];
    if let Ok(r) = thermo_core::accounts::random_bytes(16) {
        b.copy_from_slice(&r);
    } else {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        b[..16].copy_from_slice(&t.to_le_bytes());
        b[0] ^= std::process::id() as u8;
    }
    thermo_wire::util::uuid_v4_from_bytes(b).to_ascii_lowercase()
}

/// UTC "YYYY-MM-DDTHH:MM:SSZ".
pub fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    iso_utc(secs)
}

pub fn iso_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Appends one timestamped line to a log file (best effort).
pub fn append_log(path: &Path, line: &str) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} [{}] {}", now_iso(), std::process::id(), line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_762_862_400), "2025-11-11T12:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn run_ids() {
        let id = new_run_id();
        assert!(valid_run_id(&id), "{id}");
        assert!(!valid_run_id("../x"));
        assert!(!valid_run_id(""));
        assert!(!valid_run_id(&"a".repeat(65)));
    }

    #[test]
    fn lock_is_exclusive_and_durable_writes_replace() {
        let dir = std::env::temp_dir().join(format!("thermo-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("lock");
        let a = Lock::try_acquire(&p).unwrap();
        assert!(a.is_some());
        // flock is per open file description, so a second open in this process conflicts too.
        assert!(Lock::try_acquire(&p).unwrap().is_none());
        assert!(Lock::held(&p));
        drop(a);
        assert!(!Lock::held(&p));
        let f = dir.join("x.json");
        write_durably(&f, b"1").unwrap();
        write_durably(&f, b"22").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"22");
        assert!(read_bounded(&f, 1).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

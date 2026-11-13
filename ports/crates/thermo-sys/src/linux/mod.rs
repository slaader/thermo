//! The Linux back end (headless v1, Docs/LINUX-INSTALL.md): `/proc` counters and processes,
//! `/proc/meminfo`, mounted file systems, hwmon sensors and fans, amdgpu sysfs, powercap RAPL.
//!
//! Every source is a plain read of a world-readable file, so the collector runs as the unprivileged
//! `thermo` system user (Reports/ports/phase4-linux-headless.md lists the privilege of each
//! reading). The roots (`/proc`, `/sys`, `/etc`) are parameters: the unit tests run the whole
//! collector against fixture trees on every Unix, including the Mac.
//!
//! Rules carried over from the Mac and Windows collectors: a missing source is
//! [`crate::model::Avail::Unavailable`] **with a reason**, never a substituted number; rates come
//! from two cumulative reads over a real, measured interval; a process is `(pid, birth)` with birth
//! = start time in Unix µs.

pub mod collector;
pub mod disks;
pub mod gpu;
pub mod hwmon;
pub mod parse;
pub mod power;
pub mod topology;

pub use collector::LinuxCollector;

use std::path::{Path, PathBuf};

/// Where the kernel interfaces are mounted. [`Roots::system`] on a real host; a fixture tree in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    pub proc_: PathBuf,
    pub sys: PathBuf,
    pub etc: PathBuf,
    /// `/usr/share` (pci.ids for GPU names) — optional data, never required.
    pub share: PathBuf,
}

impl Roots {
    pub fn system() -> Roots {
        Roots {
            proc_: "/proc".into(),
            sys: "/sys".into(),
            etc: "/etc".into(),
            share: "/usr/share".into(),
        }
    }
    /// `<root>/proc`, `<root>/sys`, `<root>/etc`, `<root>/usr/share` (fixtures).
    pub fn under(root: &Path) -> Roots {
        Roots {
            proc_: root.join("proc"),
            sys: root.join("sys"),
            etc: root.join("etc"),
            share: root.join("usr/share"),
        }
    }
}

/// Reads a small sysfs/procfs text file, trimmed. None when absent or unreadable.
pub fn read_trim(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
}

/// Like [`read_trim`] but keeps the reason (`EACCES` matters for RAPL).
pub fn read_text(p: &Path) -> Result<String, std::io::Error> {
    std::fs::read_to_string(p).map(|s| s.trim().to_string())
}

pub fn read_u64(p: &Path) -> Option<u64> {
    read_trim(p)?.parse().ok()
}

pub fn read_i64(p: &Path) -> Option<i64> {
    read_trim(p)?.parse().ok()
}

/// `USER_HZ` (the unit of `/proc/stat` and `/proc/<pid>/stat` times), normally 100.
pub fn clock_ticks() -> u64 {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 {
        t as u64
    } else {
        100
    }
}

pub fn page_size() -> u64 {
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 {
        p as u64
    } else {
        4096
    }
}

fn clock_ns(id: libc::clockid_t) -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(id, &mut ts) } != 0 {
        return 0;
    }
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Monotonic time including suspend (`CLOCK_BOOTTIME`), ns — the sample clock and the clock of
/// `/proc/<pid>/stat` start times. macOS (tests only): `CLOCK_MONOTONIC`.
pub fn boottime_ns() -> u64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        clock_ns(libc::CLOCK_BOOTTIME)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        clock_ns(libc::CLOCK_MONOTONIC)
    }
}

pub fn unix_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Boot time in Unix µs and how it was found: `/proc/stat` `btime` (whole seconds, stable across
/// daemon restarts) when it agrees with `CLOCK_REALTIME − CLOCK_BOOTTIME` within 2 s, otherwise the
/// clock difference — the clock `/proc/<pid>/stat` start times count from. A container whose
/// `/proc/stat` is virtualized could report a `btime` that does not match those start times; the
/// clock cannot be. (Verified on the Incus test container: lxcfs virtualizes `/proc/uptime` there,
/// `btime` still agrees with the clock, and pid 1's birth matches `ps -o lstart`.)
pub fn boot_time_us(btime: Option<u64>) -> (u64, &'static str) {
    let clock = unix_ns().saturating_sub(boottime_ns()) / 1000;
    match btime {
        Some(b) if (b * 1_000_000).abs_diff(clock) <= 2_000_000 => (b * 1_000_000, "btime"),
        _ => (clock, "clock"),
    }
}

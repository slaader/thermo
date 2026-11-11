//! Clocks shared by the collector (service) and the share server (app).
//!
//! `SharedSnapshot.sampleContinuous`, `traceEndContinuous` and the server's `serverContinuous` must
//! come from one **system-wide** monotonic clock that keeps counting during sleep (the Mac uses
//! `mach_continuous_time`): a client maps the remote clock to its own with one ping
//! (`ClockReference`), so the collector process and the server process must agree on it.
//!
//! * Windows: `GetTickCount64` (interrupt time since boot, includes sleep; 10–16 ms resolution).
//! * Linux: `CLOCK_BOOTTIME`.  * macOS: `CLOCK_MONOTONIC` (includes sleep, like mach_continuous_time).

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds on the system-wide continuous clock.
pub fn continuous_now() -> f64 {
    imp::now()
}

/// Nanoseconds on the continuous clock (the collector's integer time base).
pub fn continuous_now_ns() -> u64 {
    (continuous_now() * 1e9) as u64
}

/// Unix seconds (`Date().timeIntervalSince1970`).
pub fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(windows)]
mod imp {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    pub fn now() -> f64 {
        // SAFETY: no arguments, no preconditions.
        unsafe { GetTickCount64() as f64 / 1000.0 }
    }
}

#[cfg(unix)]
mod imp {
    pub fn now() -> f64 {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is a valid, writable timespec.
        if unsafe { libc::clock_gettime(CLOCK, &mut ts) } != 0 {
            return 0.0;
        }
        ts.tv_sec as f64 + ts.tv_nsec as f64 / 1e9
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn monotonic() {
        let a = super::continuous_now();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let b = super::continuous_now();
        assert!(a > 0.0 && b > a, "{a} {b}");
        assert!(super::unix_now() > 1.7e9);
    }
}

//! Test loads for the scheduler-trace validation.
//!
//! * `pinload <cpu> [seconds=5]` — one busy thread pinned to logical CPU `cpu` (group 0);
//! * `pinload storm <threads> [seconds=10]` — `threads` unpinned threads alternating short bursts of
//!   work with yields and 0 ms sleeps: a context-switch storm for the overhead measurement.
//!
//! Prints `{"pid":…}` first so a harness can correlate.

#[cfg(not(windows))]
fn main() {
    eprintln!("pinload: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn spin(n: u64) -> u64 {
    let mut x = 0u64;
    for i in 0..n {
        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(i));
    }
    x
}

#[cfg(windows)]
fn main() {
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask, Sleep};
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("storm") {
        let threads: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(48);
        let seconds: f64 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(10.0);
        println!(
            "{{\"pid\":{},\"mode\":\"storm\",\"threads\":{},\"seconds\":{}}}",
            std::process::id(),
            threads,
            seconds
        );
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                std::thread::spawn(move || {
                    let mut x = 0;
                    let mut i = 0u64;
                    while Instant::now() < end {
                        x ^= spin(2_000 + (t as u64 % 7) * 500);
                        match i % 32 {
                            31 => unsafe { Sleep(1) },
                            n if n % 2 == 0 => unsafe { Sleep(0) },
                            _ => std::thread::yield_now(),
                        }
                        i += 1;
                    }
                    std::hint::black_box(x);
                })
            })
            .collect();
        for h in handles {
            let _ = h.join();
        }
        return;
    }
    let cpu: u32 = args
        .first()
        .and_then(|v| v.parse().ok())
        .expect("usage: pinload <cpu> [seconds] | pinload storm <threads> [seconds]");
    let seconds: f64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(5.0);
    assert!(cpu < 64, "group 0 only");
    let previous = unsafe { SetThreadAffinityMask(GetCurrentThread(), 1usize << cpu) };
    assert!(previous != 0, "SetThreadAffinityMask failed");
    println!(
        "{{\"pid\":{},\"cpu\":{},\"seconds\":{}}}",
        std::process::id(),
        cpu,
        seconds
    );
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let mut x = 0u64;
    while Instant::now() < end {
        x ^= spin(100_000);
    }
    std::hint::black_box(x);
}

//! `allcore [seconds=30] [threads=all]` — an all-core CPU load for the temperature validation: one
//! unpinned busy thread per logical CPU (integer multiply-add plus a small FMA loop), then exits.
//! Prints `{"pid":…}` first so a harness can stop it by PID.

fn spin(n: u64) -> u64 {
    let mut x = 0u64;
    let mut f = [1.000_001f64; 8];
    for i in 0..n {
        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(i));
        for v in f.iter_mut() {
            *v = v.mul_add(1.000_000_1, 1e-9);
        }
    }
    x ^ std::hint::black_box(f[0].to_bits())
}

fn main() {
    use std::time::{Duration, Instant};
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds: f64 = args.first().and_then(|v| v.parse().ok()).unwrap_or(30.0);
    let threads: usize = args
        .get(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    println!(
        "{{\"pid\":{},\"threads\":{threads},\"seconds\":{seconds}}}",
        std::process::id()
    );
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    let hs: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let mut acc = 0u64;
                while Instant::now() < end {
                    acc ^= spin(200_000);
                }
                acc
            })
        })
        .collect();
    let mut acc = 0;
    for h in hs {
        acc ^= h.join().unwrap_or(0);
    }
    std::hint::black_box(acc);
}

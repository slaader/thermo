//! A Rust share server with synthetic data, for interop tests against a Mac client:
//!
//! ```sh
//! printf '%s\n' "$PASSWORD" | cargo run -p thermo-share --example serve -- <bind> <private-dir> <seconds> [<username>]
//! ```
//!
//! Uses only `<private-dir>` (its own identity, config and accounts; with `<username>` it creates
//! that account from the password on stdin). Prints `pin <hex>` and `host <uuid>`, publishes a
//! 4-core synthetic snapshot every 250 ms and serves samples/minutes/disks, answers every `signal` with
//! `noWindow` (synthetic, nothing is acted on), then exits.

use std::io::BufRead;
use std::sync::Arc;
use std::time::Duration;
use thermo_core::clock::{continuous_now, unix_now};
use thermo_core::private_files::PrivateDir;
use thermo_share::{ServerOptions, ShareServer, ShareSource};
use thermo_wire::*;

struct Synthetic {
    session: String,
}

impl ShareSource for Synthetic {
    fn supports_pull(&self) -> bool {
        true
    }
    fn samples(&self, _after: Option<&ReadingCursor>, max: usize) -> Option<SamplesReply> {
        let now = unix_now().floor();
        let readings = (0..max.min(5) as u64)
            .map(|i| {
                let mut r = Reading::new(now - 5.0 + i as f64, 4);
                r.seq = i + 1;
                r.cpu = Some(12.5);
                r.covered = Some(1.0);
                r
            })
            .collect();
        Some(SamplesReply {
            session: self.session.clone(),
            observed_at: unix_now(),
            oldest_seq: Some(1),
            newest_seq: Some(5),
            gap: false,
            readings,
        })
    }
    fn minutes(&self, _after: Option<f64>, _max: usize) -> Option<MinutesReply> {
        Some(MinutesReply {
            observed_at: unix_now(),
            rows: vec![],
            more: false,
        })
    }
    /// "signal": always the Windows-only `noWindow` reply, to check how a client shows a state it
    /// may not know (nothing is acted on: the data here is synthetic).
    fn signal(&self, r: &SignalRequest) -> Option<SignalReply> {
        Some(SignalReply::new(
            SignalState::NoWindow,
            Some("synthetic.exe".into()),
            Some(thermo_core::process_control::no_window_message(
                "synthetic.exe",
                r.pid,
            )),
        ))
    }
    fn disks(&self) -> Option<DisksReply> {
        Some(DisksReply {
            observed_at: unix_now(),
            measured_at: Some(unix_now()),
            disks: vec![DiskSpace::new(
                "Rust test disk",
                "C:\\",
                "NTFS",
                1 << 40,
                1 << 39,
            )],
        })
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: serve <bind> <private-dir> <seconds> [<username>]  (password on stdin with a username)");
        std::process::exit(2);
    }
    let dir = PrivateDir::new(&args[1]);
    if let Some(user) = args.get(3) {
        let mut pw = String::new();
        std::io::stdin().lock().read_line(&mut pw).unwrap();
        dir.set_account(user, pw.trim_end_matches(['\r', '\n']))
            .expect("account");
    }
    let mut options = ServerOptions::new(dir, "Rust Thermo");
    options.bind = args[0].parse().expect("bind address");
    options.app_version = Some("0.15.0".into());
    options.app_build = Some(114);
    let session = thermo_core::accounts::new_uuid();
    let server = Arc::new(
        ShareServer::start(
            options,
            Arc::new(Synthetic {
                session: session.clone(),
            }),
        )
        .await
        .expect("server"),
    );
    println!(
        "pin {}\nhost {}\nlisten {}",
        server.pin(),
        server.host_id(),
        server.local_addr()
    );
    let seconds: u64 = args[2].parse().unwrap();
    let end = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut seq = 0;
    while tokio::time::Instant::now() < end {
        seq += 1;
        let mut s = SharedSnapshot {
            host: HostInfo {
                id: server.host_id(),
                name: "Rust Thermo".into(),
                model: "synthetic".into(),
                os: std::env::consts::OS.into(),
                cores: 4,
                groups: vec![CoreGroupInfo {
                    name: "CPU".into(),
                    ids: vec![0, 1, 2, 3],
                }],
                ..HostInfo::default()
            },
            ..Default::default()
        };
        s.session = session.clone();
        s.sequence = seq;
        s.sample_continuous = continuous_now();
        s.sample_unix = unix_now();
        s.sample_hz = Some(4);
        s.cores = (0..4)
            .map(|i| CoreReading {
                id: i,
                live: Some(10.0 * (i + 1) as f64),
                rolling: Some(10.0 * (i + 1) as f64),
                sample_coverage: 1.0,
                shares: vec![],
            })
            .collect();
        s.memory = Some(MemoryReading {
            used_bytes: 8 << 30,
            total_bytes: 64 << 30,
        });
        s.validate(None).expect("valid snapshot");
        server.publish(s);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    println!("connections at exit {}", server.connections());
    server.shutdown();
}

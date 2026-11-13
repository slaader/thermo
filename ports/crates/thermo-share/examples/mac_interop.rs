//! Live interop with a real Thermo host (a Mac or another port):
//!
//! ```sh
//! printf '%s\n' "$PASSWORD" | cargo run -p thermo-share --example mac_interop -- \
//!     <host> <port> <username> <expected-pin> [--update]
//! ```
//!
//! Confirms the pin (fetch_pin sends nothing), signs in with the account, reconnects with the token
//! at 250 ms, decodes and validates a few snapshots, one history, one samples / minutes / disks reply
//! (and `update` with `--update`, only for hosts ≥ build 113), then **revokes its own token** so no
//! device entry is left on the host. Prints a JSON summary; the token is never printed.

use std::io::BufRead;
use std::time::Duration;
use thermo_share::client::{fetch_pin, login, RemoteConnection, RemoteEvent};
use thermo_wire::{ReadingCursor, Subscription};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("usage: mac_interop <host> <port> <username> <expected-pin> [--update]  (password on stdin)");
        std::process::exit(2);
    }
    let (host, port, username, expected) = (
        &args[0],
        args[1].parse::<u16>().expect("port"),
        &args[2],
        &args[3],
    );
    let ask_update = args.iter().any(|a| a == "--update");
    let mut password = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut password)
        .expect("password on stdin");
    let password = password.trim_end_matches(['\r', '\n']);
    let mut summary = serde_json::Map::new();
    let fail = |step: &str, e: String| -> ! {
        eprintln!("FAIL {step}: {e}");
        std::process::exit(1)
    };

    let pin = fetch_pin(host, port)
        .await
        .unwrap_or_else(|e| fail("fetch_pin", e.to_string()));
    summary.insert("pin".into(), pin.clone().into());
    if pin != *expected {
        fail("pin", format!("host shows {pin}, expected {expected}"));
    }
    let invite = login(host, port, &pin, username, password, "Thermo Rust interop")
        .await
        .unwrap_or_else(|e| fail("login", e.to_string()));
    invite.validate().unwrap();
    summary.insert("hostID".into(), invite.host_id.clone().into());
    summary.insert("name".into(), invite.name.clone().into());

    let mut conn = RemoteConnection::connect(&invite, 250, None)
        .await
        .unwrap_or_else(|e| fail("hello", e.to_string()));
    summary.insert("appVersion".into(), serde_json::json!(conn.app_version));
    summary.insert("appBuild".into(), serde_json::json!(conn.app_build));
    let mut snaps = vec![];
    let mut cores = 0;
    while snaps.len() < 4 {
        match tokio::time::timeout(Duration::from_secs(5), conn.next_event()).await {
            Ok(Some(RemoteEvent::Snapshot { snapshot, age })) => {
                cores = snapshot.host.cores;
                snaps.push(serde_json::json!({
                    "sequence": snapshot.sequence, "age": (age * 1000.0).round() / 1000.0, "cores": snapshot.host.cores,
                    "owners": snapshot.owners.len(), "processes": snapshot.processes.len(), "history": snapshot.history.len(),
                    "traceAvailable": snapshot.trace_available, "power": snapshot.power.is_some(), "memory": snapshot.memory.is_some(),
                    "memoryBreakdown": snapshot.memory_breakdown.is_some(), "disks": snapshot.disks.as_ref().map(|d| d.len()),
                    "gpuWindows": snapshot.gpu_windows.as_ref().map(|d| d.len()), "trends": snapshot.trends.as_ref().map(|d| d.len()),
                    "sampleHz": snapshot.sample_hz, "model": snapshot.host.model, "os": snapshot.host.os,
                }));
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => fail("snapshots", format!("only {} snapshots", snaps.len())),
        }
    }
    summary.insert("snapshots".into(), snaps.into());

    conn.history(0);
    let history = loop {
        match tokio::time::timeout(Duration::from_secs(5), conn.next_event()).await {
            Ok(Some(RemoteEvent::History(h))) => break Some(h),
            Ok(Some(_)) => continue,
            _ => break None,
        }
    };
    summary.insert(
        "history".into(),
        serde_json::json!(history.map(|h| serde_json::json!({"core": h.core, "bins": h.bins.len(), "owners": h.bins.iter().map(|b| b.owners.len()).max()}))),
    );

    let mut r = Subscription::of("samples");
    r.max = Some(5);
    let samples = conn
        .request(r, Duration::from_secs(10))
        .await
        .unwrap_or_else(|| fail("samples", "no reply".into()));
    let s = samples
        .samples
        .clone()
        .unwrap_or_else(|| fail("samples", format!("reply type {}", samples.kind)));
    let session = s.session.clone();
    summary.insert("samples".into(), serde_json::json!({"session": s.session, "oldestSeq": s.oldest_seq, "newestSeq": s.newest_seq, "readings": s.readings.len(), "first": s.readings.first()}));
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut r = Subscription::of("samples");
    r.after = s.newest_seq.map(|seq| ReadingCursor {
        session,
        seq: seq.saturating_sub(2),
    });
    let next = conn
        .request(r, Duration::from_secs(10))
        .await
        .and_then(|m| m.samples)
        .unwrap_or_else(|| fail("samples cursor", "no reply".into()));
    summary.insert(
        "samplesAfterCursor".into(),
        serde_json::json!(next.readings.iter().map(|r| r.seq).collect::<Vec<_>>()),
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut r = Subscription::of("minutes");
    r.max = Some(3);
    r.after_minute = Some(thermo_core::clock::unix_now() - 600.0);
    let minutes = conn
        .request(r, Duration::from_secs(10))
        .await
        .and_then(|m| m.minutes)
        .unwrap_or_else(|| fail("minutes", "no reply".into()));
    summary.insert("minutes".into(), serde_json::json!({"rows": minutes.rows.len(), "more": minutes.more, "first": minutes.rows.first()}));
    tokio::time::sleep(Duration::from_millis(250)).await;
    let disks = conn
        .request(Subscription::of("disks"), Duration::from_secs(10))
        .await
        .and_then(|m| m.disks)
        .unwrap_or_else(|| fail("disks", "no reply".into()));
    summary.insert("disks".into(), serde_json::json!(disks.disks.iter().map(|d| serde_json::json!({"name": d.name, "fs": d.fs, "total": d.total, "temperature": d.temperature})).collect::<Vec<_>>()));
    if ask_update {
        let u = conn
            .request(Subscription::of("update"), Duration::from_secs(60))
            .await
            .and_then(|m| m.update);
        summary.insert("update".into(), serde_json::json!(u));
    }
    conn.ping();
    let rtt = loop {
        match tokio::time::timeout(Duration::from_secs(5), conn.next_event()).await {
            Ok(Some(RemoteEvent::Pong { rtt })) => break Some(rtt),
            Ok(Some(_)) => continue,
            _ => break None,
        }
    };
    summary.insert("pingRTT".into(), serde_json::json!(rtt));
    let _ = cores;

    // Leave nothing behind: revoke this token on the host.
    conn.revoke();
    let revoked = loop {
        match tokio::time::timeout(Duration::from_secs(5), conn.next_event()).await {
            Ok(Some(RemoteEvent::Revoked(ok))) => break ok,
            Ok(Some(_)) => continue,
            _ => break false,
        }
    };
    summary.insert("tokenRevoked".into(), revoked.into());
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::Value::Object(summary)).unwrap()
    );
    if !revoked {
        std::process::exit(1);
    }
}

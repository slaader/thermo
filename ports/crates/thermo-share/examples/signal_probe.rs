//! Live interop of the "signal" request (Mac 0.17) with a real Thermo host:
//!
//! ```sh
//! printf '%s\n' "$PASSWORD" | cargo run -p thermo-share --example signal_probe -- \
//!     <host> <port> <username> <expected-pin> <pid> <birth-µs> <quit|forceQuit>
//! ```
//!
//! Confirms the pin, signs in with the account, sends one `signal` for `(pid, birth)` and prints the
//! host's reply with the asking side's banner line, then revokes its own token so no device entry is
//! left. The host decides everything itself: with "Let my other computers quit my processes here" off
//! (the default) it answers `disabled` and touches nothing. Use only a PID you started yourself.

use std::io::BufRead;
use std::time::Duration;
use thermo_core::process_control;
use thermo_core::update_plan::HostPlatform;
use thermo_share::client::{fetch_pin, login, RemoteConnection, RemoteEvent};
use thermo_wire::{ProcessAction, SignalRequest, Subscription};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 7 {
        eprintln!("usage: signal_probe <host> <port> <username> <expected-pin> <pid> <birth-µs> <quit|forceQuit>  (password on stdin)");
        std::process::exit(2);
    }
    let (host, username, expected) = (&args[0], &args[2], &args[3]);
    let port: u16 = args[1].parse().expect("port");
    let pid: i64 = args[4].parse().expect("pid");
    let birth: u64 = args[5].parse().expect("birth");
    let action = ProcessAction::from_raw(&args[6])
        .filter(|a| a.remote())
        .expect("quit or forceQuit");
    let mut password = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut password)
        .expect("password on stdin");
    let password = password.trim_end_matches(['\r', '\n']);
    let fail = |step: &str, e: String| -> ! {
        eprintln!("FAIL {step}: {e}");
        std::process::exit(1);
    };
    let pin = fetch_pin(host, port)
        .await
        .unwrap_or_else(|e| fail("fetch_pin", e.to_string()));
    if !pin.eq_ignore_ascii_case(expected) {
        fail("pin", format!("host has {pin}, expected {expected}"));
    }
    let invite = login(host, port, &pin, username, password, "Thermo signal probe")
        .await
        .unwrap_or_else(|e| fail("login", e.message(true).to_string()));
    let mut conn = RemoteConnection::connect(&invite, 0, None)
        .await
        .unwrap_or_else(|e| fail("connect", e.to_string()));
    let mut r = Subscription::of("signal");
    r.cadence_ms = 0;
    r.signal = Some(SignalRequest::new(pid, birth, action));
    r.validate()
        .unwrap_or_else(|e| fail("request", e.to_string()));
    let started = std::time::Instant::now();
    let m = conn.request(r, Duration::from_secs(10)).await;
    let elapsed = started.elapsed().as_secs_f64();
    let reply = m.as_ref().and_then(|m| m.signal.clone());
    let summary = process_control::summary(
        reply.as_ref(),
        action,
        &invite.name,
        &format!("PID {pid}"),
        HostPlatform::Unknown,
        true,
    );
    // Leave nothing behind: revoke this token on the host.
    conn.revoke();
    let revoked = loop {
        match tokio::time::timeout(Duration::from_secs(5), conn.next_event()).await {
            Ok(Some(RemoteEvent::Revoked(ok))) => break ok,
            Ok(Some(_)) => continue,
            _ => break false,
        }
    };
    let out = serde_json::json!({
        "host": invite.name, "appVersion": conn.app_version, "appBuild": conn.app_build,
        "messageType": m.as_ref().map(|m| m.kind.clone()),
        "reply": reply, "seconds": elapsed, "summary": summary, "tokenRevoked": revoked,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    if !revoked {
        eprintln!("WARNING: the token was not revoked; remove the device 'Thermo signal probe' on the host");
        std::process::exit(3);
    }
}

//! Pairing, accounts and the share client: `hosts …`, `accounts …`, `sharing …`, `samples`.
//! Same files and locks as the app: `Sharing\config.json` (protected DACL, thermo-core
//! `PrivateDir`), `accounts.json` under `accounts.lock`, and `instance.lock` as the app-running
//! guard for pairing changes.

use crate::args::{exit, Args, CliError};
use crate::out::{self, mem, pct, temp};
use crate::Ctx;
use serde_json::{json, Value};
use std::fs::{File, OpenOptions, TryLockError};
use std::time::{Duration, Instant};
use thermo_core::private_files::{bounded_read, write_private, PrivateDir};
use thermo_share::client::{fetch_pin, login, PeerEvent, RemoteEvent, RemotePeer};
use thermo_wire::accounts::AccountRules;
use thermo_wire::{
    OwnerIdentity, PeerInvite, ReadingCursor, ShareConfig, SharedSnapshot, Subscription,
};

pub const PORT: u16 = 49286;
/// The app holds an exclusive lock on this file for its whole lifetime (Mac: `instance.lock` flock
/// in the same directory). Pairing changes take it too, so the CLI and the app never interleave.
pub const INSTANCE_LOCK: &str = "instance.lock";
pub const BUSY: &str =
    "Thermo is running; quit it first (tray icon → Quit, or thermo-app.exe --quit)";

fn busy() -> CliError {
    CliError::Failed(BUSY.into(), exit::BUSY)
}

/// Holds `instance.lock` while a pairing change runs; refuses (exit 5) while the app runs.
pub struct MutationLock {
    _file: File,
}

pub fn mutation_lock(ctx: &Ctx) -> Result<MutationLock, CliError> {
    if ctx.system.app_instance_present() {
        return Err(busy());
    }
    let dir = ctx.sharing()?;
    dir.prepare()
        .map_err(|e| CliError::failed(format!("{}: {e}", dir.root.display())))?;
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let path = dir.root.join(INSTANCE_LOCK);
    let f = o
        .open(&path)
        .map_err(|e| CliError::failed(format!("{}: {e}", path.display())))?;
    match f.try_lock() {
        Ok(()) => Ok(MutationLock { _file: f }),
        Err(TryLockError::WouldBlock) => Err(busy()),
        Err(TryLockError::Error(e)) => Err(CliError::failed(format!("{}: {e}", path.display()))),
    }
}

fn file_error(dir: &PrivateDir, what: &str, e: impl std::fmt::Display) -> CliError {
    CliError::failed(format!("{what} in {}: {e}", dir.root.display()))
}

pub fn load_config(ctx: &Ctx) -> Result<(PrivateDir, ShareConfig), CliError> {
    let dir = ctx.sharing()?;
    let c = dir
        .load_config()
        .map_err(|e| file_error(&dir, "invalid or unreadable config.json", e))?;
    Ok((dir, c))
}

/// Swift `resolveHost`: UUID, name or hostname (case-insensitive), unique.
pub fn resolve_host(peers: &[PeerInvite], key: &str) -> Result<String, CliError> {
    let k = key.to_lowercase();
    if let Some(p) = peers.iter().find(|p| p.host_id.to_lowercase() == k) {
        return Ok(p.host_id.clone());
    }
    let named: Vec<&PeerInvite> = peers
        .iter()
        .filter(|p| p.name.to_lowercase() == k || p.hostname.to_lowercase() == k)
        .collect();
    match named.len() {
        1 => Ok(named[0].host_id.clone()),
        0 => Err(CliError::Usage(format!(
            "no paired host {key} (see 'thermo hosts list')"
        ))),
        _ => Err(CliError::Usage(format!(
            "{key} is ambiguous; use the host id"
        ))),
    }
}

fn peer(ctx: &Ctx, key: &str) -> Result<PeerInvite, CliError> {
    let (_, c) = load_config(ctx)?;
    let id = resolve_host(&c.peers, key)?;
    c.peers
        .into_iter()
        .find(|p| p.host_id == id)
        .ok_or_else(|| CliError::Usage("no such host".into()))
}

/// One pull request; a `busy` reply (the server's 5-per-second limit) is retried after 250 ms, up
/// to three times.
async fn pull(peer: &RemotePeer, r: Subscription) -> Option<thermo_wire::ServerMessage> {
    for _ in 0..3 {
        match peer.request(r.clone(), Duration::from_secs(10)).await {
            Some(m) if m.kind == "busy" => tokio::time::sleep(Duration::from_millis(250)).await,
            other => return other,
        }
    }
    peer.request(r, Duration::from_secs(10)).await
}

pub fn runtime() -> Result<tokio::runtime::Runtime, CliError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| CliError::failed(format!("runtime: {e}")))
}

/// One line from stdin, or a no-echo prompt on a terminal. Never from arguments, and never from a
/// terminal whose echo could not be turned off (review phase 2, finding 2): then nothing is read
/// and the command fails with exit 2. The terminal's previous mode is restored on every path.
pub fn read_secret(ctx: &mut Ctx, prompt: &str) -> Result<Option<String>, CliError> {
    let guard = if ctx.interactive {
        let g = ctx.system.suppress_echo().map_err(|e| {
            CliError::Usage(format!(
                "cannot turn off echo on this terminal ({e}); the password was not read. \
                 Pass it on stdin instead, e.g. printf '%s\\n' \"$PW\" | thermo ... (PowerShell: $pw | thermo ...)"
            ))
        })?;
        let _ = write!(ctx.err, "{prompt}");
        let _ = ctx.err.flush();
        Some(g)
    } else {
        None
    };
    let mut line = String::new();
    let r = ctx.input.read_line(&mut line);
    if guard.is_some() {
        drop(guard);
        let _ = writeln!(ctx.err);
    }
    Ok(match r {
        Ok(n) if n > 0 => Some(line.trim_end_matches(['\r', '\n']).to_string()),
        _ => None,
    })
}

/// Mac `HostFormController.label()`: `thermo-<computer name>` (no `:` or control characters, 48).
pub fn login_label(computer: &str) -> String {
    let name: String = computer
        .replace(':', "-")
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    format!("thermo-{}", if name.is_empty() { "pc" } else { &name })
}

fn save_peer(dir: &PrivateDir, invite: &PeerInvite) -> Result<(), CliError> {
    let fail = || CliError::Failed("Could not save the host.".into(), exit::USAGE);
    let mut c = dir.load_config().map_err(|_| fail())?;
    let known = c.peers.iter().any(|p| p.host_id == invite.host_id);
    if c.host_id == invite.host_id || (!known && c.peers.len() >= 15) {
        return Err(fail());
    }
    c.peers.retain(|p| p.host_id != invite.host_id);
    c.peers.push(invite.clone());
    dir.save_config(&c).map_err(|_| fail())
}

// ---------------------------------------------------------------------------------------------
// hosts
// ---------------------------------------------------------------------------------------------

pub fn hosts_list(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let (_, c) = load_config(ctx)?;
    if a.json() {
        let v: Vec<Value> = c
            .peers
            .iter()
            .map(|p| json!({"host_id": p.host_id, "name": p.name, "hostname": p.hostname, "port": p.port, "fingerprint": p.pin}))
            .collect();
        ctx.json(Value::Array(v));
        return Ok(exit::OK);
    }
    if c.peers.is_empty() {
        ctx.line("No paired hosts.");
        return Ok(exit::OK);
    }
    let mut t = vec![vec![
        "ID".into(),
        "NAME".into(),
        "HOSTNAME".into(),
        "PORT".into(),
    ]];
    for p in &c.peers {
        t.push(vec![
            p.host_id.clone(),
            p.name.clone(),
            p.hostname.clone(),
            p.port.to_string(),
        ]);
    }
    ctx.table(&t);
    Ok(exit::OK)
}

/// `hosts login` = Mac `--login-host` / `--login-test`: failures exit 2 (the Mac's legacy code),
/// fingerprint confirmation exit 3, app running exit 5 (Docs/CLI.md).
pub fn hosts_login(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let save = !a.flag("--test");
    let host = a.word(0, "host")?.to_string();
    let user = a.need("--username")?.to_lowercase();
    let port = match a.opt("--port") {
        None => PORT,
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| CliError::Usage("--port must be 1–65535".into()))?,
    };
    let lock = if save {
        Some(mutation_lock(ctx)?)
    } else {
        None
    };
    let fail = |e: thermo_share::LoginError| CliError::Failed(e.message(true).into(), exit::USAGE);
    let rt = runtime()?;
    let pin = rt.block_on(fetch_pin(&host, port)).map_err(fail)?;
    let Some(accepted) = a.opt("--accept-pin") else {
        ctx.line(format!("fingerprint {pin}"));
        ctx.note("Compare it on the other computer, then rerun with --accept-pin <fingerprint>.");
        return Ok(exit::ACTION_REQUIRED);
    };
    let accepted = accepted.to_lowercase().replace(' ', "");
    if accepted != pin {
        return Err(fail(thermo_share::LoginError::PinChanged));
    }
    let Some(secret) =
        read_secret(ctx, &format!("Password for {user}@{host}: "))?.filter(|s| !s.is_empty())
    else {
        return Err(CliError::Failed(
            "Password expected on stdin.".into(),
            exit::USAGE,
        ));
    };
    let label = a.opt("--label").map(str::to_string).unwrap_or_else(|| {
        if save {
            login_label(&ctx.system.computer_name())
        } else {
            "login-test".into()
        }
    });
    let invite = rt
        .block_on(login(&host, port, &pin, &user, &secret, &label))
        .map_err(fail)?;
    if save {
        save_peer(&ctx.sharing()?, &invite)?;
    }
    drop(lock);
    ctx.line(format!(
        "Connected {} {}{}",
        invite.name,
        invite.host_id,
        if save { "" } else { " (test, not saved)" }
    ));
    Ok(exit::OK)
}

pub fn hosts_remove(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let (_, c) = load_config(ctx)?;
    let id = resolve_host(&c.peers, a.word(0, "host")?)?;
    let _lock = mutation_lock(ctx)?;
    let (dir, mut c) = load_config(ctx)?;
    let before = c.peers.len();
    c.peers.retain(|p| p.host_id != id);
    dir.save_config(&c)
        .map_err(|e| file_error(&dir, "could not save config.json", e))?;
    ctx.line(if before == c.peers.len() {
        "No such host".to_string()
    } else {
        format!("Removed {id} (its access token stays valid on that host until revoked there)")
    });
    Ok(exit::OK)
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * q) as usize]
}

/// `hosts test` = Mac `--network-test`: streams for `--seconds` (5–600, default 20) and prints one
/// JSON report; exit 3 when no snapshot arrived.
pub fn hosts_test(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    // Numbers first: nothing is loaded or connected for an invalid value.
    let seconds = a.number("--seconds", 20.0, 5.0, 600.0)?;
    let select_pid = match a.opt("--select-pid") {
        Some(_) => Some(a.integer("--select-pid", 0, 1, i32::MAX as i64)?),
        None => None,
    };
    let mut invite = peer(ctx, a.word(0, "host")?)?;
    if a.flag("--bad-token") {
        let t = PrivateDir::random(32).map_err(|e| CliError::failed(e.to_string()))?;
        invite.token = thermo_wire::util::base64_encode(&t);
    }
    if a.flag("--bad-pin") {
        invite.pin = "0".repeat(64);
    }
    let cycling = a.flag("--subscription-cycle");
    let verbose = a.flag("--verbose");
    let rt = runtime()?;
    let mut log: Vec<String> = vec![];
    let report = rt.block_on(async {
        let began = Instant::now();
        let (peer, mut events) = RemotePeer::start(invite);
        peer.subscribe(None, !cycling, if cycling { None } else { Some(0) });
        let mut selected = select_pid.map(|pid| OwnerIdentity::new(pid, 0, "application"));
        let (mut gpu, mut rolling_gpu, mut owner_loads) = (vec![], vec![], vec![]);
        let (mut times, mut ages) = (vec![], vec![]);
        let (mut bytes, mut trace, mut selection_ready, mut history, mut sums, mut offline) =
            (0usize, 0u64, 0u64, 0u64, 0u64, 0u64);
        let mut last: Option<Box<SharedSnapshot>> = None;
        let deadline = began + Duration::from_secs_f64(seconds);
        let mut cycle_at: Vec<(f64, bool)> = if cycling {
            (0..10)
                .flat_map(|c| [(7.0 + 8.0 * c as f64, true), (8.0 + 8.0 * c as f64, false)])
                .collect()
        } else {
            vec![]
        };
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let elapsed = now.duration_since(began).as_secs_f64();
            while cycle_at.first().is_some_and(|c| c.0 <= elapsed) {
                let (_, active) = cycle_at.remove(0);
                peer.subscribe(None, active, None);
            }
            let wait = deadline.duration_since(now).min(Duration::from_millis(250));
            let Ok(ev) = tokio::time::timeout(wait, events.recv()).await else {
                continue;
            };
            let Some(ev) = ev else { break };
            match ev {
                PeerEvent::Event(RemoteEvent::Snapshot { snapshot: s, age }) => {
                    let t = began.elapsed().as_secs_f64();
                    if let Some(g) = s.gpu {
                        gpu.push(g);
                    }
                    if let Some(g) = s.gpu_rolling {
                        rolling_gpu.push(g);
                    }
                    times.push(t);
                    ages.push(age);
                    bytes += serde_json::to_vec(&*s).map(|v| v.len()).unwrap_or(0);
                    if s.trace_available {
                        trace += 1;
                        for core in &s.cores {
                            if core.shares.iter().map(|x| x.ns).sum::<u64>() != s.span_ns {
                                sums += 1;
                            }
                        }
                    }
                    if let Some(req) = selected.clone().filter(|r| r.birth == 0) {
                        if let Some(found) = s
                            .owners
                            .iter()
                            .find(|o| o.identity.pid == req.pid && o.identity.kind == "application")
                        {
                            selected = Some(found.identity.clone());
                            peer.subscribe(Some(found.identity.clone()), true, Some(0));
                        }
                    }
                    if let Some(sel) = &selected {
                        if s.selections.contains(sel) {
                            selection_ready += 1;
                            if let Some(i) = s.owners.iter().position(|o| &o.identity == sel) {
                                if let Some(p) = s.processes.iter().find(|p| p.owner == i as i64) {
                                    owner_loads.push(p.rolling);
                                }
                            }
                        }
                    }
                    last = Some(s);
                }
                PeerEvent::Event(RemoteEvent::History(_)) => history += 1,
                PeerEvent::Offline { reason, retry } => {
                    offline += 1;
                    if verbose {
                        log.push(format!("Offline: {reason} (retry in {retry:.0} s)"));
                    }
                }
                PeerEvent::Connected {
                    app_version,
                    app_build,
                } => {
                    if verbose {
                        log.push(format!(
                            "Connected (Thermo {} build {})",
                            app_version.unwrap_or_default(),
                            app_build.map(|b| b.to_string()).unwrap_or_default()
                        ));
                    }
                }
                PeerEvent::SignedOut => {
                    if verbose {
                        log.push("Signed out by the host".into());
                    }
                }
                PeerEvent::Event(e) => {
                    if verbose {
                        log.push(format!("{e:?}").chars().take(200).collect());
                    }
                }
            }
        }
        peer.stop();
        let mut intervals: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]) * 1000.0).collect();
        intervals.sort_by(f64::total_cmp);
        let max = |v: &[f64]| v.iter().copied().reduce(f64::max).unwrap_or(-1.0);
        let min = |v: &[f64]| v.iter().copied().reduce(f64::min).unwrap_or(-1.0);
        let hz = if times.len() > 1 {
            (times.len() - 1) as f64 / (times[times.len() - 1] - times[0]).max(1e-9)
        } else {
            0.0
        };
        let report = json!({
            "subscription_cycle": cycling,
            "offline_transitions": offline,
            "duration_seconds": began.elapsed().as_secs_f64(),
            "samples": times.len(),
            "source_trace_samples": trace,
            "hz": hz,
            "interval_p95_ms": percentile(&intervals, 0.95),
            "max_age_seconds": ages.iter().copied().reduce(f64::max).unwrap_or(0.0),
            "mean_snapshot_bytes": if times.is_empty() { 0 } else { bytes / times.len() },
            "selected_owner_samples": selection_ready,
            "core_history_responses": history,
            "sum_errors": sums,
            "gpu_min": min(&gpu),
            "gpu_max": max(&gpu),
            "gpu_rolling_max": max(&rolling_gpu),
            "selected_owner_rolling_max": max(&owner_loads),
        });
        (report, last, times.len())
    });
    for l in log {
        ctx.note(l);
    }
    let (report, last, samples) = report;
    if let (Some(path), Some(s)) = (a.opt("--dump-last"), last) {
        if let Ok(data) = serde_json::to_vec(&*s) {
            let _ = write_private(std::path::Path::new(path), &data);
        }
    }
    ctx.json(report);
    Ok(if samples > 0 {
        exit::OK
    } else {
        exit::ACTION_REQUIRED
    })
}

/// `hosts pull-test` = Mac `--pull-test`: polls `samples` like Home Hub every `--interval` s (0.5–60,
/// default 15) for `--seconds` (5–3600, default 45), then `minutes` and `disks`. Exit 4 when a poll
/// failed, the stream had a gap or the sequence broke.
pub fn hosts_pull_test(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let seconds = a.number("--seconds", 45.0, 5.0, 3600.0)?;
    let interval = a.number("--interval", 15.0, 0.5, 60.0)?;
    let invite = peer(ctx, a.word(0, "host")?)?;
    let rt = runtime()?;
    let (report, ok) = rt.block_on(async {
        let began = Instant::now();
        let (peer, events) = RemotePeer::start(invite);
        // Events are not needed; dropping the receiver would stop the peer, so keep it.
        let _events = events;
        peer.subscribe(None, false, None);
        let (mut polls, mut readings, mut gaps, mut breaks, mut busy, mut failed, mut max_batch) =
            (0u64, 0usize, 0u64, 0u64, 0u64, 0u64, 0usize);
        let mut ages: Vec<f64> = vec![];
        let mut cursor: Option<ReadingCursor> = None;
        let mut last: Option<thermo_wire::Reading> = None;
        let mut session = String::new();
        let end = began + Duration::from_secs_f64(seconds + 2.0);
        let mut next = began + Duration::from_secs(2);
        while next < end {
            tokio::time::sleep_until(next.into()).await;
            next += Duration::from_secs_f64(interval);
            let mut r = Subscription::of("samples");
            r.after = cursor.clone();
            r.max = Some(600);
            let m = peer.request(r, Duration::from_secs(10)).await;
            polls += 1;
            let Some(m) = m else {
                failed += 1;
                continue;
            };
            if m.kind == "busy" {
                busy += 1;
                continue;
            }
            let Some(s) = m.samples else {
                failed += 1;
                continue;
            };
            if s.gap && cursor.is_some() {
                gaps += 1;
            }
            for x in &s.readings {
                if s.session == session {
                    if let Some(prev) = last.as_ref().map(|l| l.seq) {
                        if x.seq != prev + 1 {
                            breaks += 1;
                        }
                    }
                }
                last = Some(x.clone());
            }
            session = s.session.clone();
            readings += s.readings.len();
            max_batch = max_batch.max(s.readings.len());
            if let Some(newest) = s.readings.last() {
                cursor = Some(ReadingCursor {
                    session: s.session.clone(),
                    seq: newest.seq,
                });
                ages.push(s.observed_at - newest.t);
            }
        }
        tokio::time::sleep_until((began + Duration::from_secs_f64(seconds + 2.5)).into()).await;
        let mut m = Subscription::of("minutes");
        m.after_minute = Some(thermo_core::clock::unix_now() - 900.0);
        m.max = Some(30);
        let minutes = pull(&peer, m).await;
        let disks = pull(&peer, Subscription::of("disks")).await;
        peer.stop();
        let rows = minutes.as_ref().and_then(|m| m.minutes.as_ref());
        let disk_list: Vec<Value> = disks
            .as_ref()
            .and_then(|d| d.disks.as_ref())
            .map(|d| {
                d.disks
                    .iter()
                    .map(|x| json!({"name": x.name, "mount": x.mount, "total_gb": x.total as f64 / 1e9, "free_gb": x.free as f64 / 1e9, "used_gb": x.used as f64 / 1e9}))
                    .collect()
            })
            .unwrap_or_default();
        let report = json!({
            "seconds": began.elapsed().as_secs_f64(),
            "polls": polls,
            "readings": readings,
            "max_batch": max_batch,
            "gaps": gaps,
            "sequence_breaks": breaks,
            "busy": busy,
            "failed": failed,
            "max_newest_age_s": ages.iter().copied().reduce(f64::max).unwrap_or(-1.0),
            "last_reading": last.as_ref().map(out::to_value),
            "minute_rows_last_15m": rows.map_or(-1, |r| r.rows.len() as i64),
            "last_minute_row": rows.and_then(|r| r.rows.last()).map(out::to_value),
            "disks": disk_list,
        });
        (report, failed == 0 && gaps == 0 && breaks == 0)
    });
    // The Mac prints this report pretty-printed even for the legacy flag.
    let _ = writeln!(ctx.out, "{}", out::pretty(&report));
    Ok(if ok { exit::OK } else { exit::CHECK_FAILED })
}

pub fn samples(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let limit = a.integer("--limit", 60, 1, 600)? as usize;
    let invite = peer(ctx, a.need("--host")?)?;
    let name = invite.name.clone();
    let rt = runtime()?;
    let readings = rt.block_on(async {
        let began = Instant::now();
        let (peer, events) = RemotePeer::start(invite);
        let _events = events;
        peer.subscribe(None, false, None);
        tokio::time::sleep(Duration::from_secs(1)).await;
        loop {
            let mut r = Subscription::of("samples");
            r.max = Some(600);
            if let Some(s) = pull(&peer, r).await.and_then(|m| m.samples) {
                peer.stop();
                return Some(s.readings);
            }
            if began.elapsed() >= Duration::from_secs(15) {
                peer.stop();
                return None;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    let Some(all) = readings else {
        return Err(CliError::failed(format!(
            "no reply from {name} within 15 s"
        )));
    };
    let readings = &all[all.len().saturating_sub(limit)..];
    if a.json() {
        ctx.json(out::to_value(&readings));
        return Ok(exit::OK);
    }
    let mut t = vec![["TIME", "N", "CPU", "GPU", "CPU °C", "GPU °C", "MEMORY"]
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()];
    for x in readings {
        t.push(vec![
            out::time(x.t),
            x.n.to_string(),
            pct(x.cpu),
            pct(x.gpu),
            temp(x.cpu_temp),
            temp(x.gpu_temp),
            mem(x.mem_used),
        ]);
    }
    ctx.table(&t);
    Ok(exit::OK)
}

// ---------------------------------------------------------------------------------------------
// accounts (safe while the app runs: accounts.lock serialises with it)
// ---------------------------------------------------------------------------------------------

fn usernames(ctx: &Ctx) -> Result<Vec<String>, CliError> {
    let dir = ctx.sharing()?;
    let f = dir
        .load_accounts()
        .map_err(|e| file_error(&dir, "invalid or unreadable accounts.json", e))?;
    let mut v: Vec<String> = f.accounts.iter().map(|a| a.username.clone()).collect();
    v.sort();
    Ok(v)
}

pub fn accounts_list(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let names = usernames(ctx)?;
    if a.json() || ctx.legacy {
        ctx.json(json!(names));
    } else if names.is_empty() {
        ctx.line("No accounts.");
    } else {
        for n in names {
            ctx.line(n);
        }
    }
    Ok(exit::OK)
}

pub fn accounts_add(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let user = a.word(0, "username")?.to_lowercase();
    if !AccountRules::valid_username(&user) {
        return Err(CliError::failed(format!(
            "invalid username {user}: 1–32 characters a-z 0-9 _ . -, starting with a letter or digit"
        )));
    }
    let prompt = format!("Password for {user}: ");
    // Legacy `--add-account` too: a terminal gets the no-echo prompt (the Mac's readLine echoes).
    let secret = read_secret(ctx, &prompt)?;
    let Some(secret) = secret.filter(|s| !s.is_empty()) else {
        return Err(CliError::Usage("password expected on stdin".into()));
    };
    if !AccountRules::valid_password(&secret) {
        return Err(CliError::failed(
            "invalid password: 8–256 characters, no control characters",
        ));
    }
    let dir = ctx.sharing()?;
    dir.set_account(&user, &secret)
        .map_err(|e| file_error(&dir, "could not save the account", e))?;
    ctx.line(format!("Account {user} saved"));
    Ok(exit::OK)
}

pub fn accounts_remove(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let user = a.word(0, "username")?.to_lowercase();
    let dir = ctx.sharing()?;
    let found = dir
        .remove_account(&user)
        .map_err(|e| file_error(&dir, "could not update accounts.json", e))?;
    if ctx.legacy {
        ctx.line(if found {
            "Account removed"
        } else {
            "No such account"
        });
        return Ok(exit::OK);
    }
    if !found {
        return Err(CliError::failed(format!("no such account: {user}")));
    }
    ctx.line(format!("Account {user} removed"));
    Ok(exit::OK)
}

// ---------------------------------------------------------------------------------------------
// sharing
// ---------------------------------------------------------------------------------------------

/// TLS fingerprint of this host's identity, without creating one.
pub fn own_fingerprint(dir: &PrivateDir) -> Option<String> {
    let folder = dir.identity_dir();
    if !folder.exists() {
        return None;
    }
    thermo_share::identity::TlsIdentity::load(&folder)
        .ok()
        .map(|i| i.pin)
}

pub fn sharing_info(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let dir = ctx.sharing()?;
    let config = if dir.config_path().exists() {
        Some(load_config(ctx)?.1)
    } else {
        None
    };
    let accounts = usernames(ctx).unwrap_or_default();
    let fingerprint = own_fingerprint(&dir);
    let c = config
        .clone()
        .unwrap_or_else(|| ShareConfig::new(String::new()));
    if a.json() || ctx.legacy {
        let peers: Vec<Value> = c
            .peers
            .iter()
            .map(|p| json!({"host_id": p.host_id, "name": p.name, "hostname": p.hostname}))
            .collect();
        ctx.json(json!({
            "host_id": c.host_id,
            "enabled": c.enabled,
            "authorized_clients": c.clients.len(),
            "fingerprint": fingerprint.clone().unwrap_or_default(),
            "accounts": accounts,
            "peers": peers,
        }));
        return Ok(exit::OK);
    }
    let dash = || out::DASH.to_string();
    ctx.table(&[
        vec![
            "Sharing".into(),
            if config.is_none() {
                "no configuration (start Thermo once)".into()
            } else if c.enabled {
                "on".into()
            } else {
                "off".into()
            },
        ],
        vec![
            "Host ID".into(),
            if c.host_id.is_empty() {
                dash()
            } else {
                c.host_id.clone()
            },
        ],
        vec!["Fingerprint".into(), fingerprint.unwrap_or_else(dash)],
        vec!["Authorized clients".into(), c.clients.len().to_string()],
        vec!["Accounts".into(), accounts.join(", ")],
        vec![
            "Paired hosts".into(),
            c.peers
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
                .join(", "),
        ],
    ]);
    Ok(exit::OK)
}

fn save(dir: &PrivateDir, c: &ShareConfig) -> Result<(), CliError> {
    dir.save_config(c)
        .map_err(|e| file_error(dir, "could not save config.json", e))
}

pub fn sharing_enable(ctx: &mut Ctx, _a: &Args) -> Result<i32, CliError> {
    let _lock = mutation_lock(ctx)?;
    let (dir, mut c) = load_config(ctx)?;
    c.enabled = true;
    save(&dir, &c)?;
    Ok(exit::OK)
}

pub fn sharing_export_invite(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let file = a.word(0, "file")?.to_string();
    let hostname = a.need("--hostname")?.to_string();
    let client = a.opt("--client-id").map(str::to_string);
    if client
        .as_deref()
        .is_some_and(|c| !thermo_wire::util::is_uuid(c))
    {
        return Err(CliError::Failed(
            "--client-id must be a UUID".into(),
            exit::USAGE,
        ));
    }
    let _lock = mutation_lock(ctx)?;
    let (dir, mut c) = load_config(ctx)?;
    let identity = thermo_share::identity::TlsIdentity::load_or_create(&dir)
        .map_err(|e| file_error(&dir, "TLS identity", e))?;
    let secret = PrivateDir::random(32).map_err(|e| CliError::failed(e.to_string()))?;
    if let Some(id) = &client {
        c.clients.retain(|_, v| v != id);
    }
    if c.clients.len() >= 32 {
        return Err(CliError::Failed(
            "too many authorized clients (32)".into(),
            exit::USAGE,
        ));
    }
    let label = client.clone().unwrap_or_else(|| {
        format!(
            "Párování {}",
            &out::time(thermo_core::clock::unix_now())[..16]
        )
    });
    c.clients
        .insert(thermo_core::accounts::sha256_hex(&secret), label);
    c.enabled = true;
    let invite = PeerInvite {
        host_id: c.host_id.clone(),
        name: ctx.system.computer_name().chars().take(256).collect(),
        hostname,
        pin: identity.pin.clone(),
        token: thermo_wire::util::base64_encode(&secret),
        ..PeerInvite::default()
    };
    invite
        .validate()
        .map_err(|e| CliError::Failed(format!("invalid invite: {e}"), exit::USAGE))?;
    let data = serde_json::to_vec(&invite).map_err(|e| CliError::failed(e.to_string()))?;
    write_private(std::path::Path::new(&file), &data)
        .map_err(|e| CliError::failed(format!("{file}: {e}")))?;
    save(&dir, &c)?;
    Ok(exit::OK)
}

pub fn sharing_import_invite(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let file = a.word(0, "file")?;
    let data = bounded_read(std::path::Path::new(file))
        .map_err(|e| CliError::Failed(format!("{file}: {e}"), exit::USAGE))?;
    let invite: PeerInvite = serde_json::from_slice(&data)
        .map_err(|e| CliError::Failed(format!("{file}: {e}"), exit::USAGE))?;
    invite
        .validate()
        .map_err(|e| CliError::Failed(format!("{file}: invalid invite: {e}"), exit::USAGE))?;
    let _lock = mutation_lock(ctx)?;
    let dir = ctx.sharing()?;
    save_peer(&dir, &invite)?;
    Ok(exit::OK)
}

pub fn sharing_revoke_legacy(ctx: &mut Ctx, _a: &Args) -> Result<i32, CliError> {
    let _lock = mutation_lock(ctx)?;
    let (dir, mut c) = load_config(ctx)?;
    let before = c.clients.len();
    c.clients
        .retain(|_, v| AccountRules::parse_tag(v).is_some());
    save(&dir, &c)?;
    ctx.line(format!(
        "Removed {} legacy pairing token(s)",
        before - c.clients.len()
    ));
    Ok(exit::OK)
}

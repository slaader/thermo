//! Minimal GUI stand-in for testing `thermo-service --console`.
//!
//! `pipe-client [--seconds 8] [--hz 4] [--trace] [--restricted] [--pipe NAME]`
//!
//! `--restricted` opens the pipe while impersonating a restricted copy of the caller's token
//! (Administrators deny-only, privileges removed) — i.e. as the plain user — to test that the DACL
//! admits the configured user and refuses other non-admin principals.
//! Prints one JSON summary.

#[cfg(not(windows))]
fn main() {
    eprintln!("pipe-client: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let out = win::run();
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}

#[cfg(windows)]
mod win {
    use serde_json::{json, Value};
    use std::time::{Duration, Instant};
    use thermo_service::protocol::{encode, ClientMessage, Decoder, ServerMessage, PIPE_NAME};
    use thermo_service::win::pipe::PipeConn;
    use thermo_sys::pacing::distribution;
    use thermo_sys::windows::util::OwnedHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Security::{
        CreateRestrictedToken, CreateWellKnownSid, ImpersonateLoggedOnUser, RevertToSelf,
        WinBuiltinAdministratorsSid, DISABLE_MAX_PRIVILEGE, PSID, SID_AND_ATTRIBUTES,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
    };

    fn arg(name: &str) -> Option<String> {
        let a: Vec<String> = std::env::args().collect();
        a.iter()
            .position(|x| x == name)
            .and_then(|i| a.get(i + 1))
            .cloned()
    }
    fn flag(name: &str) -> bool {
        std::env::args().any(|x| x == name)
    }

    fn impersonate_restricted() -> Result<OwnedHandle, String> {
        unsafe {
            let mut t = HANDLE::default();
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_IMPERSONATE,
                &mut t,
            )
            .map_err(|e| e.to_string())?;
            let t = OwnedHandle(t);
            let mut sid = vec![0u8; 68];
            let mut len = sid.len() as u32;
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                None,
                Some(PSID(sid.as_mut_ptr() as *mut _)),
                &mut len,
            )
            .map_err(|e| e.to_string())?;
            let disable = [SID_AND_ATTRIBUTES {
                Sid: PSID(sid.as_mut_ptr() as *mut _),
                Attributes: 0,
            }];
            let mut r = HANDLE::default();
            CreateRestrictedToken(
                t.raw(),
                DISABLE_MAX_PRIVILEGE,
                Some(&disable),
                None,
                None,
                &mut r,
            )
            .map_err(|e| format!("CreateRestrictedToken: {e}"))?;
            let r = OwnedHandle(r);
            ImpersonateLoggedOnUser(r.raw())
                .map_err(|e| format!("ImpersonateLoggedOnUser: {e}"))?;
            Ok(r)
        }
    }

    pub fn run() -> Value {
        let pipe = arg("--pipe").unwrap_or_else(|| PIPE_NAME.to_string());
        let seconds: f64 = arg("--seconds").and_then(|v| v.parse().ok()).unwrap_or(8.0);
        let hz: u32 = arg("--hz").and_then(|v| v.parse().ok()).unwrap_or(4);
        let want_trace = flag("--trace");
        let restricted = flag("--restricted");
        let _token = if restricted {
            match impersonate_restricted() {
                Ok(t) => Some(t),
                Err(e) => return json!({"connected": false, "error": e}),
            }
        } else {
            None
        };
        let opened = PipeConn::open(&pipe);
        if restricted {
            unsafe {
                let _ = RevertToSelf();
            }
        }
        let mut conn = match opened {
            Ok(c) => c,
            Err(e) => return json!({"connected": false, "restricted": restricted, "error": e}),
        };
        let send = |conn: &mut PipeConn, m: &ClientMessage| {
            conn.write_all(&std::sync::Arc::new(encode(m).unwrap()), 5000)
                .map_err(|e| e.to_string())
        };
        let t0 = Instant::now();
        if let Err(e) = send(
            &mut conn,
            &ClientMessage::Hello {
                version: 1,
                client: "pipe-client".into(),
            },
        ) {
            return json!({"connected": true, "error": e});
        }
        let _ = send(&mut conn, &ClientMessage::Subscribe { hz });
        let trace_requested = Instant::now();
        if want_trace {
            let _ = send(&mut conn, &ClientMessage::Trace { on: true });
        }
        let mut dec = Decoder::default();
        let (mut frames, mut trace_frames, mut violations) = (0u64, 0u64, 0u64);
        let mut hello = Value::Null;
        let mut intervals = Vec::new();
        let mut last: Option<Instant> = None;
        let mut first_trace_ms = None;
        let mut states = Vec::new();
        let mut last_sample = Value::Null;
        let mut sample_intervals_ns = Vec::new();
        let mut bytes = 0usize;
        let mut error = None;
        while t0.elapsed().as_secs_f64() < seconds {
            if let Err(e) = conn.start_read() {
                error = Some(e.to_string());
                break;
            }
            if unsafe { WaitForSingleObject(conn.read_event(), 200) } != WAIT_OBJECT_0 {
                continue;
            }
            match conn.finish_read() {
                Ok(d) => {
                    bytes += d.len();
                    let d = d.to_vec();
                    dec.push(&d);
                }
                Err(e) => {
                    error = Some(e.to_string());
                    break;
                }
            }
            while let Ok(Some(m)) = dec.next_message::<ServerMessage>() {
                match m {
                    ServerMessage::Hello {
                        version,
                        server,
                        server_version,
                        pid,
                        client_user,
                        topology,
                    } => {
                        hello = json!({"version": version, "server": server, "server_version": server_version, "pid": pid, "client_user": client_user,
                                       "host": topology.host_name, "cpu": topology.cpu_name, "logical_cpus": topology.logical_cpus});
                    }
                    ServerMessage::Frame { sample } => {
                        frames += 1;
                        let now = Instant::now();
                        if let Some(l) = last {
                            intervals.push((now - l).as_secs_f64() * 1e3);
                        }
                        last = Some(now);
                        if let Some(i) = sample.interval_ns {
                            sample_intervals_ns.push(i as f64 / 1e6);
                        }
                        last_sample = json!({
                            "seq": sample.seq,
                            "cpu_total_busy": sample.cpu.as_ref().map(|c| c.total.busy),
                            "processes": sample.processes.ok().map(|p| p.len()),
                            "gpu_percent": sample.gpu.ok().and_then(|g| g.total_percent),
                            "memory_in_use": sample.memory.ok().and_then(|m| m.in_use),
                            "sensors": sample.sensors.iter().map(|s| format!("{} {:.0}°C", s.label, s.celsius)).collect::<Vec<_>>(),
                            "cpu_power_w": sample.power.cpu.ok().map(|p| p.watts),
                            "gpu_power_w": sample.power.gpu.ok().map(|p| p.watts),
                        });
                    }
                    ServerMessage::TraceFrame { frame } => {
                        trace_frames += 1;
                        if first_trace_ms.is_none() {
                            first_trace_ms = Some(trace_requested.elapsed().as_secs_f64() * 1e3);
                        }
                        if thermo_sys::trace::check_frame(&frame, frame.cpus.len()).is_err() {
                            violations += 1;
                        }
                    }
                    ServerMessage::TraceState {
                        running,
                        wanted,
                        reason,
                    } => {
                        states.push(json!({"running": running, "wanted": wanted, "reason": reason}))
                    }
                    ServerMessage::Pong => {}
                    ServerMessage::Error { message } => error = Some(message),
                    // Updater replies (phase 3b) are not requested by this probe.
                    ServerMessage::Update { .. } | ServerMessage::UpdateQuit { .. } => {}
                }
            }
        }
        if want_trace {
            let _ = send(&mut conn, &ClientMessage::Trace { on: false });
        }
        let _ = send(&mut conn, &ClientMessage::Subscribe { hz: 0 });
        std::thread::sleep(Duration::from_millis(100));
        json!({
            "connected": true,
            "restricted": restricted,
            "hello": hello,
            "seconds": t0.elapsed().as_secs_f64(),
            "frames": frames,
            "frame_arrival_ms": distribution(&intervals),
            "sample_interval_ms": distribution(&sample_intervals_ns),
            "trace_frames": trace_frames,
            "first_trace_frame_ms": first_trace_ms,
            "trace_invariant_violations": violations,
            "trace_states": states,
            "bytes": bytes,
            "last_sample": last_sample,
            "error": error,
        })
    }
}

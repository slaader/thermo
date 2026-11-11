//! thermo-service — privileged collector.
//!
//! ```text
//! thermo-service --console [--user-sid SID | --user DOMAIN\name] [--pipe NAME] [--trace-linger 0] [--dpc]
//!                [--run-seconds N]   (tests: stop by itself after N seconds, as on Ctrl-C)
//!                [--stats-every S]   (log own CPU % and memory every S seconds)
//! thermo-service            (started by the SCM as service "ThermoCollector"; phase 1 never installs it)
//! ```
//! In console mode the authorised user defaults to the user running the console. As a service the
//! user SID comes from HKLM\SOFTWARE\Thermo\Collector\AuthorizedUserSid (written by the installer in
//! phase 3); without it the service refuses to start rather than open the pipe to everyone.
//!
//! `--trace-linger` defaults to 0 since phase 2a: the client owns the Mac 0.13 demand rule (the app
//! keeps asking for the trace while a window shows this host or a live viewer watches, plus its own
//! 15 s linger, and keeps consuming frames meanwhile), so a second linger here would only keep ETW
//! running 15 s longer after the app said off.

#[cfg(not(windows))]
fn main() {
    eprintln!("thermo-service: Windows only in phase 1 (Linux: systemd unit in a later phase)");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(service::main());
}

#[cfg(windows)]
mod service {
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use thermo_service::protocol::PIPE_NAME;
    use thermo_service::win::security::{current_user_sid, lookup_account, validate_sid};
    use thermo_service::win::server::{log, run, ServerConfig};
    use thermo_sys::windows::trace::{install_cleanup, TraceConfig};
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    pub const SERVICE_NAME: &str = "ThermoCollector";
    static STOP: AtomicBool = AtomicBool::new(false);

    fn value(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    }

    fn config(args: &[String], user_sid: String) -> ServerConfig {
        ServerConfig {
            pipe_name: value(args, "--pipe").unwrap_or_else(|| PIPE_NAME.to_string()),
            user_sid,
            trace_linger: Duration::from_secs(
                value(args, "--trace-linger")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            ),
            max_clients: 8,
            trace: TraceConfig {
                dpc_isr: args.iter().any(|a| a == "--dpc"),
                ..Default::default()
            },
            stats_every: value(args, "--stats-every")
                .and_then(|v| v.parse().ok())
                .map(Duration::from_secs_f64),
        }
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|a| a == "--console") {
            let sid = if let Some(s) = value(&args, "--user-sid") {
                if let Err(e) = validate_sid(&s) {
                    eprintln!("{e}");
                    return 2;
                }
                s
            } else if let Some(u) = value(&args, "--user") {
                match lookup_account(&u) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("{e}");
                        return 2;
                    }
                }
            } else {
                match current_user_sid() {
                    Some(s) => s,
                    None => {
                        eprintln!("cannot read the current user's SID");
                        return 1;
                    }
                }
            };
            install_cleanup(&STOP);
            if let Some(n) = value(&args, "--run-seconds").and_then(|v| v.parse::<f64>().ok()) {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs_f64(n));
                    STOP.store(true, Ordering::SeqCst);
                });
            }
            log(format!("console mode, authorised user SID {sid}"));
            return match run(config(&args, sid), &STOP) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("thermo-service: {e}");
                    1
                }
            };
        }
        match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("thermo-service: not started by the service control manager ({e}).\nUse --console for an interactive run (elevated).");
                2
            }
        }
    }

    define_windows_service!(ffi_service_main, service_main);

    fn status(state: ServiceState, code: u32) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::from_secs(5),
            process_id: None,
        }
    }

    fn service_main(_arguments: Vec<OsString>) {
        let handler = move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                STOP.store(true, Ordering::SeqCst);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(handle) = service_control_handler::register(SERVICE_NAME, handler) else {
            return;
        };
        let sid = thermo_sys::windows::util::reg_string(
            windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Thermo\Collector",
            "AuthorizedUserSid",
        );
        let Some(sid) = sid.filter(|s| validate_sid(s).is_ok()) else {
            // ERROR_BAD_CONFIGURATION: never serve the pipe without a configured user.
            let _ = handle.set_service_status(status(ServiceState::Stopped, 1610));
            return;
        };
        let _ = handle.set_service_status(status(ServiceState::Running, 0));
        let code = match run(config(&[], sid), &STOP) {
            Ok(()) => 0,
            Err(_) => 1,
        };
        let _ = handle.set_service_status(status(ServiceState::Stopped, code));
    }
}

//! thermo-service — privileged collector.
//!
//! ```text
//! thermo-service --console [--user-sid SID | --user DOMAIN\name] [--pipe NAME] [--trace-linger 0] [--dpc]
//!                [--run-seconds N]   (tests: stop by itself after N seconds, as on Ctrl-C)
//!                [--stats-every S]   (log own CPU % and memory every S seconds)
//! thermo-service            (started by the SCM as service "ThermoCollector", installed by the MSI)
//! thermo-service msi-hook install|uninstall|rollback|purge-user-data …   (the MSI's custom actions)
//! thermo-service --print-version | --update-runner … | --update-sim-scm …  (the updater, update::entry)
//! ```
//! In console mode the authorised user defaults to the user running the console. As a service the
//! pipe admits the members of the local group `Thermo Users` (created by the installer); without
//! that group the service refuses to start rather than open the pipe to everyone. Service mode logs
//! to `%ProgramData%\Thermo\Logs\thermo-service.log` (`win::logfile`), never to a console.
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
    use thermo_sys::windows::trace::{install_cleanup, stop_registered_sessions, TraceConfig};
    use windows_service::service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::{define_windows_service, service_dispatcher};

    use thermo_service::install::SERVICE_NAME;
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
        // phase 3a: the installer's custom actions (thermo_service::win::msi).
        if args.first().map(String::as_str) == Some("msi-hook") {
            return thermo_service::win::msi::run(&args[1..]);
        }
        // phase 3b: the updater's runner, version probe and simulation helpers (update::entry).
        if let Some(code) = thermo_service::update::entry::dispatch(&args) {
            return code;
        }
        if args.iter().any(|a| a == "--console") {
            // phase 3b: `--update-sim-root <dir>` makes this a simulation service on its own pipe.
            let args = match thermo_service::update::entry::console(args) {
                Ok(a) => a,
                Err(code) => return code,
            };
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

    // --- service mode (phase 3a): SCM status, stop/shutdown, log file, `Thermo Users` pipe ACL ---

    static STATUS: std::sync::OnceLock<service_control_handler::ServiceStatusHandle> =
        std::sync::OnceLock::new();

    fn status(state: ServiceState, exit_code: ServiceExitCode, wait_s: u64) -> ServiceStatus {
        ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code,
            checkpoint: 0,
            wait_hint: Duration::from_secs(wait_s),
            process_id: None,
        }
    }

    fn report(state: ServiceState, exit_code: ServiceExitCode, wait_s: u64) {
        if let Some(h) = STATUS.get() {
            let _ = h.set_service_status(status(state, exit_code, wait_s));
        }
    }

    fn service_main(_arguments: Vec<OsString>) {
        let handler = move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                // The collector loop, the pipe listener and the trace manager poll STOP every
                // ≤ 250 ms; the trace manager stops the ETW session on its way out.
                STOP.store(true, Ordering::SeqCst);
                report(ServiceState::StopPending, ServiceExitCode::Win32(0), 10);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(handle) = service_control_handler::register(SERVICE_NAME, handler) else {
            return;
        };
        let _ = STATUS.set(handle);
        report(ServiceState::StartPending, ServiceExitCode::Win32(0), 10);
        let log_path = thermo_service::win::logfile::init();
        log(format!(
            "{SERVICE_NAME} starting: {} pid {}",
            thermo_version::display(),
            std::process::id()
        ));
        if let Err(e) = &log_path {
            log(format!("log file unavailable: {e}"));
        }
        // Stops every ETW session this process registered on a panic (the console handler it
        // also installs is inert in a service).
        install_cleanup(&STOP);
        // phase 3b: recover an interrupted update before anything of this build can fail (a new
        // build that does not come up is restarted by the SCM recovery actions and lands here).
        thermo_service::update::service::on_start();
        let sid = match thermo_service::win::group::group_sid() {
            Ok(s) => s,
            Err(e) => {
                // Never serve the pipe without the group. ERROR_BAD_CONFIGURATION; the recovery
                // actions (non-crash failures included) retry with backoff.
                log(format!(
                    "refusing to start: {e} (reinstall Thermo to recreate it)"
                ));
                report(ServiceState::Stopped, ServiceExitCode::Win32(1610), 0);
                return;
            }
        };
        log(format!(
            "pipe access: SYSTEM, Administrators and \"{}\" ({sid})",
            thermo_service::install::GROUP_NAME
        ));
        report(ServiceState::Running, ServiceExitCode::Win32(0), 0);
        let result = run(config(&[], sid), &STOP);
        stop_registered_sessions();
        let code = match result {
            Ok(()) => {
                log(format!("{SERVICE_NAME} stopped"));
                ServiceExitCode::Win32(0)
            }
            Err(e) => {
                log(format!("{SERVICE_NAME} failed: {e}"));
                ServiceExitCode::ServiceSpecific(1)
            }
        };
        report(ServiceState::Stopped, code, 0);
    }
}

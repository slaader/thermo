//! Command-line entry points of the updater inside `thermo-service.exe` (Windows):
//!
//! ```text
//! thermo-service --print-version [--update-sim-root <dir>]      {"version":…,"build":…} (the runner's probe of the installed build)
//! thermo-service --update-runner --run <id> [--update-sim-root <dir>]   (started by the service only)
//! thermo-service --update-sim-scm start|stop|status --update-sim-root <dir>   (simulation harness)
//! thermo-update-recover.exe --update-recover [--update-run <id>] [--update-sim-root <dir>]
//!                                          administrators (handed to a SYSTEM task) and the boot task:
//!                                          finish an interrupted update with no service (or no product) left
//! thermo-service --console --update-sim-root <dir> […]          a simulation service on its own pipe
//! ```

use super::layout::{simulation_root, Layout, REAL_PIPE};

fn value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Handles the updater's own modes; None = not one of them.
pub fn dispatch(args: &[String]) -> Option<i32> {
    if args.iter().any(|a| a == "--update-runner") {
        return Some(super::runner::main(args));
    }
    if args.iter().any(|a| a == "--update-recover") {
        return Some(super::runner::recover_entry(args));
    }
    if args.iter().any(|a| a == "--update-sim-scm") {
        return Some(super::effects::sim_scm_main(args));
    }
    if args.iter().any(|a| a == "--print-version") {
        let v = match value(args, "--update-sim-root") {
            Some(r) => match simulation_root(&r) {
                Ok(root) => match super::sim::installed(&Layout::simulation(&root)) {
                    Some(v) => v,
                    None => return Some(1),
                },
                Err(e) => {
                    eprintln!("{e}");
                    return Some(2);
                }
            },
            None => super::version::this(),
        };
        println!(
            "{}",
            serde_json::json!({"product": thermo_core::update::windows_feed::PRODUCT, "version": v.version, "build": v.build})
        );
        return Some(0);
    }
    None
}

/// Console mode: with `--update-sim-root <dir>` this process is a **simulation** service — its
/// updater uses the simulation root, and its pipe is the simulation pipe (never the real one). A
/// simulated product that "fails to start" exits here.
pub fn console(mut args: Vec<String>) -> Result<Vec<String>, i32> {
    let Some(raw) = value(&args, "--update-sim-root") else {
        super::service::configure(None);
        return Ok(args);
    };
    let root = simulation_root(&raw).map_err(|e| {
        eprintln!("{e}");
        2
    })?;
    let l = Layout::simulation(&root);
    match value(&args, "--pipe") {
        Some(p) if p.eq_ignore_ascii_case(REAL_PIPE) => {
            eprintln!("--update-sim-root never serves the real pipe {REAL_PIPE}");
            return Err(2);
        }
        Some(_) => {}
        None => args.extend(["--pipe".to_string(), l.pipe.clone()]),
    }
    match super::sim::product(&l) {
        Some(p) if !p.broken => {}
        Some(_) => {
            // Like a real build that fails after the service's first steps: the early recovery
            // hook (main.rs, before anything else can fail) still runs.
            super::service::configure(Some(root));
            super::service::on_start();
            eprintln!("simulated product is broken: the service does not start");
            return Err(1);
        }
        None => {
            eprintln!("no simulated product is installed in {}", root.display());
            return Err(1);
        }
    }
    super::service::configure(Some(root));
    Ok(args)
}

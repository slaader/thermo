//! `thermo update …` on Windows (Docs/UPDATES.md "Windows", Docs/CLI.md): the user side of the
//! service-installed update ([`thermo_service::update::client`]). Same commands, JSON keys and exit
//! codes as the Mac where they make sense:
//!
//! | Code | Windows meaning |
//! | --- | --- |
//! | 10 | `check`: a newer build is available |
//! | 11 | the `ThermoCollector` service is not installed, or this account may not use it (not in `Thermo Users`) |
//! | 12 | verification failed (signature, product/platform, size/SHA-256, byte cap, stale feed) |
//! | 13 | the new build failed its health check and was rolled back |
//! | 14 | the feed or the package could not be fetched |
//! | 15 | not configured: no feed URL, or no trusted keys installed |
//! | 16 | a rollback or recovery could not be verified; stays pending, `thermo update status` retries |
//! | 17 | degraded: the service is installed but not running / not answering |

use crate::args::{exit, Args, CliError};
use crate::Ctx;
use serde_json::json;
use thermo_service::update::client::{self, ClientError, Settings};
use thermo_service::update::proto::TestHooks;

fn fail(e: ClientError) -> CliError {
    CliError::Failed(e.message, e.code)
}

/// Simulation-only options and the feed URL scheme (shared by the Windows and Linux updaters).
pub fn validate_flags(a: &Args) -> Result<(), CliError> {
    let simulate = a.flag("--simulate");
    if a.opt("--prefix").is_some() && !simulate {
        return Err(CliError::Usage(
            "--prefix is only allowed with --simulate".into(),
        ));
    }
    if a.flag("--test-fail-health") && !simulate {
        return Err(CliError::Usage(
            "--test-fail-health is only allowed with --simulate".into(),
        ));
    }
    for o in ["--test-inject", "--test-health-delay", "--after-update"] {
        if a.opt(o).is_some() && !simulate {
            return Err(CliError::Usage(format!(
                "{o} is only allowed with --simulate"
            )));
        }
    }
    if let Some(f) = a.opt("--feed") {
        if !client::feed_url_ok(f) {
            return Err(CliError::Usage(
                "--feed must be an https:// or file:// URL".into(),
            ));
        }
    }
    Ok(())
}

/// The Mac's `Settings.validated`: simulation-only options, URL schemes, the timeout range.
pub fn settings(a: &Args) -> Result<Settings, CliError> {
    let simulate = a.flag("--simulate");
    if a.opt("--prefix").is_some() && !simulate {
        return Err(CliError::Usage(
            "--prefix is only allowed with --simulate".into(),
        ));
    }
    if a.flag("--test-fail-health") && !simulate {
        return Err(CliError::Usage(
            "--test-fail-health is only allowed with --simulate".into(),
        ));
    }
    for o in ["--test-inject", "--test-health-delay", "--after-update"] {
        if a.opt(o).is_some() && !simulate {
            return Err(CliError::Usage(format!(
                "{o} is only allowed with --simulate"
            )));
        }
    }
    if let Some(f) = a.opt("--feed") {
        if !client::feed_url_ok(f) {
            return Err(CliError::Usage(
                "--feed must be an https:// or file:// URL".into(),
            ));
        }
    }
    let prefix = if simulate {
        Some(a.opt("--prefix").ok_or_else(|| {
            CliError::Usage(format!(
                "--simulate needs --prefix <dir> (a directory containing {})",
                thermo_service::update::layout::SIMULATION_MARKER
            ))
        })?)
    } else {
        None
    };
    Settings::new(prefix, a.opt("--feed")).map_err(|e| {
        if e.code == 2 {
            CliError::Usage(e.message)
        } else {
            fail(e)
        }
    })
}

fn options(a: &Args) -> Result<client::ApplyOptions, CliError> {
    let timeout = a.integer("--timeout", 60, 5, 600)? as u64;
    let health_delay = match a.opt("--test-health-delay") {
        Some(_) => Some(a.number("--test-health-delay", 0.0, 0.0, 600.0)?),
        None => None,
    };
    if let Some(i) = a.opt("--test-inject") {
        if thermo_service::update::txn::Faults::parse(i).is_none() {
            return Err(CliError::Usage(format!(
                "--test-inject: crash-after:<step> or fail:<step>; steps: {}",
                thermo_service::update::txn::Faults::CRASH_POINTS.join(", ")
            )));
        }
    }
    Ok(client::ApplyOptions {
        allow_quarantined: a.flag("--allow-quarantined"),
        allow_no_rollback: a.flag("--allow-no-rollback"),
        timeout,
        test: TestHooks {
            inject: a.opt("--test-inject").map(String::from),
            fail_health: a.flag("--test-fail-health"),
            health_delay,
        },
        run_id: String::new(),
        open: a.flag("--open"),
        // `thermo update` never asks: it installs what the check it makes now offers.
        expect: None,
    })
}

/// `--to <build>` of `update rollback`.
fn target(a: &Args) -> Result<Option<i64>, CliError> {
    match a.opt("--to") {
        Some(_) => Ok(Some(a.integer("--to", 0, 1, 10_000_000)?)),
        None => Ok(None),
    }
}

/// `thermo update _validate-feed --envelope <file> --keys <file> [--archive <file>]
/// [--expect-build <b>]`: the client's own checks of a staged Windows release (every OS; used by
/// Tools/publish-windows-release.sh). Exit 0, or 12 with the reason.
pub fn validate_feed(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let env = a.need("--envelope")?;
    let keys_path = a.need("--keys")?;
    let keys = client::read_keys(std::path::Path::new(keys_path))
        .map_err(|e| CliError::Usage(format!("cannot read {keys_path}: {e}")))?;
    let expect = match a.opt("--expect-build") {
        Some(_) => Some(a.integer("--expect-build", 0, 1, 10_000_000)?),
        None => None,
    };
    if is_linux_envelope(std::path::Path::new(env)) {
        return validate_linux_feed(ctx, a, &keys, expect);
    }
    let m = client::validate_feed(
        std::path::Path::new(env),
        &keys,
        a.opt("--archive").map(std::path::Path::new),
        expect,
    )
    .map_err(fail)?;
    if a.json() {
        ctx.json(
            json!({"build": m.build, "version": m.version, "url": m.url, "size": m.size,
            "product": m.product, "platform": m.platform}),
        );
    } else {
        ctx.line(format!(
            "valid: {} (build {}), {}",
            m.version, m.build, m.url
        ));
    }
    Ok(exit::OK)
}

/// The envelope's manifest names the Linux product (peeked without trusting it; the signature is
/// verified by the validation that follows).
fn is_linux_envelope(path: &std::path::Path) -> bool {
    let Ok(b) = thermo_service::update::fsutil::read_bounded(path, 128 * 1024) else {
        return false;
    };
    let Ok(e) = serde_json::from_slice::<thermo_wire::updates::UpdateEnvelope>(&b) else {
        return false;
    };
    thermo_wire::util::base64_decode(&e.manifest)
        .and_then(|m| serde_json::from_slice::<serde_json::Value>(&m).ok())
        .and_then(|v| {
            v["product"]
                .as_str()
                .map(|p| p == thermo_core::update::linux_feed::PRODUCT)
        })
        .unwrap_or(false)
}

/// `_validate-feed` for a Linux release (publish-linux-release.sh): signature with `keys`, every
/// manifest rule, the expected build, the `.deb`'s size and SHA-256.
fn validate_linux_feed(
    ctx: &mut Ctx,
    a: &Args,
    keys: &[String],
    expect: Option<i64>,
) -> Result<i32, CliError> {
    let env = a.need("--envelope")?;
    let data = thermo_service::update::fsutil::read_bounded(std::path::Path::new(env), 128 * 1024)
        .map_err(|e| CliError::Failed(format!("{env}: {e}"), exit::VERIFICATION_FAILED))?;
    let m = thermo_core::update::open_linux(&data, keys)
        .map_err(|e| CliError::Failed(e.to_string(), exit::VERIFICATION_FAILED))?;
    if let Some(b) = expect.filter(|b| *b != m.build) {
        return Err(CliError::Failed(
            format!("invalid manifest: build {}, expected {b}", m.build),
            exit::VERIFICATION_FAILED,
        ));
    }
    if let Some(p) = a.opt("--archive") {
        thermo_core::update::verify_deb(std::path::Path::new(p), &m)
            .map_err(|e| CliError::Failed(e.to_string(), exit::VERIFICATION_FAILED))?;
    }
    if a.json() {
        ctx.json(
            json!({"build": m.build, "version": m.version, "url": m.url, "size": m.size,
            "product": m.product, "platform": m.platform, "minimumOS": m.minimum_os}),
        );
    } else {
        ctx.line(format!(
            "valid: {} (build {}), {}",
            m.version, m.build, m.url
        ));
    }
    Ok(exit::OK)
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    fn unavailable() -> CliError {
        CliError::Failed(
            "Updates are not configured: the Rust CLI updates Windows (ThermoCollector service) and Linux (dpkg); on a Mac use the Mac app's thermo".into(),
            exit::NOT_CONFIGURED,
        )
    }
    #[cfg(unix)]
    fn linux(ctx: &Ctx) -> bool {
        ctx.system.linux_host()
    }
    #[cfg(not(unix))]
    fn linux(_: &Ctx) -> bool {
        false
    }
    pub fn check(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        #[cfg(unix)]
        if linux(ctx) {
            return crate::linux::check(ctx, a);
        }
        settings(a)?;
        Err(unavailable())
    }
    pub fn apply(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        #[cfg(unix)]
        if linux(ctx) {
            return crate::linux::apply(ctx, a);
        }
        settings(a)?;
        options(a)?;
        Err(unavailable())
    }
    pub fn rollback(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        #[cfg(unix)]
        if linux(ctx) {
            return crate::linux::rollback(ctx, a);
        }
        settings(a)?;
        options(a)?;
        target(a)?;
        Err(unavailable())
    }
    pub fn status(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        #[cfg(unix)]
        if linux(ctx) {
            return crate::linux::status_update(ctx, a);
        }
        settings(a)?;
        Err(unavailable())
    }
    pub fn sim_app(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        if linux(ctx) {
            return Err(CliError::Usage(
                "update _sim-app is the Windows simulation's app stand-in; the Linux simulation runs the package's thermod".into(),
            ));
        }
        settings(a)?;
        Err(unavailable())
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;
    use thermo_service::update::client::ApplyOutcome;
    use thermo_service::update::proto::{RunResult, StatusInfo};

    fn report(ctx: &mut Ctx, a: &Args, r: &RunResult) -> i32 {
        if a.json() {
            ctx.json(serde_json::to_value(r).unwrap_or(Value::Null));
        } else {
            ctx.line(client::describe(r));
        }
        r.exit_code
    }

    pub fn check(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        let s = settings(a)?;
        let c = client::check(&s, a.flag("--allow-quarantined")).map_err(fail)?;
        let pending = client::status(&s).map(|st| st.pending).unwrap_or(false);
        let i = &c.info;
        let m = &i.manifest;
        if a.json() {
            ctx.json(json!({"status": i.status,
                "installed": {"version": i.installed.version, "build": i.installed.build},
                "available": {"version": m.version, "build": m.build, "notes": m.notes, "publishedAt": m.published_at,
                    "minimumOS": m.minimum_os, "revision": m.source.revision},
                "feed": c.url, "recovery_pending": pending, "rollback_package": i.rollback_package}));
        } else {
            ctx.table(&[
                vec![
                    "Installed".into(),
                    format!("{} (build {})", i.installed.version, i.installed.build),
                ],
                vec![
                    "Available".into(),
                    format!("{} · {}", m.offered(), m.published_at),
                ],
            ]);
            let mut text = format!("\n{}", i.explain);
            if i.status == "available" {
                text += &format!("\n{}\nInstall with: thermo update", m.notes);
            }
            ctx.line(text);
            if pending {
                ctx.line("An interrupted update will be recovered first (thermo update status).");
            }
        }
        Ok(i.code)
    }

    pub fn apply(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        let s = settings(a)?;
        let o = options(a)?;
        let json = a.json();
        let outcome = {
            let out = &mut *ctx.out;
            let mut say = |m: &str| {
                if !json {
                    let _ = writeln!(out, "{m}");
                    let _ = out.flush();
                }
            };
            client::apply(&s, &o, &mut say).map_err(fail)?
        };
        match outcome {
            ApplyOutcome::Nothing(c) => {
                if json {
                    ctx.json(json!({"result": "nothing_to_do", "status": c.status,
                        "installed": c.installed.build, "available": c.manifest.build}));
                } else {
                    ctx.line(format!(
                        "Nothing to install: {} (installed {} build {}, feed {}).",
                        c.explain,
                        c.installed.version,
                        c.installed.build,
                        c.manifest.offered()
                    ));
                }
                Ok(if c.code == exit::VERIFICATION_FAILED {
                    exit::VERIFICATION_FAILED
                } else {
                    exit::OK
                })
            }
            ApplyOutcome::Started { run_id, .. } => {
                if a.flag("--no-wait") {
                    if json {
                        ctx.json(json!({"runId": run_id, "result": "started"}));
                    }
                    return Ok(exit::OK);
                }
                let r = client::wait(&s, &run_id, Duration::from_secs(1800)).map_err(fail)?;
                Ok(report(ctx, a, &r))
            }
        }
    }

    fn confirm(ctx: &mut Ctx, a: &Args, question: &str) -> Result<(), CliError> {
        if a.flag("--yes") {
            return Ok(());
        }
        if !ctx.interactive {
            return Err(CliError::Failed(
                "not a terminal: add --yes to proceed without confirmation".into(),
                exit::ACTION_REQUIRED,
            ));
        }
        let _ = write!(ctx.out, "{question} [y/N] ");
        let _ = ctx.out.flush();
        let mut line = String::new();
        let _ = ctx.input.read_line(&mut line);
        let l = line.trim().to_lowercase();
        if l == "y" || l == "yes" {
            Ok(())
        } else {
            Err(CliError::Failed("cancelled".into(), exit::ACTION_REQUIRED))
        }
    }

    pub fn rollback(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        let s = settings(a)?;
        let o = options(a)?;
        let to = target(a)?;
        // Recover an interrupted transaction first, then choose the target against the restored
        // installation (review phase 3, finding 7).
        {
            let json = a.json();
            let out = &mut *ctx.out;
            client::recover_first(&s, &mut |m: &str| {
                if !json {
                    let _ = writeln!(out, "{m}");
                }
            })
            .map_err(fail)?;
        }
        let st = client::status(&s).map_err(fail)?;
        if st.busy {
            return Err(CliError::Failed(
                "another update, rollback or recovery is in progress (see 'thermo update status')"
                    .into(),
                exit::BUSY,
            ));
        }
        let cur = st
            .installed
            .clone()
            .ok_or_else(|| CliError::failed("Thermo is not installed"))?;
        if to == Some(cur.build) {
            if a.json() {
                ctx.json(json!({"result": "nothing_to_do", "build": cur.build}));
            } else {
                ctx.line(format!(
                    "Build {} is already installed; nothing to do.",
                    cur.build
                ));
            }
            return Ok(exit::OK);
        }
        let kept: Vec<(i64, String)> = st
            .store
            .iter()
            .filter(|p| p.build != cur.build)
            .map(|p| (p.build, p.version.clone()))
            .collect();
        let target = match to {
            Some(t) => kept.iter().find(|k| k.0 == t).cloned().ok_or_else(|| {
                CliError::failed(format!(
                    "build {t} is not kept (verified packages: {:?})",
                    kept.iter().map(|k| k.0).collect::<Vec<_>>()
                ))
            })?,
            None => match kept.iter().filter(|k| k.0 < cur.build).max_by_key(|k| k.0) {
                Some(k) => k.clone(),
                None => match kept.iter().max_by_key(|k| k.0) {
                    // Rolling *forward* needs an explicit --to (Mac rule).
                    Some(n) => {
                        return Err(CliError::Failed(
                            format!("the kept package (build {}) is newer than the installed build {}; use 'thermo update rollback --to {}' to go back to it", n.0, cur.build, n.0),
                            exit::ACTION_REQUIRED,
                        ))
                    }
                    None => return Err(CliError::failed("no previous verified package is kept; nothing to roll back to")),
                },
            },
        };
        if !a.json() {
            ctx.line(format!(
                "Roll back {} (build {}) → {} (build {}){}",
                cur.version,
                cur.build,
                target.1,
                target.0,
                if s.layout.simulate() {
                    " [simulation]"
                } else {
                    ""
                }
            ));
        }
        confirm(
            ctx,
            a,
            &format!("Restore {} (build {})?", target.1, target.0),
        )?;
        let run = client::rollback(&s, Some(target.0), Some(cur.build), &o).map_err(fail)?;
        if a.flag("--no-wait") {
            if a.json() {
                ctx.json(json!({"runId": run, "result": "started"}));
            }
            return Ok(exit::OK);
        }
        let r = client::wait(&s, &run, Duration::from_secs(1800)).map_err(fail)?;
        Ok(report(ctx, a, &r))
    }

    fn journal_line(st: &StatusInfo) -> String {
        let Some(j) = &st.journal else {
            return "none".into();
        };
        let g = |k: &str| j.get(k).cloned().unwrap_or(Value::Null);
        format!(
            "{} {}→{} {} (phase {}): {}",
            g("mode").as_str().unwrap_or("?"),
            g("from")["build"],
            g("to")["build"],
            g("result").as_str().unwrap_or("running"),
            g("phase").as_str().unwrap_or("?"),
            g("message").as_str().unwrap_or("")
        )
    }

    pub fn status(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        let s = settings(a)?;
        let mut recovery: Option<Value> = None;
        let mut st = match client::status(&s) {
            Ok(st) => st,
            // 17 = installed but not running; 11 = no service at all (the downgrade fallback's
            // uninstall was interrupted): an administrator recovers either (review phase 3, 2).
            Err(e) if e.code == exit::DEGRADED || e.code == exit::ROOT_STEP_REQUIRED => {
                // The service does not run. An interrupted update with a broken new build is
                // recovered here when this is an administrator (the store is readable).
                let Some(run) = client::recover_without_service(&s).map_err(fail)? else {
                    return Err(fail(e));
                };
                if !a.json() {
                    ctx.line(format!("The collector service is not running; recovering the interrupted update (run {run})"));
                }
                let r = client::wait(&s, &run, Duration::from_secs(1800)).map_err(fail)?;
                if !a.json() {
                    ctx.line(format!("Recovery: {} — {}", r.result, r.message));
                }
                recovery = Some(json!({"result": r.result, "message": r.message}));
                match client::status(&s) {
                    Ok(st) => st,
                    // The recovery could not bring a working service back (rollback incomplete):
                    // its own result is the answer, not the still-missing pipe.
                    Err(e) => {
                        let code = thermo_service::update::txn::exit_code(&r.result);
                        if code == 0 {
                            return Err(fail(e));
                        }
                        if a.json() {
                            ctx.json(json!({"recovery": recovery, "pending": true, "service": e.message}));
                            return Ok(code);
                        }
                        return Err(fail(ClientError::new(
                            code,
                            format!("{} — {}", r.message, e.message),
                        )));
                    }
                }
            }
            Err(e) => return Err(fail(e)),
        };
        if st.pending {
            if st.busy {
                recovery = Some(json!({"result": "in_progress", "message": journal_line(&st)}));
            } else if let Some(run) = client::recover(&s).map_err(fail)? {
                let r = client::wait(&s, &run, Duration::from_secs(1800)).map_err(fail)?;
                if !a.json() {
                    ctx.line(format!("Recovery: {} — {}", r.result, r.message));
                }
                recovery = Some(json!({"result": r.result, "message": r.message}));
                st = client::status(&s).map_err(fail)?;
            }
        }
        let last = client::last_check(&s);
        let incomplete = client::status_code(&st);
        let installed = st
            .installed
            .as_ref()
            .map(|v| format!("{} (build {})", v.version, v.build))
            .unwrap_or_else(|| "not installed".into());
        if a.json() {
            ctx.json(json!({
                "feed": s.envelope_url(), "trusted_keys": st.trusted_keys, "keys_problem": st.keys_problem,
                "installed": st.installed, "service": {"version": st.service_version, "build": st.service_build},
                "last_check": last, "last_result": st.journal, "recovery": recovery, "pending": st.pending,
                "busy": st.busy, "activity": st.activity, "quarantine": st.policy.quarantine, "highest_seen_build": st.policy.highest_seen_build,
                "store": st.store, "log": st.log, "simulate": st.simulate, "store_problem": st.store_problem,
            }));
            return Ok(incomplete);
        }
        let quarantine = st
            .policy
            .quarantine
            .iter()
            .map(|q| format!("{} ({})", q.build, q.reason))
            .collect::<Vec<_>>()
            .join(", ");
        let store = st
            .store
            .iter()
            .map(|p| format!("{}{}", p.build, if p.active { " (active)" } else { "" }))
            .collect::<Vec<_>>()
            .join(", ");
        ctx.table(&[
            vec![
                "Feed".into(),
                s.envelope_url().unwrap_or_else(|| "not configured".into()),
            ],
            vec![
                "Trusted keys".into(),
                match &st.keys_problem {
                    Some(p) => format!("0 — {p}"),
                    None => st.trusted_keys.to_string(),
                },
            ],
            vec!["Installed".into(), installed],
            vec![
                "Service".into(),
                format!(
                    "{} (build {}){}",
                    st.service_version,
                    st.service_build,
                    if st.simulate { " [simulation]" } else { "" }
                ),
            ],
            vec![
                "Last check".into(),
                last.map(|l| {
                    format!(
                        "{} at {}, offered {}",
                        l["status"].as_str().unwrap_or("?"),
                        l["checkedAt"].as_str().unwrap_or("?"),
                        l["available"].as_str().unwrap_or("?")
                    )
                })
                .unwrap_or_else(|| "never".into()),
            ],
            vec!["Last transaction".into(), journal_line(&st)],
            vec![
                "Running now".into(),
                if st.busy {
                    format!(
                        "yes — {}; installs and update-center rounds wait for it",
                        st.activity
                            .as_deref()
                            .unwrap_or("an update, rollback or recovery")
                    )
                } else {
                    "no".into()
                },
            ],
            vec![
                "Pending recovery".into(),
                if st.pending {
                    "yes".into()
                } else {
                    "no".into()
                },
            ],
            vec![
                "Kept packages".into(),
                if store.is_empty() {
                    "none".into()
                } else {
                    store
                },
            ],
            vec![
                "Quarantined".into(),
                if quarantine.is_empty() {
                    "none".into()
                } else {
                    quarantine
                },
            ],
            vec![
                "Highest seen".into(),
                st.policy.highest_seen_build.to_string(),
            ],
            vec!["Log".into(), st.log.clone()],
        ]);
        Ok(incomplete)
    }

    /// Hidden (simulation): a stand-in for the app — connects to the simulation pipe as
    /// `thermo-app`, quits on `UpdateQuit` (saving the reopen mark if its "window" is open, i.e.
    /// `<sim>\User\window-open` exists), and records every start in `<sim>\apps\started.log`.
    pub fn sim_app(_ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
        use thermo_service::protocol::ServerMessage;
        use thermo_service::win::client::CollectorClient;
        let s = settings(a)?;
        let root =
            s.layout.sim.clone().ok_or_else(|| {
                CliError::Usage("_sim-app needs --simulate --prefix <dir>".into())
            })?;
        let apps = root.join("apps");
        let _ = std::fs::create_dir_all(&apps);
        let pid = std::process::id();
        let reopened = a.opt("--after-update").and_then(|run| {
            client::take_reopen(&s)
                .filter(|v| v["runId"].as_str() == Some(run))
                .map(|_| run.to_string())
        });
        thermo_service::update::fsutil::append_log(
            &apps.join("started.log"),
            &format!(
                "start pid={pid} after_update={} reopened={}",
                a.opt("--after-update").unwrap_or("-"),
                reopened.as_deref().unwrap_or("-")
            ),
        );
        loop {
            match CollectorClient::connect(
                Some(&s.layout.pipe),
                thermo_service::update::apps::APP_CLIENT,
                3000,
            ) {
                Ok((mut c, _)) => loop {
                    match c.recv(1000) {
                        Ok(Some(ServerMessage::UpdateQuit { run_id })) => {
                            if root.join("User").join("window-open").exists() {
                                client::write_reopen(&s, &run_id, 0);
                            }
                            thermo_service::update::fsutil::append_log(
                                &apps.join("started.log"),
                                &format!("quit pid={pid} run={run_id}"),
                            );
                            return Ok(exit::OK);
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                },
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }
}

pub use imp::{apply, check, rollback, sim_app, status};

/// `thermo update _recover` (Linux only): the recovery entry point of
/// `thermo-recover.service` (Docs/UPDATES.md, "Linux").
pub fn recover_entry(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    #[cfg(unix)]
    if ctx.system.linux_host() {
        return crate::linux::recover_entry(ctx, a);
    }
    let _ = (ctx, a);
    Err(CliError::Usage(
        "update _recover is the Linux recovery entry point (thermo-recover.service)".into(),
    ))
}

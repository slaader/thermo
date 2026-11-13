//! `thermo` on Linux (headless v1, Docs/LINUX-INSTALL.md): the commands whose Windows versions ask
//! the SCM, the collector pipe or the MSI updater read systemd, `/run/thermo/status.json`, dpkg and
//! the Linux updater (`thermo_linux`) instead. Same command tree, JSON style and exit codes
//! (Docs/CLI.md, "Linux"). Selected when [`crate::platform::System::linux_host`] is true (the real
//! system on Linux; test fakes keep the Windows behaviour).

use crate::args::{exit, Args, CliError};
use crate::Ctx;
use serde_json::{json, Value};
use thermo_linux::layout::{self, Layout};
use thermo_linux::status::DaemonStatus;
use thermo_linux::update::config::Settings;
use thermo_linux::update::effects::{dpkg_installed, service_state};
use thermo_linux::update::run::{self as up, ApplyOptions};
use thermo_service::update::proto::RunResult;
use thermo_service::update::txn::Faults;

/// Commands that read or change the daemon's private data (`/var/lib/thermo`): as root the CLI
/// becomes the `thermo` user first; any other user is refused with a hint.
pub const AS_SERVICE_USER: &[&[&str]] = &[
    &["accounts", "list"],
    &["accounts", "add"],
    &["accounts", "remove"],
    &["sharing", "info"],
    &["sharing", "enable"],
    &["sharing", "export-invite"],
    &["sharing", "import-invite"],
    &["sharing", "revoke-legacy"],
    &["hosts", "list"],
    &["hosts", "login"],
    &["hosts", "remove"],
    &["hosts", "test"],
    &["hosts", "pull-test"],
    &["samples"],
    &["minutes"],
];

/// Becomes the daemon's user for `path` when needed. Skipped with `THERMO_CONFIG_ROOT` (a copy).
pub fn prepare(path: &[&str]) -> Result<(), CliError> {
    if std::env::var_os(crate::ROOT_ENV).is_some_and(|v| !v.is_empty()) {
        return Ok(());
    }
    if !AS_SERVICE_USER.contains(&path) {
        return Ok(());
    }
    let me = thermo_linux::privileges::euid();
    let svc = thermo_linux::privileges::lookup(layout::USER).map(|u| u.0);
    if me == 0 {
        thermo_linux::privileges::drop_to(layout::USER).map_err(CliError::failed)?;
        return Ok(());
    }
    if Some(me) != svc {
        return Err(CliError::failed(format!(
            "'{}' reads Thermo's private data in {}, which belongs to the '{}' service user: run it with sudo",
            path.join(" "),
            Layout::system().state().display(),
            layout::USER
        )));
    }
    Ok(())
}

fn daemon_status() -> Result<DaemonStatus, String> {
    DaemonStatus::load(&Layout::system().status_file())
}

fn unit_enabled(unit: &str) -> Option<String> {
    let mut c = thermo_linux::update::effects::command(thermo_linux::update::effects::SYSTEMCTL);
    c.args(["is-enabled", unit]);
    thermo_linux::update::effects::run(c, std::time::Duration::from_secs(20))
        .ok()
        .map(|(_, out, _)| out.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn settings() -> Option<Settings> {
    Settings::load(Layout::system(), None).ok()
}

pub fn status(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let package = dpkg_installed();
    let unit = service_state(layout::SERVICE);
    let enabled = unit_enabled(layout::SERVICE);
    let path_unit = service_state(layout::UPDATE_PATH_UNIT);
    let st = daemon_status();
    let now = thermo_core::clock::unix_now();
    let upd = settings().map(|s| up::status_value(&s));
    if a.json() {
        ctx.json(json!({
            "version": crate::VERSION, "build": crate::BUILD, "platform": "linux",
            "package": package.as_ref().map(|v| json!({"version": v.version, "build": v.build})),
            "service": unit.as_ref().map(|(a, s, p)| json!({"unit": layout::SERVICE, "active": a, "sub": s, "pid": p, "enabled": enabled})),
            "updateTrigger": path_unit.as_ref().map(|(a, s, _)| json!({"unit": layout::UPDATE_PATH_UNIT, "active": a, "sub": s})),
            "daemon": st.as_ref().ok(),
            "daemonError": st.as_ref().err(),
            "statusAgeSeconds": st.as_ref().ok().and_then(|s| s.age(now)),
            "update": upd,
            "cli": ctx.system.cli_on_path(),
        }));
        return Ok(exit::OK);
    }
    let mut rows: Vec<(String, String)> = vec![];
    rows.push((
        "thermo".into(),
        format!("{} (build {})", crate::VERSION, crate::BUILD),
    ));
    rows.push((
        "package".into(),
        package
            .map(|v| format!("thermo {} (build {})", v.version, v.build))
            .unwrap_or_else(|| "not installed (dpkg)".into()),
    ));
    rows.push((
        "service".into(),
        match &unit {
            Some((a, s, p)) => format!(
                "{} {a}/{s}{} ({})",
                layout::SERVICE,
                if *p > 0 {
                    format!(", pid {p}")
                } else {
                    String::new()
                },
                enabled.clone().unwrap_or_else(|| "?".into())
            ),
            None => format!("{}: systemctl not available", layout::SERVICE),
        },
    ));
    match &st {
        Ok(s) => {
            rows.push((
                "daemon".into(),
                format!(
                    "thermod {} (build {}), pid {}, {} Hz{}, {:.2} CPU s / {} samples, status {:.0} s old",
                    s.version,
                    s.build,
                    s.pid,
                    s.sample_hz,
                    if s.live_viewers { " (live viewer)" } else { "" },
                    s.cpu_seconds,
                    s.samples,
                    s.age(now).unwrap_or(0.0)
                ),
            ));
            rows.push((
                "host".into(),
                format!(
                    "{} — {} ({}), {} CPUs",
                    s.host_name,
                    s.os,
                    s.kernel.clone().unwrap_or_default(),
                    s.cores
                ),
            ));
            let sh = &s.sharing;
            rows.push((
                "sharing".into(),
                if sh.listening {
                    format!(
                        "listening on {} · fingerprint {} · {} account(s) · {} connection(s)",
                        sh.bind.clone().unwrap_or_default(),
                        sh.fingerprint.clone().unwrap_or_default(),
                        sh.accounts,
                        sh.connections
                    )
                } else if sh.enabled {
                    format!(
                        "not listening: {}",
                        sh.last_error.clone().unwrap_or_else(|| "starting".into())
                    )
                } else {
                    "off (--no-share)".into()
                },
            ));
            rows.push(("sensors".into(), format!("{} read", s.sensors.len())));
            for g in &s.gaps {
                rows.push(("  unavailable".into(), g.clone()));
            }
            rows.push(("gpu".into(), s.gpu.clone().unwrap_or_default()));
            for p in &s.power {
                rows.push(("power".into(), p.clone()));
            }
        }
        Err(e) => rows.push(("daemon".into(), format!("no status: {e}"))),
    }
    if let Some(u) = &upd {
        rows.push((
            "updates".into(),
            format!(
                "{} · {} key(s){}{}",
                u["feed"].as_str().unwrap_or("no feed"),
                u["trustedKeys"],
                u["lastCheck"]["status"]
                    .as_str()
                    .map(|c| format!(
                        " · last check {c} at {}",
                        u["lastCheck"]["checkedAt"].as_str().unwrap_or("?")
                    ))
                    .unwrap_or_else(|| " · never checked".into()),
                if u["pending"].as_bool() == Some(true) {
                    " · an interrupted update is pending (sudo thermo update status)"
                } else {
                    ""
                }
            ),
        ));
        if let Some(r) = u["lastRun"].as_object() {
            rows.push((
                "last update".into(),
                format!(
                    "{} — {} ({})",
                    r.get("result").and_then(Value::as_str).unwrap_or("?"),
                    r.get("message").and_then(Value::as_str).unwrap_or(""),
                    r.get("at").and_then(Value::as_str).unwrap_or("?")
                ),
            ));
        }
    }
    let w = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    for (k, v) in rows {
        ctx.line(format!("{k:<w$}  {v}"));
    }
    Ok(exit::OK)
}

#[derive(Default)]
struct Checks {
    rows: Vec<Value>,
    failed: bool,
}

impl Checks {
    fn add(&mut self, name: &str, ok: Option<bool>, detail: impl Into<String>, fix: &str) {
        let result = match ok {
            Some(true) => "ok",
            Some(false) => {
                self.failed = true;
                "fail"
            }
            None => "warn",
        };
        let fix = if ok == Some(true) { "" } else { fix };
        self.rows
            .push(json!({"check": name, "result": result, "detail": detail.into(), "fix": fix}));
    }
}

pub fn doctor(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let mut c = Checks::default();
    let me = up::this();
    let package = dpkg_installed();
    c.add(
        "package installed",
        Some(package.is_some()),
        package
            .as_ref()
            .map(|v| format!("thermo {} (build {})", v.version, v.build))
            .unwrap_or_else(|| "dpkg knows no installed thermo package".into()),
        "sudo apt install ./thermo_<version>-<build>_amd64.deb (Docs/LINUX-INSTALL.md)",
    );
    if let Some(p) = &package {
        c.add(
            "this binary is the package's",
            if *p == me { Some(true) } else { None },
            format!(
                "thermo {} (build {}), package build {}",
                me.version, me.build, p.build
            ),
            "Use /usr/bin/thermo, or finish the update: sudo thermo update status",
        );
    }
    let user = thermo_linux::privileges::lookup(layout::USER);
    c.add(
        "service user",
        Some(user.is_some()),
        user.map(|(u, g)| format!("{} (uid {u}, gid {g})", layout::USER))
            .unwrap_or_else(|| format!("no '{}' system user", layout::USER)),
        "sudo systemd-sysusers thermo.conf (or reinstall the package)",
    );
    let enabled = unit_enabled(layout::SERVICE);
    c.add(
        "service enabled",
        if enabled.as_deref() == Some("enabled") {
            Some(true)
        } else {
            None
        },
        format!(
            "{}: {}",
            layout::SERVICE,
            enabled.clone().unwrap_or_else(|| "unknown".into())
        ),
        "sudo systemctl enable thermo.service",
    );
    let unit = service_state(layout::SERVICE);
    let running = unit
        .as_ref()
        .is_some_and(|(a, s, p)| a == "active" && s == "running" && *p > 0);
    c.add(
        "service running",
        Some(running),
        unit.as_ref()
            .map(|(a, s, p)| format!("{a}/{s}, pid {p}"))
            .unwrap_or_else(|| "systemctl show failed".into()),
        "sudo systemctl start thermo.service; journalctl -u thermo.service -n 50",
    );
    let now = thermo_core::clock::unix_now();
    let st = daemon_status();
    match &st {
        Ok(s) => {
            let fresh = s.age(now).is_some_and(|a| a <= 10.0);
            let same_pid = unit.as_ref().is_some_and(|(_, _, p)| *p == s.pid);
            c.add(
                "daemon status",
                Some(fresh && same_pid),
                format!(
                    "pid {} ({}), updated {:.0} s ago",
                    s.pid,
                    if same_pid {
                        "the service's"
                    } else {
                        "not the service's pid"
                    },
                    s.age(now).unwrap_or(f64::NAN)
                ),
                "journalctl -u thermo.service -n 50",
            );
            c.add(
                "daemon version",
                if s.version == me.version && s.build == me.build {
                    Some(true)
                } else {
                    None
                },
                format!("thermod {} (build {})", s.version, s.build),
                "sudo systemctl restart thermo.service",
            );
            c.add(
                "sharing",
                Some(s.sharing.listening || !s.sharing.enabled),
                if s.sharing.listening {
                    format!(
                        "listening on {}, fingerprint {}",
                        s.sharing.bind.clone().unwrap_or_default(),
                        s.sharing.fingerprint.clone().unwrap_or_default()
                    )
                } else {
                    s.sharing
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "not listening".into())
                },
                "Is TCP 49286 in use? ss -ltnp 'sport = :49286'; journalctl -u thermo.service",
            );
            c.add(
                "accounts",
                if s.sharing.accounts > 0 {
                    Some(true)
                } else {
                    None
                },
                format!("{} connection account(s)", s.sharing.accounts),
                "sudo thermo accounts add <username> (the password other computers sign in with)",
            );
            let cpu_gap = s.gaps.iter().find(|g| g.starts_with("CPU"));
            c.add(
                "CPU temperature",
                if cpu_gap.is_none() { Some(true) } else { None },
                cpu_gap.cloned().unwrap_or_else(|| {
                    s.sensors
                        .iter()
                        .find(|x| x.starts_with("CPU"))
                        .cloned()
                        .unwrap_or_default()
                }),
                "Load the hwmon driver for this CPU (k10temp or coretemp): sudo modprobe k10temp",
            );
        }
        Err(e) => c.add(
            "daemon status",
            Some(false),
            e.clone(),
            "sudo systemctl restart thermo.service; journalctl -u thermo.service -n 50",
        ),
    }
    match settings() {
        Some(s) => {
            c.add(
                "update feed and keys",
                if s.feed_problem.is_some() {
                    Some(false)
                } else if s.configured() {
                    Some(true)
                } else {
                    None
                },
                format!(
                    "{} ({}) · {} key(s){}",
                    s.feed_problem
                        .clone()
                        .or_else(|| s.envelope_url())
                        .unwrap_or_else(|| "no feed".into()),
                    s.feed_source,
                    s.keys.len(),
                    s.keys_problem
                        .as_deref()
                        .map(|p| format!(" · {p}"))
                        .unwrap_or_default()
                ),
                "Set feed = <url> in /etc/thermo/update.conf; keys come with the package",
            );
            c.add(
                "update.conf",
                Some(s.config_problem.is_none()),
                s.config_problem.clone().unwrap_or_else(|| {
                    format!(
                        "{} readable; remote updates {}",
                        s.layout.config_file().display(),
                        if s.remote_updates { "allowed" } else { "off" }
                    )
                }),
                "Make /etc/thermo/update.conf readable (0644) and fix the line it names; until then remote updates are refused",
            );
            let v = up::status_value(&s);
            c.add(
                "no interrupted update",
                Some(v["pending"].as_bool() != Some(true)),
                if v["pending"].as_bool() == Some(true) {
                    "an update transaction is pending".to_string()
                } else {
                    "no pending transaction".into()
                },
                "sudo thermo update status (recovers it)",
            );
        }
        None => c.add("update feed and keys", None, "unreadable settings", ""),
    }
    let path_unit = service_state(layout::UPDATE_PATH_UNIT);
    c.add(
        "remote update trigger",
        if path_unit.as_ref().is_some_and(|(a, _, _)| a == "active") {
            Some(true)
        } else {
            None
        },
        path_unit
            .map(|(a, s, _)| format!("{}: {a}/{s}", layout::UPDATE_PATH_UNIT))
            .unwrap_or_else(|| "unknown".into()),
        "sudo systemctl enable --now thermo-update.path",
    );
    c.add(
        "firewall",
        None,
        "not checked (no standard firewall API): TCP 49286 must be reachable from the computers that view this one",
        "e.g. sudo ufw allow from 192.168.0.0/16 to any port 49286 proto tcp",
    );
    let code = if c.failed { exit::FAILURE } else { exit::OK };
    if a.json() {
        ctx.json(json!({"ok": !c.failed, "checks": c.rows}));
        return Ok(code);
    }
    for r in &c.rows {
        let mark = match r["result"].as_str() {
            Some("ok") => "ok  ",
            Some("fail") => "FAIL",
            _ => "warn",
        };
        ctx.line(format!(
            "{mark}  {}: {}",
            r["check"].as_str().unwrap_or(""),
            r["detail"].as_str().unwrap_or("")
        ));
        if let Some(f) = r["fix"].as_str().filter(|f| !f.is_empty()) {
            ctx.line(format!("      fix: {f}"));
        }
    }
    Ok(code)
}

/// One local read through the Linux collector (unprivileged): baseline, 1 s, second read.
pub fn read_sample() -> thermo_sys::model::Sample {
    use thermo_sys::model::{Collector, SampleOptions};
    let mut c = thermo_sys::linux::LinuxCollector::new();
    c.set_options(SampleOptions {
        processes: false,
        process_details: false,
        ..SampleOptions::default()
    });
    let _ = c.sample();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    c.sample()
}

/// `thermo sensors` rows on Linux: the shared rows with Linux terms.
pub fn sensors_rows(s: &thermo_sys::model::Sample) -> Vec<Vec<String>> {
    crate::mapping::sensors_rows(s)
        .into_iter()
        .map(|mut r| {
            if r.first().is_some_and(|k| k == "Page file in use") {
                r[0] = "Swap in use".into();
            }
            for c in r.iter_mut() {
                *c = c.replace("(no Windows equivalent)", "(no Linux equivalent)");
            }
            r
        })
        .collect()
}

/// `thermo sensors --json` on Linux: the Mac keys plus a "linux" section.
pub fn sensors_json(s: &thermo_sys::model::Sample) -> Value {
    let mut v = crate::mapping::sensors_json(s, Some(thermo_linux::privileges::euid() == 0));
    if let Some(mut w) = v.as_object_mut().and_then(|o| o.remove("windows")) {
        w["needsService"] = json!({
            "perCoreAttribution": "not available on Linux v1: per-core load comes from /proc/stat counters only",
        });
        w["powerExtra"] = json!(s
            .power
            .extra
            .iter()
            .map(|p| json!({"label": p.label, "watts": p.watts, "source": p.source}))
            .collect::<Vec<_>>());
        v["linux"] = w;
    }
    v
}

// ------------------------------------------------------------------------------------- update

fn fail(e: thermo_service::update::client::ClientError) -> CliError {
    CliError::Failed(e.message, e.code)
}

fn layout_of(a: &Args) -> Result<Layout, CliError> {
    if !a.flag("--simulate") {
        return Ok(Layout::system());
    }
    let p = a.opt("--prefix").ok_or_else(|| {
        CliError::Usage(format!(
            "--simulate needs --prefix <dir> (a directory containing {})",
            layout::SIM_MARKER
        ))
    })?;
    Ok(Layout::simulation(
        &layout::simulation_root(p).map_err(CliError::Usage)?,
    ))
}

fn load(a: &Args) -> Result<Settings, CliError> {
    crate::update::validate_flags(a)?;
    Settings::load(layout_of(a)?, a.opt("--feed")).map_err(CliError::Usage)
}

fn apply_options(a: &Args, reason: &str) -> Result<ApplyOptions, CliError> {
    let timeout = a.integer("--timeout", 60, 5, 600)? as u64;
    // Linux-only hooks around the policy write (review round 1, finding 3), then the shared ones.
    let inject = a.opt("--test-inject");
    let crash_before_policy = inject == Some("crash-after:policy");
    let fail_policy_write = inject == Some("fail:policy-write");
    let crash_after_marker = inject == Some("crash-after:marker");
    let mut faults = match inject
        .filter(|_| !crash_before_policy && !fail_policy_write && !crash_after_marker)
    {
        Some(i) => Faults::parse(i).ok_or_else(|| {
            CliError::Usage(format!(
                "--test-inject: crash-after:<step> or fail:<step>; steps: {}, policy; fail:policy-write",
                Faults::CRASH_POINTS.join(", ")
            ))
        })?,
        None => Faults::default(),
    };
    if a.flag("--test-fail-health") {
        faults.fail_at = Some("health".into());
    }
    Ok(ApplyOptions {
        allow_quarantined: a.flag("--allow-quarantined"),
        allow_no_rollback: a.flag("--allow-no-rollback"),
        timeout,
        faults,
        reason: reason.into(),
        unattended: a.flag("--unattended"),
        crash_before_policy,
        fail_policy_write,
        crash_after_marker,
    })
}

fn report(ctx: &mut Ctx, a: &Args, r: &RunResult) -> i32 {
    if a.json() {
        ctx.json(serde_json::to_value(r).unwrap_or(Value::Null));
    } else {
        ctx.line(format!("Result: {} — {}", r.result, r.message));
    }
    r.exit_code
}

pub fn check(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = load(a)?;
    let record = up::is_root() || s.layout.simulate();
    let c = up::check(&s, a.flag("--allow-quarantined"), record).map_err(fail)?;
    if a.json() {
        ctx.json(c.json());
    } else {
        ctx.line(format!(
            "Installed: {} (build {}) · offered: {} — {}",
            c.installed.version,
            c.installed.build,
            c.manifest.offered(),
            c.explain
        ));
    }
    Ok(c.code)
}

pub fn apply(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = load(a)?;
    let unattended = a.flag("--unattended");
    let o = apply_options(
        a,
        if unattended {
            "remote request"
        } else {
            "thermo update"
        },
    )?;
    let quiet = a.json();
    let say = |m: &str| {
        if !quiet {
            println!("{m}");
        }
    };
    let r = up::apply(&s, &o, &say);
    Ok(report(ctx, a, &r))
}

/// `thermo update _recover`: recovery only (review round 1, finding 2).
pub fn recover_entry(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = load(a)?;
    let quiet = a.json();
    let say = |m: &str| {
        if !quiet {
            println!("{m}");
        }
    };
    let r = up::recover_entry(&s, &say);
    Ok(report(ctx, a, &r))
}

pub fn rollback(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = load(a)?;
    let to = match a.opt("--to") {
        Some(_) => Some(a.integer("--to", 0, 1, 10_000_000)?),
        None => None,
    };
    if !a.flag("--yes") && !ctx.interactive {
        return Err(CliError::Failed(
            "update rollback needs --yes without a terminal".into(),
            exit::ACTION_REQUIRED,
        ));
    }
    let o = apply_options(a, "thermo update rollback")?;
    let quiet = a.json();
    let say = |m: &str| {
        if !quiet {
            println!("{m}");
        }
    };
    let r = up::rollback(&s, to, &o, &say);
    Ok(report(ctx, a, &r))
}

pub fn status_update(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    let s = load(a)?;
    let mut recovered = None;
    if up::is_root() || s.layout.simulate() {
        recovered = up::recover(&s, &|m| {
            if !a.json() {
                println!("{m}");
            }
        })
        .map_err(fail)?;
    }
    let mut v = up::status_value(&s);
    if let Some(r) = &recovered {
        v["recovered"] = serde_json::to_value(r).unwrap_or(Value::Null);
    }
    let incomplete = v["pending"].as_bool() == Some(true)
        && v["journal"]["result"].as_str() == Some("rollback_incomplete");
    let code = if incomplete {
        exit::ROLLBACK_INCOMPLETE
    } else {
        exit::OK
    };
    if a.json() {
        ctx.json(v);
        return Ok(code);
    }
    let line = |k: &str, val: String| format!("{k:<12} {val}");
    let mut lines = vec![
        line(
            "installed",
            v["installed"].as_str().unwrap_or("?").to_string(),
        ),
        line(
            "feed",
            format!(
                "{} ({})",
                v["feed"].as_str().unwrap_or("not configured"),
                v["feedSource"].as_str().unwrap_or("")
            ),
        ),
        line(
            "keys",
            format!(
                "{} trusted ({}){}",
                v["trustedKeys"],
                v["keysFile"].as_str().unwrap_or(""),
                v["keysProblem"]
                    .as_str()
                    .map(|p| format!(" — {p}"))
                    .unwrap_or_default()
            ),
        ),
        line(
            "remote",
            if v["remoteUpdates"].as_bool() == Some(true) {
                "other computers may ask this one to update".into()
            } else {
                "remote update requests are refused".to_string()
            },
        ),
        line("glibc", v["glibc"].as_str().unwrap_or("?").to_string()),
    ];
    if let Some(c) = v["lastCheck"].as_object() {
        lines.push(line(
            "last check",
            format!(
                "{} at {} (offered {})",
                c.get("status").and_then(Value::as_str).unwrap_or("?"),
                c.get("checkedAt").and_then(Value::as_str).unwrap_or("?"),
                c.get("available").and_then(Value::as_str).unwrap_or("?")
            ),
        ));
    }
    if let Some(r) = v["lastRun"].as_object() {
        lines.push(line(
            "last run",
            format!(
                "{} — {}",
                r.get("result").and_then(Value::as_str).unwrap_or("?"),
                r.get("message").and_then(Value::as_str).unwrap_or("")
            ),
        ));
    }
    if v["pending"].as_bool() == Some(true) {
        lines.push(line(
            "pending",
            format!(
                "transaction in phase {} (rerun as root to recover)",
                v["journal"]["phase"].as_str().unwrap_or("?")
            ),
        ));
    }
    let kept: Vec<String> = v["kept"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|k| {
            format!(
                "{}{}",
                k["build"],
                if k["active"].as_bool() == Some(true) {
                    "*"
                } else {
                    ""
                }
            )
        })
        .collect();
    lines.push(line(
        "kept",
        if kept.is_empty() {
            "none visible (the store is root-only)".into()
        } else {
            kept.join(", ")
        },
    ));
    let q: Vec<String> = v["quarantine"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| b.to_string())
        .collect();
    lines.push(line(
        "quarantine",
        if q.is_empty() {
            "none".into()
        } else {
            q.join(", ")
        },
    ));
    lines.push(line("log", v["log"].as_str().unwrap_or("").to_string()));
    for l in lines {
        ctx.line(l);
    }
    Ok(code)
}

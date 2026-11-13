//! `status` and `doctor`, Windows equivalents of the Mac's LaunchAgent / root-helper checks: the
//! installed app, the `ThermoCollector` service (SCM, read-only), the collector pipe, the sharing
//! configuration, the Windows Firewall rule for TCP 49286, the CLI on PATH and the update feed
//! (not configured in this phase → warning). Nothing here changes system state.

use crate::args::{exit, Args, CliError};
use crate::platform::{GroupState, InstalledApp, FIREWALL_RULE, GROUP_NAME, SERVICE_NAME};
use crate::share::{own_fingerprint, INSTANCE_LOCK, PORT};
use crate::{Ctx, BUILD, VERSION};
use serde_json::{json, Value};
use std::fs::{OpenOptions, TryLockError};
use thermo_wire::ShareConfig;

pub const PIPE: &str = r"\\.\pipe\thermo-collector";

/// Whether the app holds `instance.lock` (probed without creating the file; released at once).
pub fn instance_locked(ctx: &Ctx) -> bool {
    let Ok(dir) = ctx.sharing() else { return false };
    let Ok(f) = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.root.join(INSTANCE_LOCK))
    else {
        return false;
    };
    matches!(f.try_lock(), Err(TryLockError::WouldBlock))
}

enum Config {
    Missing,
    Invalid(String),
    Valid(ShareConfig),
}

fn config(ctx: &Ctx) -> (String, Config) {
    let Ok(dir) = ctx.sharing() else {
        return (String::new(), Config::Missing);
    };
    let path = dir.config_path();
    let shown = path.display().to_string();
    if !path.exists() {
        return (shown, Config::Missing);
    }
    match dir.load_config() {
        Ok(c) => (shown, Config::Valid(c)),
        Err(e) => (shown, Config::Invalid(e.to_string())),
    }
}

fn app_text(a: &Option<InstalledApp>) -> String {
    match a {
        Some(a) => format!(
            "{}{} {}",
            a.version.as_deref().unwrap_or("(version unknown)"),
            a.build.map(|b| format!(" (build {b})")).unwrap_or_default(),
            a.path
        ),
        None => "not installed".into(),
    }
}

/// `thermo doctor`'s verdict on the `Thermo Users` group: (ok/warn/fail, detail, fix).
fn group_check(g: &GroupState, elevated: Option<bool>) -> (Option<bool>, String, String) {
    let add = format!(
        "net localgroup \"{GROUP_NAME}\" %USERNAME% /add (elevated), then sign out and in again"
    );
    if !g.exists {
        return (
            Some(false),
            format!(
                "\"{GROUP_NAME}\" does not exist{}; the collector refuses to start without it",
                g.error
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default()
            ),
            "Reinstall Thermo (the installer creates the group)".into(),
        );
    }
    match (g.in_token, g.listed) {
        (Some(true), _) => (
            Some(true),
            format!("this account is a member of \"{GROUP_NAME}\""),
            String::new(),
        ),
        (_, Some(true)) => (
            Some(false),
            format!(
                "this account was added to \"{GROUP_NAME}\" after it signed in: the membership takes effect at the next sign-in"
            ),
            "Sign out and back in (or restart); a new SSH session also works".into(),
        ),
        _ if elevated == Some(true) => (
            None,
            format!(
                "not a member of \"{GROUP_NAME}\"; this elevated session reaches the collector as an administrator only"
            ),
            add,
        ),
        _ => (
            Some(false),
            format!("this account is not a member of \"{GROUP_NAME}\", so the collector refuses it"),
            add,
        ),
    }
}

pub fn status(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    #[cfg(unix)]
    if ctx.system.linux_host() {
        return crate::linux::status(ctx, a);
    }
    let sys = ctx.system;
    let installed = sys.installed_app();
    let service = sys.service();
    let pipe = sys.pipe();
    let firewall = sys.firewall();
    let launcher = sys.cli_on_path();
    let group = sys.group();
    let update = sys.update();
    let mutex = sys.app_instance_present();
    let locked = instance_locked(ctx);
    let (config_path, cfg) = config(ctx);
    let accounts = ctx
        .sharing()
        .ok()
        .and_then(|d| d.load_accounts().ok())
        .map_or(0, |f| f.accounts.len());
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let (enabled, host_id, peers) = match &cfg {
        Config::Valid(c) => (c.enabled, c.host_id.clone(), c.peers.len()),
        _ => (false, String::new(), 0),
    };
    if a.json() {
        let o = json!({
            "installed": installed.as_ref().map(|i| json!({"version": i.version, "build": i.build, "path": i.path, "source": i.source})),
            "group": {"name": GROUP_NAME, "exists": group.exists, "sid": group.sid, "member": group.listed, "in_token": group.in_token, "error": group.error},
            "binary": {"version": VERSION, "build": BUILD, "path": exe},
            "service": {"name": SERVICE_NAME, "installed": service.installed, "running": service.running(), "state": service.state,
                        "pid": service.pid, "program": service.program, "start_type": service.start_type, "error": service.error},
            "pipe": {"name": PIPE, "reachable": pipe.reachable, "server_version": pipe.server_version, "pid": pipe.pid, "error": pipe.error},
            "app": {"running": mutex || locked, "instance_mutex": mutex, "instance_lock": locked},
            "sharing": {"enabled": enabled, "host_id": host_id, "peers": peers, "accounts": accounts, "config": config_path,
                        "valid": !matches!(cfg, Config::Invalid(_))},
            "firewall": {"port": PORT, "present": !firewall.rules.is_empty(), "rules": firewall.rules, "blocking": firewall.blocking, "error": firewall.error},
            "update": update,
            "launcher": launcher,
        });
        ctx.json(o);
        return Ok(exit::OK);
    }
    let svc = if !service.installed {
        service
            .error
            .clone()
            .unwrap_or_else(|| format!("{SERVICE_NAME} not installed"))
    } else {
        let st = service.state.clone().unwrap_or_else(|| "?".into());
        match service.pid.filter(|p| *p > 0) {
            Some(p) => format!("{SERVICE_NAME} {st} (pid {p})"),
            None => format!("{SERVICE_NAME} {st}"),
        }
    };
    let pipe_text = if pipe.reachable {
        format!(
            "reachable (thermo-service {})",
            pipe.server_version.clone().unwrap_or_default()
        )
    } else {
        format!("not reachable: {}", pipe.error.clone().unwrap_or_default())
    };
    let sharing = match &cfg {
        Config::Valid(c) => format!(
            "{}, {} paired host(s), {accounts} account(s)",
            if c.enabled { "on" } else { "off" },
            c.peers.len()
        ),
        Config::Missing => "no configuration".into(),
        Config::Invalid(e) => format!("INVALID {config_path}: {e}"),
    };
    let fw = match (
        &firewall.error,
        firewall.rules.is_empty(),
        firewall.blocking.is_empty(),
    ) {
        (Some(e), _, _) => format!("unknown ({e})"),
        (None, _, false) => format!("BLOCKED by {}", firewall.blocking.join(", ")),
        (None, false, true) => format!("TCP {PORT} allowed ({})", firewall.rules.join(", ")),
        (None, true, true) => format!("no inbound rule for TCP {PORT}"),
    };
    let rows = vec![
        vec!["Installed".into(), app_text(&installed)],
        vec![
            "This binary".into(),
            format!("{VERSION} (build {BUILD}) {exe}"),
        ],
        vec!["Collector".into(), svc],
        vec!["Pipe".into(), pipe_text],
        vec![
            "Group".into(),
            match (group.exists, group.in_token, group.listed) {
                (false, _, _) => format!("\"{GROUP_NAME}\" missing"),
                (true, Some(true), _) => format!("member of \"{GROUP_NAME}\""),
                (true, _, Some(true)) => {
                    format!("member of \"{GROUP_NAME}\" from the next sign-in")
                }
                (true, _, _) => format!("not a member of \"{GROUP_NAME}\""),
            },
        ],
        vec![
            "App".into(),
            if mutex || locked {
                "running"
            } else {
                "not running"
            }
            .into(),
        ],
        vec!["Sharing".into(), sharing],
        vec!["Firewall".into(), fw],
        vec!["Updates".into(), update.line()],
        vec![
            "CLI".into(),
            launcher.unwrap_or_else(|| "thermo.exe not on PATH".into()),
        ],
    ];
    ctx.table(&rows);
    Ok(exit::OK)
}

#[derive(Default)]
struct Checks(Vec<Value>);

impl Checks {
    fn add(&mut self, name: &str, ok: Option<bool>, detail: impl Into<String>, fix: &str) {
        let result = match ok {
            None => "warn",
            Some(true) => "ok",
            Some(false) => "fail",
        };
        self.0
            .push(json!({"check": name, "result": result, "detail": detail.into(), "fix": fix}));
    }
}

pub fn doctor(ctx: &mut Ctx, a: &Args) -> Result<i32, CliError> {
    #[cfg(unix)]
    if ctx.system.linux_host() {
        return crate::linux::doctor(ctx, a);
    }
    let sys = ctx.system;
    let mut c = Checks::default();
    let installed = sys.installed_app();
    c.add(
        "app installed",
        Some(installed.is_some()),
        app_text(&installed),
        "Install Thermo with the Windows installer (MSI)",
    );
    let service = sys.service();
    c.add(
        "collector service",
        Some(service.installed),
        if service.installed {
            format!(
                "{SERVICE_NAME}, start {}, {}",
                service.start_type.clone().unwrap_or_else(|| "?".into()),
                service.program.clone().unwrap_or_default()
            )
        } else {
            service
                .error
                .clone()
                .unwrap_or_else(|| format!("{SERVICE_NAME} not installed"))
        },
        "The installer registers the ThermoCollector service; for development run thermo-service --console in an elevated console",
    );
    c.add(
        "collector running",
        Some(service.running()),
        match (&service.state, service.pid) {
            (Some(s), Some(p)) if p > 0 => format!("{s} (pid {p})"),
            (Some(s), _) => s.clone(),
            (None, _) => "not installed".into(),
        },
        "sc start ThermoCollector (elevated)",
    );
    let pipe = sys.pipe();
    c.add(
        "collector pipe",
        if pipe.reachable {
            Some(true)
        } else if service.running() {
            Some(false)
        } else {
            None
        },
        if pipe.reachable {
            format!(
                "{PIPE} (thermo-service {}, pid {})",
                pipe.server_version.clone().unwrap_or_default(),
                pipe.pid.unwrap_or(0)
            )
        } else {
            pipe.error.clone().unwrap_or_else(|| format!("{PIPE}: not reachable"))
        },
        "Restart the collector (sc stop/start ThermoCollector); the pipe admits SYSTEM, Administrators and the members of \"Thermo Users\" (see the group check)",
    );
    let (ok, detail, fix) = group_check(&sys.group(), sys.elevated());
    c.add("Thermo Users group", ok, detail, &fix);
    let (path, cfg) = config(ctx);
    let enabled = match &cfg {
        Config::Valid(conf) => {
            c.add("sharing configuration", Some(true), &path, "");
            conf.enabled
        }
        Config::Invalid(e) => {
            c.add(
                "sharing configuration",
                Some(false),
                format!("{path}: {e}"),
                "Restore config.json from a backup",
            );
            false
        }
        Config::Missing => {
            c.add(
                "sharing configuration",
                None,
                "not created yet (start Thermo once)",
                "",
            );
            false
        }
    };
    if enabled {
        if let Ok(dir) = ctx.sharing() {
            let fp = own_fingerprint(&dir);
            c.add(
                "sharing identity",
                if fp.is_some() { Some(true) } else { None },
                fp.unwrap_or_else(|| {
                    "no TLS identity yet (the app creates it when sharing starts)".into()
                }),
                "",
            );
        }
    }
    let fw = sys.firewall();
    let fix = format!("Reinstall Thermo (it creates \"{FIREWALL_RULE}\"), or (elevated): netsh advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow protocol=TCP localport=49286 remoteip=localsubnet");
    let fix = fix.as_str();
    match (&fw.error, fw.rules.is_empty(), fw.blocking.is_empty()) {
        (Some(e), _, _) => c.add(
            "firewall rule",
            None,
            format!("could not read the rules: {e}"),
            "",
        ),
        (None, _, false) => c.add(
            "firewall rule",
            Some(false),
            format!("TCP {PORT} blocked by {}", fw.blocking.join(", ")),
            "Remove or disable the blocking rule",
        ),
        (None, false, true) => c.add(
            "firewall rule",
            Some(true),
            format!("TCP {PORT} allowed by {}", fw.rules.join(", ")),
            "",
        ),
        (None, true, true) => c.add(
            "firewall rule",
            None,
            format!(
                "no inbound rule for TCP {PORT}{}",
                if enabled {
                    ": other computers and Home Hub cannot connect"
                } else {
                    " (needed once sharing is on)"
                }
            ),
            fix,
        ),
    }
    let u = sys.update();
    let incomplete =
        u.last_result.as_ref().and_then(|j| j["result"].as_str()) == Some("rollback_incomplete");
    let (result, detail, fix) = if u.pending_recovery && incomplete {
        (
            Some(false),
            format!(
                "an update could not be rolled back completely: {}",
                u.line()
            ),
            "Run thermo update status (as administrator if the service does not start)",
        )
    } else if !u.service_reachable {
        (
            None,
            format!(
                "cannot ask the collector service ({})",
                u.error.as_deref().unwrap_or("?")
            ),
            "Start ThermoCollector; updates are installed by the service",
        )
    } else if !u.configured {
        (
            None,
            u.line(),
            "Set the feed in Settings → Updates (or thermo update --feed <url>); the keys come with the installer",
        )
    } else {
        (Some(true), u.line(), "")
    };
    c.add("update feed", result, detail, fix);
    let launcher = sys.cli_on_path();
    c.add(
        "thermo on PATH",
        if launcher.is_some() { Some(true) } else { None },
        launcher.unwrap_or_else(|| "thermo.exe not on PATH".into()),
        "Add the folder with thermo.exe to PATH (the installer will)",
    );
    let failed = c.0.iter().any(|x| x["result"] == "fail");
    if a.json() {
        ctx.json(json!({"ok": !failed, "checks": c.0}));
    } else {
        let rows: Vec<Vec<String>> =
            c.0.iter()
                .map(|x| {
                    let mark = match x["result"].as_str() {
                        Some("ok") => "✓",
                        Some("warn") => "!",
                        _ => "✗",
                    };
                    vec![
                        mark.to_string(),
                        x["check"].as_str().unwrap_or("").to_string(),
                        x["detail"].as_str().unwrap_or("").to_string(),
                    ]
                })
                .collect();
        ctx.table(&rows);
        for x in &c.0 {
            let fix = x["fix"].as_str().unwrap_or("");
            if x["result"] != "ok" && !fix.is_empty() {
                ctx.line(format!("  → {}: {fix}", x["check"].as_str().unwrap_or("")));
            }
        }
    }
    Ok(if failed { exit::FAILURE } else { exit::OK })
}

//! `thermo` — the Thermo command line for Windows and Linux. Same command tree, flags,
//! output and exit codes as the Mac (`Docs/CLI.md`, `Sources/ThermoApp/Commands.swift`), adapted
//! where Windows differs: the collector is the `ThermoCollector` service instead of a LaunchAgent
//! plus root helpers, and the app is a separate binary (`Thermo.exe`), so this binary never
//! starts a GUI.
//!
//! Data locations are thermo-core's `paths` (shared with the app): `%APPDATA%\Thermo\Sharing`
//! (config.json, accounts.json + accounts.lock, identity-v4, instance.lock; protected DACL via
//! thermo-core `private_files`) and `%LOCALAPPDATA%\Thermo\History` (minute files).
//! `THERMO_CONFIG_ROOT=<dir>` replaces both with `<dir>\Sharing` and `<dir>\History` (tests and
//! copies; on macOS it is required so the Rust CLI never touches the Mac app's own files).

pub mod args;
pub mod legacy;
#[cfg(unix)]
pub mod linux;
pub mod local;
pub mod mapping;
pub mod out;
pub mod platform;
pub mod share;
pub mod status;
pub mod update;
#[cfg(windows)]
mod win;

use args::{exit, Args, CliError, Spec};
use platform::System;
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use thermo_core::private_files::PrivateDir;

/// Version and build of this binary: `Config/Version.txt` and `Config/BuildNumber.txt` through
/// `thermo-version`, the same constants the app (`ready`), the service (`hello`) and the MSI use.
pub const VERSION: &str = thermo_version::VERSION;
pub const BUILD: i64 = thermo_version::BUILD;
/// Environment override for the data root (the directory that holds `Sharing` and `History`).
pub const ROOT_ENV: &str = "THERMO_CONFIG_ROOT";

/// Where this user's Thermo data lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Private sharing directory (`PrivateDir` root).
    pub sharing: PathBuf,
    /// Minute files written by the app.
    pub history: PathBuf,
}

impl Paths {
    /// Both under one root (`<root>/Sharing`, `<root>/History`), as `THERMO_CONFIG_ROOT` sets them.
    pub fn under(root: impl Into<PathBuf>) -> Paths {
        let root = root.into();
        Paths {
            sharing: root.join("Sharing"),
            history: root.join("History"),
        }
    }
}

/// `$THERMO_CONFIG_ROOT`, else thermo-core's per-user `paths` (Windows: `%APPDATA%\Thermo\Sharing`
/// and `%LOCALAPPDATA%\Thermo\History`). macOS has no default here on purpose.
pub fn data_paths() -> Result<Paths, String> {
    if let Some(r) = std::env::var_os(ROOT_ENV).filter(|r| !r.is_empty()) {
        let p = PathBuf::from(r);
        if !p.is_absolute() {
            return Err(format!("{ROOT_ENV} must be an absolute path"));
        }
        return Ok(Paths::under(p));
    }
    // Linux: the system daemon's data (`/var/lib/thermo/Sharing`, `History`, owned by the `thermo`
    // user; commands that touch it run as that user, see `linux::prepare`).
    #[cfg(target_os = "linux")]
    {
        let l = thermo_linux::layout::Layout::system();
        return Ok(Paths {
            sharing: l.sharing(),
            history: l.history(),
        });
    }
    #[allow(unreachable_code)]
    if cfg!(target_os = "macos") {
        return Err(format!(
            "on macOS use the Mac app's thermo; the Rust port needs {ROOT_ENV}=<dir> (a copy, never the Mac's own files)"
        ));
    }
    match (
        thermo_core::paths::sharing_dir(),
        thermo_core::paths::history_dir(),
    ) {
        (Some(sharing), Some(history)) => Ok(Paths { sharing, history }),
        _ => {
            Err("cannot find the profile directory (APPDATA / LOCALAPPDATA / HOME not set)".into())
        }
    }
}

/// Everything a command touches: output streams, input, the data root and the OS probes.
pub struct Ctx<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    /// stdin is a terminal: passwords are prompted without echo instead of read from stdin.
    pub interactive: bool,
    pub paths: Result<Paths, String>,
    pub system: &'a dyn System,
    /// Running a legacy flag: compact JSON, historical exit 2 for failures.
    pub legacy: bool,
}

impl Ctx<'_> {
    fn paths(&self) -> Result<&Paths, CliError> {
        self.paths.as_ref().map_err(|e| CliError::failed(e.clone()))
    }
    pub fn sharing(&self) -> Result<PrivateDir, CliError> {
        Ok(PrivateDir::new(self.paths()?.sharing.clone()))
    }
    pub fn history(&self) -> Result<PathBuf, CliError> {
        Ok(self.paths()?.history.clone())
    }
    pub fn line(&mut self, s: impl AsRef<str>) {
        let _ = writeln!(self.out, "{}", s.as_ref());
    }
    pub fn error(&mut self, s: impl AsRef<str>) {
        let _ = writeln!(self.err, "thermo: {}", s.as_ref());
    }
    pub fn note(&mut self, s: impl AsRef<str>) {
        let _ = writeln!(self.err, "{}", s.as_ref());
    }
    /// One JSON document: pretty + sorted for subcommands, compact + sorted for legacy flags.
    pub fn json(&mut self, v: Value) {
        let text = if self.legacy {
            out::compact(&v)
        } else {
            out::pretty(&v)
        };
        self.line(text);
    }
    pub fn table(&mut self, rows: &[Vec<String>]) {
        let _ = out::table(self.out, rows);
    }
}

pub type Handler = fn(&mut Ctx, &Args) -> Result<i32, CliError>;

#[derive(Clone, Copy)]
pub enum Kind {
    Run(Handler),
    /// Exists on the Mac, not on Windows: exit 2 with this reason.
    Unsupported(&'static str),
}

#[derive(Clone, Copy)]
pub struct Command {
    pub path: &'static [&'static str],
    pub usage: &'static str,
    pub summary: &'static str,
    pub details: &'static str,
    /// Accepted flags/options not shown in the usage line.
    pub extra: &'static [&'static str],
    pub hidden: bool,
    pub kind: Kind,
    pub codes: Codes,
}

/// Exit-code convention of a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codes {
    Native,
    /// The Mac runs this subcommand through its legacy handler, so every failure is exit 2;
    /// 3 (action required), 4 (check failed) and 5 (busy, Docs/CLI.md) are kept.
    Legacy,
    /// [`Codes::Legacy`] only with `--json` (Mac `sensors --json`, `sharing info --json`).
    LegacyWithJson,
}

impl Command {
    pub fn spec(&self) -> Spec {
        Spec::new(self.usage, self.path.len(), self.extra)
    }
    const fn new(
        path: &'static [&'static str],
        usage: &'static str,
        summary: &'static str,
        kind: Kind,
    ) -> Command {
        Command {
            path,
            usage,
            summary,
            details: "",
            extra: &[],
            hidden: false,
            kind,
            codes: Codes::Native,
        }
    }
    const fn legacy_codes(mut self, c: Codes) -> Command {
        self.codes = c;
        self
    }
    const fn details(mut self, d: &'static str) -> Command {
        self.details = d;
        self
    }
    const fn extra(mut self, e: &'static [&'static str]) -> Command {
        self.extra = e;
        self
    }
    const fn hidden(mut self) -> Command {
        self.hidden = true;
        self
    }
}

/// Hidden simulation-only hooks of the Windows updater (Docs/UPDATES.md, "Windows: testing"); the
/// Mac's root/sudo hooks have no counterpart (there is no sudo step).
pub const UPDATE_TEST_FLAGS: &[&str] = &[
    "--test-fail-health",
    "--test-inject",
    "--test-health-delay",
    "--unattended",
];
const UPDATE_RUN_EXTRA: &[&str] = &[
    "--test-fail-health",
    "--test-health-hang",
    "--test-no-sudo",
    "--test-root-fail-install",
    "--test-root-fail-restore",
    "--test-root-fail-verify",
    "--test-no-atomic-swap",
    "--test-sudo-ticket-only",
    "--test-sudo-honour-ticket",
    "--test-inject",
    "--test-health-delay",
    "--test-root-crash",
    "--simulate",
    "--prefix",
    "--trust-key",
    "--feed",
    "--timeout",
    "--allow-quarantined",
    "--run-id",
    "--mode",
    "--expect-build",
    "--expect-current",
    "--keep-pid",
    "--to",
    "--label",
];
const INSTALL_LOCAL_EXTRA: &[&str] = &[
    "--test-fail-health",
    "--test-health-hang",
    "--test-no-sudo",
    "--test-root-fail-install",
    "--test-root-fail-restore",
    "--test-root-fail-verify",
    "--test-no-atomic-swap",
    "--test-sudo-ticket-only",
    "--test-sudo-honour-ticket",
    "--test-inject",
    "--test-health-delay",
    "--test-root-crash",
    "--test-bootstrap-fail",
    "--yes",
];

/// The command table: every command of Docs/CLI.md, implemented, adapted or explicitly unsupported.
pub static COMMANDS: &[Command] = &[
    Command::new(&["status"], "thermo status [--json]", "Installed version, collector service, sharing and update state (Windows: pipe, firewall; Linux: systemd, daemon status)", Kind::Run(status::status)),
    Command::new(&["doctor"], "thermo doctor [--json]", "Check the installation and print fixes; exit 1 if any check fails", Kind::Run(status::doctor)),
    Command::new(&["version"], "thermo version [--json]", "Version (semver) and build of this binary; also --version", Kind::Run(local::version)),
    Command::new(&["sensors"], "thermo sensors [--json]", "One local sensor read: GPU, memory, page file, temperatures", Kind::Run(local::sensors)).legacy_codes(Codes::LegacyWithJson)
        .details("Same keys as the Mac's --sensors where Windows has a counterpart (memPressure is null: Windows has no pressure level); Windows-only values are under \"windows\". Read in this process without the service: CPU temperature (PawnIO driver) and the per-core breakdown by app (ETW) need the ThermoCollector service."),
    Command::new(&["disks"], "thermo disks [--json]", "Local disk space as reported to Home Hub", Kind::Run(local::disks)),
    Command::new(&["minutes"], "thermo minutes [--last <minutes>] [--limit <n>] [--json]", "Per-minute history rows stored on this PC (default: last 15 minutes)", Kind::Run(local::minutes)),
    Command::new(&["samples"], "thermo samples --host <id|name> [--limit <n>] [--json]", "Latest 1 s readings from a paired host over the pull API", Kind::Run(share::samples))
        .details("1 s readings live only in the running collector's memory, so they are read over the network from a paired host."),
    Command::new(&["hosts", "list"], "thermo hosts list [--json]", "Paired hosts this PC shows", Kind::Run(share::hosts_list)),
    Command::new(&["hosts", "add"], "thermo hosts add <hostname> --username <user>", "Set up a Mac over SSH (password on stdin) and pair it",
        Kind::Unsupported("hosts add (SSH onboarding) is not available on Windows or Linux yet; sign in with an account instead: thermo hosts login <host> --username <user>")),
    Command::new(&["hosts", "login"], "thermo hosts login <host> --username <user> [--accept-pin <fingerprint>] [--label <label>] [--test]", "Sign in to a host with a connection account (password on stdin)", Kind::Run(share::hosts_login))
        .details("Without --accept-pin prints the TLS fingerprint and exits 3. --test signs in without saving (alias of --login-test). Alias of --login-host. --port <n> connects to another port than 49286.")
        .extra(&["--test", "--port"]).legacy_codes(Codes::Legacy),
    Command::new(&["hosts", "remove"], "thermo hosts remove <id|name>", "Forget a paired host locally (does not revoke its token remotely; quit Thermo first)", Kind::Run(share::hosts_remove)),
    Command::new(&["hosts", "test"], "thermo hosts test <id|name> [--seconds <s>] [--select-pid <pid>] [--dump-last <file>] [--subscription-cycle] [--bad-token] [--bad-pin] [--verbose]", "Live stream test against a paired host (JSON report); alias of --network-test", Kind::Run(share::hosts_test))
        .extra(&["--subscription-cycle", "--bad-token", "--bad-pin"]).legacy_codes(Codes::Legacy),
    Command::new(&["hosts", "pull-test"], "thermo hosts pull-test <id|name> [--seconds <s>] [--interval <s>]", "Poll a paired host like Home Hub does (JSON report); alias of --pull-test", Kind::Run(share::hosts_pull_test)).legacy_codes(Codes::Legacy),
    Command::new(&["accounts", "list"], "thermo accounts list [--json]", "Connection accounts other computers and Home Hub sign in with", Kind::Run(share::accounts_list)),
    Command::new(&["accounts", "add"], "thermo accounts add <username>", "Create or reset an account; password is read from stdin (prompted on a terminal)", Kind::Run(share::accounts_add)),
    Command::new(&["accounts", "remove"], "thermo accounts remove <username>", "Delete an account", Kind::Run(share::accounts_remove)),
    Command::new(&["sharing", "info"], "thermo sharing info [--json]", "Sharing state, TLS fingerprint, accounts and peers", Kind::Run(share::sharing_info)).legacy_codes(Codes::LegacyWithJson),
    Command::new(&["sharing", "enable"], "thermo sharing enable", "Enable sharing (quit Thermo first); alias of --enable-sharing", Kind::Run(share::sharing_enable)).legacy_codes(Codes::Legacy),
    Command::new(&["sharing", "export-invite"], "thermo sharing export-invite <file> --hostname <name> [--client-id <id>]", "Write a pairing invite file; alias of --export-invite", Kind::Run(share::sharing_export_invite)).legacy_codes(Codes::Legacy),
    Command::new(&["sharing", "import-invite"], "thermo sharing import-invite <file>", "Add a paired host from an invite file; alias of --import-invite", Kind::Run(share::sharing_import_invite)).legacy_codes(Codes::Legacy),
    Command::new(&["sharing", "revoke-legacy"], "thermo sharing revoke-legacy", "Drop pre-account pairing tokens; alias of --revoke-legacy-pairings", Kind::Run(share::sharing_revoke_legacy)).legacy_codes(Codes::Legacy),
    Command::new(&["widgets", "reload"], "thermo widgets reload", "Ask WidgetKit to reload Thermo widgets; alias of --reload-widgets",
        Kind::Unsupported("widgets reload is macOS only (WidgetKit)")),
    Command::new(&["debug", "askpass-self-test"], "thermo debug askpass-self-test", "Askpass broker self-test; alias of --askpass-self-test",
        Kind::Unsupported("debug askpass-self-test is macOS only (the SSH askpass broker)")),
    Command::new(&["update"], "thermo update [--open] [--yes] [--feed <url>] [--timeout <s>] [--allow-quarantined] [--allow-no-rollback] [--no-wait] [--no-detach] [--simulate --prefix <dir>] [--json]", "Install the newer build if there is one: download and verify, install (Windows: the ThermoCollector service runs the MSI; Linux: dpkg as root), health check, automatic rollback", Kind::Run(update::apply)).extra(UPDATE_TEST_FLAGS)
        .details("Never asks for confirmation (as on the Mac). The service verifies the signed envelope with its admin-only keys, copies the package into its SYSTEM-only store, runs msiexec, restarts the app if it was running and checks the new build; a failed check reinstalls the previous verified package (exit 13). --open makes the restarted app open its main window. --allow-no-rollback installs even if no verified package of the installed build is kept. --no-detach is accepted for scripts and changes nothing (the installer always runs in the service)."),
    Command::new(&["update", "check"], "thermo update check [--feed <url>] [--allow-quarantined] [--simulate --prefix <dir>] [--json]", "Ask the update feed for a newer build (exit 10 = available)", Kind::Run(update::check)),
    Command::new(&["update", "apply"], "thermo update apply [--open] [--yes] [--feed <url>] [--timeout <s>] [--allow-quarantined] [--allow-no-rollback] [--no-wait] [--no-detach] [--simulate --prefix <dir>] [--json]", "Download, verify and install the newer build (same as thermo update)", Kind::Run(update::apply)).extra(UPDATE_TEST_FLAGS),
    Command::new(&["update", "rollback"], "thermo update rollback [--yes] [--to <build>] [--timeout <s>] [--allow-no-rollback] [--no-wait] [--no-detach] [--simulate --prefix <dir>] [--json]", "Reinstall a previous verified package kept by the updater; rolling forward needs --to", Kind::Run(update::rollback)).extra(UPDATE_TEST_FLAGS),
    Command::new(&["update", "status"], "thermo update status [--simulate --prefix <dir>] [--json]", "Feed, keys, installed build, last check and transaction, kept packages, quarantine; recovers an interrupted update", Kind::Run(update::status)),
    Command::new(&["update", "_validate-feed"], "thermo update _validate-feed --envelope <file> --keys <file> [--archive <file>] [--expect-build <build>] [--json]", "Internal: client-side validation of a Windows or Linux release (publish-windows-release.sh, publish-linux-release.sh)", Kind::Run(update::validate_feed)).hidden(),
    Command::new(&["update", "_recover"], "thermo update _recover [--simulate --prefix <dir>] [--json]", "Internal (Linux): recover an interrupted update (thermo-update-recover.service runs it from /var/lib/thermo-update/bin/thermo-recover)", Kind::Run(update::recover_entry)).hidden(),
    Command::new(&["update", "_sim-app"], "thermo update _sim-app --simulate --prefix <dir> [--after-update <run>]", "Internal: a stand-in for the app in the update simulation", Kind::Run(update::sim_app)).hidden(),
    Command::new(&["update", "_install-local"], "thermo update _install-local --app <Thermo.app> [--sudoers-user <user>] [--no-root-step] [--no-start] [--simulate --prefix <dir>] [--json]", "Internal (Mac): the local install transaction",
        Kind::Unsupported("update _install-local is the Mac's local install; on Windows install the MSI, on Linux the .deb")).extra(INSTALL_LOCAL_EXTRA).hidden(),
    Command::new(&["update", "_run"], "thermo update _run", "Internal (Mac): the update coordinator",
        Kind::Unsupported("update _run is the Mac's coordinator; on Windows the ThermoCollector service runs the update, on Linux 'sudo thermo update' or thermo-update.service")).extra(UPDATE_RUN_EXTRA).hidden(),
];

/// "Windows" or "Linux" (the platform this binary was built for; the Mac uses the Swift CLI).
pub fn platform_name() -> &'static str {
    if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Windows"
    }
}

pub fn overview() -> String {
    let mut rows: Vec<(String, &str)> = COMMANDS
        .iter()
        .filter(|c| !c.hidden)
        .map(|c| (format!("  {}", c.path.join(" ")), c.summary))
        .collect();
    let w = rows.iter().map(|r| r.0.chars().count()).max().unwrap_or(0);
    let list: Vec<String> = rows
        .drain(..)
        .map(|(a, b)| format!("{a:<w$}  {b}"))
        .collect();
    [
        format!("Thermo {VERSION} (build {BUILD}) — CPU, GPU and temperature monitor ({})", platform_name()),
        String::new(),
        "Usage: thermo <command> [<subcommand>] [options]".into(),
        String::new(),
        "Commands:".into(),
        String::new(),
        list.join("\n"),
        String::new(),
        "Global options: --json (machine output), --help. Commands that change things accept --yes.".into(),
        "Exit codes: 0 ok, 1 failure, 2 usage/invalid data, 3 action required, 4 check failed, 5 busy,".into(),
        "            10 update available, 11 root step required, 12 verification failed, 13 rolled back,".into(),
        "            14 feed unavailable, 15 updates not configured, 16 rollback/recovery incomplete,".into(),
        "            17 collectors degraded.".into(),
        if cfg!(target_os = "linux") {
            "Thermo for Linux is headless: the daemon is thermo.service (thermod); this binary is the command line.".into()
        } else {
            "The app itself is Thermo.exe; this binary is only the command line.".into()
        },
        "Run 'thermo help <command>' for details. Documentation: Docs/CLI.md.".into(),
    ]
    .join("\n")
}

fn usage_of_group(group: &str) -> String {
    COMMANDS
        .iter()
        .filter(|c| c.path[0] == group && !c.hidden)
        .map(|c| format!("  {}", c.usage))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn help(ctx: &mut Ctx, path: &[String]) -> i32 {
    if path.is_empty() {
        ctx.line(overview());
        return exit::OK;
    }
    if let Some(c) = COMMANDS.iter().find(|c| c.path == path) {
        let mut s = format!("Usage: {}\n\n{}", c.usage, c.summary);
        if !c.details.is_empty() {
            s += &format!("\n\n{}", c.details);
        }
        match c.kind {
            Kind::Unsupported(why) => {
                s += &format!("\n\nNot available on {}: {why}", platform_name())
            }
            Kind::Run(_) => {}
        }
        ctx.line(s);
        let subs: Vec<String> = COMMANDS
            .iter()
            .filter(|x| x.path.len() > path.len() && x.path.starts_with(c.path) && !x.hidden)
            .map(|x| format!("  {}", x.usage))
            .collect();
        if !subs.is_empty() {
            ctx.line(format!("\nSubcommands:\n{}", subs.join("\n")));
        }
        return exit::OK;
    }
    let group: Vec<String> = COMMANDS
        .iter()
        .filter(|c| c.path.len() >= path.len() && c.path[..path.len()] == *path && !c.hidden)
        .map(|c| format!("  {}\n      {}", c.usage, c.summary))
        .collect();
    if group.is_empty() {
        ctx.error(format!("no help for: {}", path.join(" ")));
        return exit::USAGE;
    }
    ctx.line(format!("Usage:\n{}", group.join("\n")));
    exit::OK
}

pub fn guarded(ctx: &mut Ctx, f: impl FnOnce(&mut Ctx) -> Result<i32, CliError>) -> i32 {
    match f(ctx) {
        Ok(c) => c,
        Err(e) => {
            ctx.error(e.message());
            e.code()
        }
    }
}

/// Finds the command for already parsed words: the longest matching path.
pub fn find(words: &[String]) -> Option<&'static Command> {
    COMMANDS
        .iter()
        .filter(|c| words.len() >= c.path.len() && c.path.iter().zip(words).all(|(a, b)| a == b))
        .max_by_key(|c| c.path.len())
}

/// Runs one invocation (`argv` without the program name) and returns the exit code.
pub fn run(argv: &[String], ctx: &mut Ctx) -> i32 {
    if argv == ["--version"] || argv == ["-V"] {
        return guarded(ctx, |c| local::version(c, &Args::default()));
    }
    if argv.is_empty() || argv[0] == "--help" || argv[0] == "-h" {
        ctx.line(overview());
        return exit::OK;
    }
    if argv[0].starts_with('-') {
        return legacy::run(argv, ctx);
    }
    let args = match Args::parse(argv) {
        Ok(a) => a,
        Err(e) => {
            ctx.error(e.message());
            return exit::USAGE;
        }
    };
    if args.words[0] == "help" {
        return help(ctx, &args.words[1..]);
    }
    let first = args.words[0].clone();
    let Some(cmd) = find(&args.words) else {
        let known = COMMANDS.iter().any(|c| c.path[0] == first);
        if args.words.len() == 1 && known {
            return help(ctx, &args.words);
        }
        if known {
            ctx.error(format!("unknown subcommand: {}", args.words.join(" ")));
            ctx.line(usage_of_group(&first));
        } else {
            ctx.error(format!(
                "unknown command: {first}\nRun 'thermo help' for the list of commands."
            ));
        }
        return exit::USAGE;
    };
    if args.flag("--help") {
        let path: Vec<String> = cmd.path.iter().map(|s| s.to_string()).collect();
        return help(ctx, &path);
    }
    let mut a = args;
    a.words.drain(..cmd.path.len());
    if let Some(problem) = cmd.spec().violation(&a) {
        ctx.error(format!(
            "{problem} for '{}'\nUsage: {}",
            cmd.path.join(" "),
            cmd.usage
        ));
        return exit::USAGE;
    }
    dispatch(cmd, ctx, &a)
}

pub fn dispatch(cmd: &Command, ctx: &mut Ctx, a: &Args) -> i32 {
    match cmd.kind {
        Kind::Run(f) => {
            #[cfg(unix)]
            if ctx.system.linux_host() {
                if let Err(e) = linux::prepare(cmd.path) {
                    ctx.error(e.message());
                    return e.code();
                }
            }
            let code = guarded(ctx, |c| f(c, a));
            let legacy = match cmd.codes {
                Codes::Native => false,
                Codes::Legacy => true,
                Codes::LegacyWithJson => a.json(),
            };
            match code {
                exit::OK | exit::ACTION_REQUIRED | exit::CHECK_FAILED | exit::BUSY => code,
                _ if legacy => exit::USAGE,
                _ => code,
            }
        }
        Kind::Unsupported(why) => {
            ctx.error(why);
            exit::USAGE
        }
    }
}

/// Entry point of the `thermo` binary.
pub fn main_entry() -> i32 {
    use std::io::IsTerminal;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let mut input = stdin.lock();
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    let system = platform::RealSystem;
    let mut ctx = Ctx {
        out: &mut out,
        err: &mut err,
        input: &mut input,
        interactive,
        paths: data_paths(),
        system: &system,
        legacy: false,
    };
    let code = run(&argv, &mut ctx);
    let _ = ctx.out.flush();
    code
}

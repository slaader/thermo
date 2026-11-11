//! Legacy flags (Mac `Sources/ThermoApp/CLI.swift`), mapped onto the subcommands as Docs/CLI.md
//! lists them. They keep the Mac's behaviour: compact JSON, exit 2 for any failure (3 and 4 are
//! kept where the Mac returns them), password from stdin without a prompt. App modes
//! (`--background`, …) belong to `thermo-app.exe` on Windows and exit 2 here.

use crate::args::{exit, Args};
use crate::{dispatch, find, Ctx};

/// Mac legacy flags that are only a different spelling of a subcommand.
const APP_MODES: &[&str] = &[
    "--background",
    "--no-widgets",
    "--smoke-test",
    "--lifecycle-test",
    "--verbose",
];

fn value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    let i = argv.iter().position(|a| a == flag)?;
    argv.get(i + 1).map(String::as_str)
}

fn has(argv: &[String], flag: &str) -> bool {
    argv.iter().any(|a| a == flag)
}

/// The subcommand words a legacy invocation stands for (Mac check order), or an error message.
pub fn translate(argv: &[String]) -> Result<Vec<String>, String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let copy = |names: &[&str], into: &mut Vec<String>| {
        for n in names {
            if let Some(v) = value(argv, n) {
                into.extend([n.to_string(), v.to_string()]);
            }
        }
    };
    if has(argv, "--reload-widgets") {
        return Ok(s(&["widgets", "reload"]));
    }
    if has(argv, "--askpass-self-test") {
        return Ok(s(&["debug", "askpass-self-test"]));
    }
    if let (Some(h), Some(u)) = (value(argv, "--add-host"), value(argv, "--username")) {
        return Ok(s(&["hosts", "add", h, "--username", u]));
    }
    if let (Some(f), Some(h)) = (value(argv, "--export-invite"), value(argv, "--hostname")) {
        let mut l = s(&["sharing", "export-invite", f, "--hostname", h]);
        copy(&["--client-id"], &mut l);
        return Ok(l);
    }
    if let Some(f) = value(argv, "--import-invite") {
        return Ok(s(&["sharing", "import-invite", f]));
    }
    if let Some(u) = value(argv, "--add-account") {
        return Ok(s(&["accounts", "add", u]));
    }
    if let Some(u) = value(argv, "--remove-account") {
        return Ok(s(&["accounts", "remove", u]));
    }
    if has(argv, "--list-accounts") {
        return Ok(s(&["accounts", "list"]));
    }
    if has(argv, "--sensors") {
        return Ok(s(&["sensors", "--json"]));
    }
    if has(argv, "--disks") {
        return Ok(s(&["disks", "--json"]));
    }
    if let Some(id) = value(argv, "--pull-test") {
        let mut l = s(&["hosts", "pull-test", id]);
        copy(&["--seconds", "--interval"], &mut l);
        return Ok(l);
    }
    let login = value(argv, "--login-host").map(|h| (h, false));
    if let (Some((h, test)), Some(u)) = (
        login.or(value(argv, "--login-test").map(|h| (h, true))),
        value(argv, "--username"),
    ) {
        let mut l = s(&["hosts", "login", h, "--username", u]);
        copy(&["--accept-pin", "--label", "--port"], &mut l);
        if test {
            l.push("--test".into());
        }
        return Ok(l);
    }
    if has(argv, "--revoke-legacy-pairings") {
        return Ok(s(&["sharing", "revoke-legacy"]));
    }
    if has(argv, "--enable-sharing") {
        return Ok(s(&["sharing", "enable"]));
    }
    if has(argv, "--sharing-info") {
        return Ok(s(&["sharing", "info", "--json"]));
    }
    if value(argv, "--ask-update").is_some() {
        return Err("--ask-update is not available in the Windows port yet".into());
    }
    if let Some(id) = value(argv, "--network-test") {
        let mut l = s(&["hosts", "test", id]);
        copy(&["--seconds", "--select-pid", "--dump-last"], &mut l);
        for f in [
            "--subscription-cycle",
            "--bad-token",
            "--bad-pin",
            "--verbose",
        ] {
            if has(argv, f) {
                l.push(f.into());
            }
        }
        return Ok(l);
    }
    if let Some(m) = APP_MODES.iter().find(|m| has(argv, m)) {
        return Err(format!(
            "{m} starts the app on the Mac; on Windows the app is thermo-app.exe ({m} is not a thermo.exe option)"
        ));
    }
    Err(format!(
        "unknown option {}\nRun 'thermo help' for the list of commands.",
        argv[0]
    ))
}

/// Runs a legacy invocation with the Mac's legacy conventions.
pub fn run(argv: &[String], ctx: &mut Ctx) -> i32 {
    let words = match translate(argv) {
        Ok(w) => w,
        Err(e) => {
            ctx.error(e);
            return exit::USAGE;
        }
    };
    let mut args = match Args::parse(&words) {
        Ok(a) => a,
        Err(e) => {
            ctx.error(e.message());
            return exit::USAGE;
        }
    };
    let Some(cmd) = find(&args.words) else {
        ctx.error("internal error: legacy flag without a command");
        return exit::USAGE;
    };
    args.words.drain(..cmd.path.len());
    let was = ctx.legacy;
    ctx.legacy = true;
    let code = dispatch(cmd, ctx, &args);
    ctx.legacy = was;
    legacy_code(code)
}

/// The Mac's legacy handlers exit 2 for any failure; 3 (fingerprint / no samples) and 4
/// (pull-test check failed) are their own codes.
pub fn legacy_code(code: i32) -> i32 {
    match code {
        exit::OK | exit::ACTION_REQUIRED | exit::CHECK_FAILED => code,
        _ => exit::USAGE,
    }
}

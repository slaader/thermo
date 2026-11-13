//! Subcommand argument parsing — port of `Sources/ThermoCore/CommandLine.swift` (`ExitCode`,
//! `CLIArgs`, `CLIError`, `CLISpec`). Docs/CLI.md documents the exit codes; they are contractual.

use std::collections::{BTreeMap, BTreeSet};

/// Swift `ExitCode`.
pub mod exit {
    pub const OK: i32 = 0;
    /// Runtime failure: I/O, network, service manager.
    pub const FAILURE: i32 = 1;
    /// Invalid arguments or invalid data (wrapped legacy operations also use 2 for any failure).
    pub const USAGE: i32 = 2;
    /// The user must confirm or do something first (fingerprint, `--yes`).
    pub const ACTION_REQUIRED: i32 = 3;
    /// A test/diagnostic ran and reported a failed check.
    pub const CHECK_FAILED: i32 = 4;
    /// Locked: the app (or another update) is running.
    pub const BUSY: i32 = 5;
    pub const UPDATE_AVAILABLE: i32 = 10;
    pub const ROOT_STEP_REQUIRED: i32 = 11;
    pub const VERIFICATION_FAILED: i32 = 12;
    pub const ROLLED_BACK: i32 = 13;
    pub const FEED_UNAVAILABLE: i32 = 14;
    /// No feed URL or no trusted key configured.
    pub const NOT_CONFIGURED: i32 = 15;
    pub const ROLLBACK_INCOMPLETE: i32 = 16;
    pub const DEGRADED: i32 = 17;
}

/// Options that take a value (Swift `CLIArgs.valueOptions`, plus `--port`, a Windows-port
/// addition for `hosts login` against a host on another port).
pub const VALUE_OPTIONS: &[&str] = &[
    "--feed",
    "--prefix",
    "--trust-key",
    "--timeout",
    "--to",
    "--test-inject",
    "--test-health-delay",
    "--run-id",
    "--mode",
    "--expect-build",
    "--expect-current",
    "--keep-pid",
    "--envelope",
    "--keys",
    "--archive",
    "--test-root-crash",
    "--app",
    "--sudoers-user",
    "--test-bootstrap-fail",
    "--username",
    "--label",
    "--accept-pin",
    "--seconds",
    "--interval",
    "--select-pid",
    "--dump-last",
    "--client-id",
    "--hostname",
    "--limit",
    "--last",
    "--host",
    "--port",
    "--after-update",
];

pub fn takes_value(name: &str) -> bool {
    VALUE_OPTIONS.contains(&name)
}

/// Swift `CLIError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    Usage(String),
    Failed(String, i32),
}

impl CliError {
    pub fn failed(message: impl Into<String>) -> Self {
        CliError::Failed(message.into(), exit::FAILURE)
    }
    pub fn code(&self) -> i32 {
        match self {
            CliError::Usage(_) => exit::USAGE,
            CliError::Failed(_, c) => *c,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            CliError::Usage(s) | CliError::Failed(s, _) => s,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Swift `CLIArgs`: positional words, value options and flags.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Args {
    pub words: Vec<String>,
    pub options: BTreeMap<String, String>,
    pub flags: BTreeSet<String>,
}

impl Args {
    pub fn json(&self) -> bool {
        self.flags.contains("--json")
    }
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
    pub fn opt(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }

    pub fn parse(list: &[String]) -> Result<Args, CliError> {
        let mut a = Args::default();
        let mut literal = false;
        let mut i = 0;
        while i < list.len() {
            let x = &list[i];
            i += 1;
            if literal || !x.starts_with('-') || x == "-" {
                a.words.push(x.clone());
                continue;
            }
            if x == "--" {
                literal = true;
                continue;
            }
            if x == "-h" {
                a.flags.insert("--help".into());
                continue;
            }
            if x.starts_with("--") {
                if let Some(eq) = x.find('=') {
                    let k = &x[..eq];
                    if !takes_value(k) {
                        return Err(CliError::Usage(format!("option {k} does not take a value")));
                    }
                    a.options.insert(k.into(), x[eq + 1..].into());
                    continue;
                }
            }
            if takes_value(x) {
                let Some(v) = list.get(i) else {
                    return Err(CliError::Usage(format!("option {x} needs a value")));
                };
                a.options.insert(x.clone(), v.clone());
                i += 1;
                continue;
            }
            a.flags.insert(x.clone());
        }
        Ok(a)
    }

    pub fn word(&self, i: usize, name: &str) -> Result<&str, CliError> {
        self.words
            .get(i)
            .map(String::as_str)
            .ok_or_else(|| CliError::Usage(format!("missing <{name}>")))
    }

    /// A numeric option: absent → `default`; present → must parse, be finite and lie in
    /// `lo..=hi`, else a usage error (review phase 2, finding 6: `NaN`/`inf` must never reach a
    /// `Duration`, and a typo must not silently select a default).
    pub fn number(&self, name: &str, default: f64, lo: f64, hi: f64) -> Result<f64, CliError> {
        let Some(s) = self.opt(name) else {
            return Ok(default);
        };
        match s.trim().parse::<f64>() {
            Ok(v) if v.is_finite() && v >= lo && v <= hi => Ok(v),
            _ => Err(CliError::Usage(format!(
                "{name} must be a number from {lo} to {hi} (got '{s}')"
            ))),
        }
    }

    /// [`number`](Self::number) for a positive amount without a natural lower bound: `0 < v ≤ hi`.
    pub fn positive(&self, name: &str, default: f64, hi: f64) -> Result<f64, CliError> {
        let Some(s) = self.opt(name) else {
            return Ok(default);
        };
        match s.trim().parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 && v <= hi => Ok(v),
            _ => Err(CliError::Usage(format!(
                "{name} must be a positive number up to {hi} (got '{s}')"
            ))),
        }
    }

    /// An integer option in `lo..=hi` (absent → `default`).
    pub fn integer(&self, name: &str, default: i64, lo: i64, hi: i64) -> Result<i64, CliError> {
        let Some(s) = self.opt(name) else {
            return Ok(default);
        };
        match s.trim().parse::<i64>() {
            Ok(v) if (lo..=hi).contains(&v) => Ok(v),
            _ => Err(CliError::Usage(format!(
                "{name} must be a whole number from {lo} to {hi} (got '{s}')"
            ))),
        }
    }

    pub fn need(&self, option: &str) -> Result<&str, CliError> {
        match self.options.get(option) {
            Some(v) if !v.is_empty() => Ok(v),
            _ => Err(CliError::Usage(format!("missing {option} <value>"))),
        }
    }
}

/// Swift `CLISpec`: what a command accepts, derived from its usage line. `<word>` outside an option
/// is a positional, `--flag` a flag, `--option <value>` a value option; `--help` and `--json` are
/// global.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub positionals: usize,
    pub flags: BTreeSet<String>,
    pub options: BTreeSet<String>,
}

impl Spec {
    pub fn new(usage: &str, path_len: usize, extra: &[&str]) -> Spec {
        let cleaned = usage.replace(['[', ']'], " ");
        let tokens: Vec<&str> = cleaned.split(' ').filter(|t| !t.is_empty()).collect();
        let mut s = Spec {
            positionals: 0,
            flags: ["--help", "--json"].iter().map(|s| s.to_string()).collect(),
            options: BTreeSet::new(),
        };
        let mut i = 1 + path_len;
        while i < tokens.len() {
            let t = tokens[i];
            i += 1;
            if t.starts_with("--") {
                if takes_value(t) {
                    s.options.insert(t.into());
                    if tokens.get(i).is_some_and(|n| n.starts_with('<')) {
                        i += 1;
                    }
                } else {
                    s.flags.insert(t.into());
                }
            } else if t.starts_with('<') {
                s.positionals += 1;
            }
        }
        for e in extra {
            if takes_value(e) {
                s.options.insert(e.to_string());
            } else {
                s.flags.insert(e.to_string());
            }
        }
        s
    }

    pub fn violation(&self, a: &Args) -> Option<String> {
        if a.words.len() > self.positionals {
            return Some(format!(
                "unexpected argument '{}'",
                a.words[self.positionals]
            ));
        }
        if let Some(f) = a.flags.difference(&self.flags).next() {
            return Some(if self.options.contains(f) {
                format!("option {f} needs a value")
            } else {
                format!("unknown option {f}")
            });
        }
        let keys: BTreeSet<String> = a.options.keys().cloned().collect();
        if let Some(o) = keys.difference(&self.options).next() {
            return Some(format!("unknown option {o}"));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_like_swift() {
        let a = Args::parse(&v(&[
            "hosts",
            "login",
            "mini",
            "--username",
            "u",
            "--accept-pin=ab",
            "-h",
            "--test",
            "--",
            "--x",
        ]))
        .unwrap();
        assert_eq!(a.words, v(&["hosts", "login", "mini", "--x"]));
        assert_eq!(a.opt("--username"), Some("u"));
        assert_eq!(a.opt("--accept-pin"), Some("ab"));
        assert!(a.flag("--help") && a.flag("--test"));
        assert_eq!(
            Args::parse(&v(&["--json=1"])),
            Err(CliError::Usage(
                "option --json does not take a value".into()
            ))
        );
        assert_eq!(
            Args::parse(&v(&["--limit"])),
            Err(CliError::Usage("option --limit needs a value".into()))
        );
    }

    #[test]
    fn spec_from_usage() {
        let s = Spec::new(
            "thermo hosts test <id|name> [--seconds <s>] [--bad-pin] [--verbose]",
            2,
            &["--subscription-cycle"],
        );
        assert_eq!(s.positionals, 1);
        assert!(s.options.contains("--seconds"));
        assert!(s.flags.contains("--bad-pin") && s.flags.contains("--subscription-cycle"));
        let mut a = Args::parse(&v(&["x", "y"])).unwrap();
        assert_eq!(s.violation(&a).unwrap(), "unexpected argument 'y'");
        a.words.pop();
        a.flags.insert("--nope".into());
        assert_eq!(s.violation(&a).unwrap(), "unknown option --nope");
        a.flags.clear();
        a.options.insert("--limit".into(), "3".into());
        assert_eq!(s.violation(&a).unwrap(), "unknown option --limit");
    }
}

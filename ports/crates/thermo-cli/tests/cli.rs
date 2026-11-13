//! Dispatch table, exit codes, JSON golden output, accounts on a temp root and `hosts login`
//! against an in-process thermo-share server. Every test uses its own temporary data root (never
//! the real profile) and a fake [`System`], so the results do not depend on the machine.

use serde_json::{json, Value};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use thermo_cli::platform::*;
use thermo_cli::{find, Ctx, Kind, COMMANDS};
use thermo_core::private_files::PrivateDir;
use thermo_share::{ServerOptions, ShareServer, ShareSource};
use thermo_wire::*;

#[derive(Default)]
struct Fake {
    app: Cell<bool>,
    installed: bool,
    service: ServiceState,
    pipe: PipeState,
    firewall: FirewallState,
    group: GroupState,
    path: Option<String>,
    update: UpdateInfo,
    /// Some = echo suppression works and is logged ("off", "restored"); None = it fails.
    echo: Option<std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>>,
}

impl System for Fake {
    fn app_instance_present(&self) -> bool {
        self.app.get()
    }
    fn installed_app(&self) -> Option<InstalledApp> {
        self.installed.then(|| InstalledApp {
            path: r"C:\Program Files\Thermo\Thermo.exe".into(),
            version: Some("0.15.0".into()),
            build: Some(114),
            source: "uninstall-registry".into(),
        })
    }
    fn service(&self) -> ServiceState {
        self.service.clone()
    }
    fn pipe(&self) -> PipeState {
        self.pipe.clone()
    }
    fn firewall(&self) -> FirewallState {
        self.firewall.clone()
    }
    fn group(&self) -> GroupState {
        self.group.clone()
    }
    fn cli_on_path(&self) -> Option<String> {
        self.path.clone()
    }
    fn suppress_echo(&self) -> Result<EchoGuard, String> {
        let Some(log) = self.echo.clone() else {
            return Err("GetConsoleMode failed (test console)".into());
        };
        log.borrow_mut().push("off");
        Ok(EchoGuard::new(move || log.borrow_mut().push("restored")))
    }
    fn computer_name(&self) -> String {
        "TEST-PC".into()
    }
    fn elevated(&self) -> Option<bool> {
        Some(false)
    }
    fn update(&self) -> UpdateInfo {
        self.update.clone()
    }
}

struct Root(PathBuf);
impl Root {
    fn new(tag: &str) -> Root {
        let p = std::env::temp_dir().join(format!(
            "thermo-cli-{tag}-{}",
            thermo_core::accounts::new_uuid()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Root(p)
    }
    fn sharing(&self) -> PrivateDir {
        PrivateDir::new(self.0.join("Sharing"))
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Out {
    code: i32,
    out: String,
    err: String,
}

fn run_with(root: &Path, system: &dyn System, args: &[&str], stdin: &str) -> Out {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
    let mut ctx = Ctx {
        out: &mut out,
        err: &mut err,
        input: &mut input,
        interactive: false,
        paths: Ok(thermo_cli::Paths::under(root)),
        system,
        legacy: false,
    };
    let code = thermo_cli::run(&argv, &mut ctx);
    Out {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn run(root: &Path, args: &[&str]) -> Out {
    run_with(root, &Fake::default(), args, "")
}

fn words(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

// ---------------------------------------------------------------------------------------------
// dispatch table
// ---------------------------------------------------------------------------------------------

/// Every command path in Docs/CLI.md, and what the Windows port does with it.
const MATRIX: &[(&[&str], &str)] = &[
    (&["status"], "run"),
    (&["doctor"], "run"),
    (&["version"], "run"),
    (&["sensors"], "run"),
    (&["disks"], "run"),
    (&["minutes"], "run"),
    (&["samples"], "run"),
    (&["hosts", "list"], "run"),
    (&["hosts", "add"], "unsupported"),
    (&["hosts", "login"], "run"),
    (&["hosts", "remove"], "run"),
    (&["hosts", "test"], "run"),
    (&["hosts", "pull-test"], "run"),
    (&["accounts", "list"], "run"),
    (&["accounts", "add"], "run"),
    (&["accounts", "remove"], "run"),
    (&["sharing", "info"], "run"),
    (&["sharing", "enable"], "run"),
    (&["sharing", "export-invite"], "run"),
    (&["sharing", "import-invite"], "run"),
    (&["sharing", "revoke-legacy"], "run"),
    (&["widgets", "reload"], "unsupported"),
    (&["debug", "askpass-self-test"], "unsupported"),
    (&["update"], "run"),
    (&["update", "check"], "run"),
    (&["update", "apply"], "run"),
    (&["update", "rollback"], "run"),
    (&["update", "status"], "run"),
];

#[test]
fn every_documented_command_is_in_the_table() {
    for (path, kind) in MATRIX {
        let c = find(&words(path)).unwrap_or_else(|| panic!("missing {path:?}"));
        assert_eq!(c.path, *path);
        let got = match c.kind {
            Kind::Run(_) => "run",
            Kind::Unsupported(_) => "unsupported",
        };
        assert_eq!(got, *kind, "{path:?}");
    }
    // …and nothing visible beyond them.
    for c in COMMANDS.iter().filter(|c| !c.hidden) {
        assert!(
            MATRIX.iter().any(|(p, _)| *p == c.path),
            "undocumented command {:?}",
            c.path
        );
    }
}

/// The command column of Docs/CLI.md: every `thermo <group> <sub>` named there resolves.
#[test]
fn docs_command_rows_resolve() {
    let docs =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Docs/CLI.md"))
            .unwrap();
    let mut seen = 0;
    for line in docs.lines().filter(|l| l.starts_with("| `thermo ")) {
        // `\|` is the table's escaped pipe; drop `<…>` placeholders (`<id\|name>`) first.
        let mut cell = String::new();
        let mut depth = 0;
        for ch in line.split('`').nth(1).unwrap().chars() {
            match ch {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ if depth == 0 => cell.push(ch),
                _ => {}
            }
        }
        let cell = cell.replace("\\|", "|");
        let tokens: Vec<&str> = cell.split_whitespace().collect();
        let group = tokens[1];
        // Alternatives: "list|add <u>|remove <u>" and "enable|export-invite <file> …|import-invite …".
        let rest = tokens[2..].join(" ");
        let mut subs: Vec<String> = rest
            .split('|')
            .filter_map(|alt| alt.split_whitespace().next())
            .filter(|w| !w.starts_with('<') && !w.starts_with('-') && !w.starts_with('['))
            .map(String::from)
            .collect();
        if rest.starts_with("[apply]") {
            subs.push("apply".into());
        }
        if subs.is_empty() || tokens.len() == 2 || rest.starts_with('[') || rest.starts_with('-') {
            assert!(find(&words(&[group])).is_some(), "{group}");
        }
        for s in subs {
            let s = s.trim_matches(|c| c == '[' || c == ']').to_string();
            let p = [group.to_string(), s];
            assert!(
                find(&p).is_some_and(|c| c.path.len() == 2),
                "{p:?} from {line}"
            );
            seen += 1;
        }
    }
    assert!(seen >= 18, "parsed {seen} subcommands");
}

#[test]
fn unsupported_and_update_exit_codes() {
    let r = Root::new("codes");
    for (args, code) in [
        (&["widgets", "reload"][..], 2),
        (&["debug", "askpass-self-test"], 2),
        (&["hosts", "add", "mini", "--username", "u"], 2),
        (
            &["update", "_validate-feed", "--envelope", "e", "--keys", "k"],
            2,
        ),
        (&["--reload-widgets"], 2),
        (&["--askpass-self-test"], 2),
        (&["--add-host", "mini", "--username", "u"], 2),
        (&["--background"], 2),
        (&["--no-widgets"], 2),
        (&["--frobnicate"], 2),
    ] {
        let o = run(&r.0, args);
        assert_eq!(o.code, code, "{args:?}: {}", o.err);
        assert!(o.err.starts_with("thermo: "), "{args:?}: {}", o.err);
        assert!(o.out.is_empty(), "{args:?}");
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    for args in [
        &["update"][..],
        &["update", "check"],
        &["update", "check", "--json"],
        &["update", "apply", "--yes"],
        &["update", "rollback", "--to", "100"],
        &["update", "status"],
    ] {
        let o = run(&r.0, args);
        assert_eq!(o.code, 15, "{args:?}: {}", o.err);
        assert!(o.err.contains("Updates are not configured"), "{}", o.err);
    }
    // Linux: an empty simulation root has no feed and no keys (the real system's are never used).
    #[cfg(target_os = "linux")]
    {
        let sim = r.0.join("sim");
        std::fs::create_dir_all(&sim).unwrap();
        std::fs::write(sim.join(".thermo-simulation-root"), "").unwrap();
        let p = sim.to_str().unwrap();
        for args in [
            &["update", "check", "--simulate", "--prefix", p][..],
            &["update", "apply", "--simulate", "--prefix", p],
        ] {
            let o = run(&r.0, args);
            assert_eq!(o.code, 15, "{args:?}: {} {}", o.out, o.err);
        }
        let o = run(&r.0, &["update", "apply", "--test-inject", "fail:health"]);
        assert_eq!(o.code, 2, "simulation-only hook: {}", o.err);
    }
    assert!(run(&r.0, &["widgets", "reload"]).err.contains("macOS only"));
}

#[test]
fn usage_errors_exit_2_before_doing_anything() {
    let r = Root::new("usage");
    for args in [
        &["frobnicate"][..],
        &["hosts", "frob"],
        &["update", "chekc"],
        &["version", "extra"],
        &["version", "--nope"],
        &["status", "--json=1"],
        &["minutes", "--last"],
        &["minutes", "--last", "0"],
        &["minutes", "--limit", "-3"],
        &["minutes", "--last", "abc"],
        &["samples"],
        &["samples", "--host", "x", "--limit", "0"],
        &["hosts", "login", "mini"],
        &["hosts", "remove"],
        &["hosts", "remove", "nobody"],
        &["hosts", "test", "nobody"],
        &["hosts", "pull-test", "nobody"],
        &["accounts", "add"],
        &["help", "frob"],
        &["sharing", "export-invite", "f"],
    ] {
        let o = run(&r.0, args);
        assert_eq!(o.code, 2, "{args:?}: {} {}", o.out, o.err);
    }
    // Nothing was created by any of them.
    assert!(!r.0.join("Sharing").join("config.json").exists());
}

#[test]
fn help_and_version() {
    let r = Root::new("help");
    for args in [
        &[][..],
        &["help"],
        &["--help"],
        &["-h"],
        &["help", "hosts"],
        &["help", "hosts", "login"],
        &["hosts"],
        &["update", "--help"],
        &["hosts", "login", "-h"],
    ] {
        let o = run(&r.0, args);
        assert_eq!(o.code, 0, "{args:?}");
        assert!(o.out.contains("Usage"), "{args:?}");
    }
    let o = run(&r.0, &["help", "widgets", "reload"]);
    assert!(o
        .out
        .contains(&format!("Not available on {}", thermo_cli::platform_name())));
    let v = format!(
        "Thermo {} (build {})\n",
        thermo_cli::VERSION,
        thermo_cli::BUILD
    );
    assert_eq!(run(&r.0, &["version"]).out, v);
    assert_eq!(run(&r.0, &["--version"]).out, v);
    assert_eq!(run(&r.0, &["-V"]).out, v);
    // The same constants as the app's `ready` and the service's `hello`: Config/*.txt.
    assert_eq!(v, format!("{}\n", thermo_version::display()));
    let j: Value = serde_json::from_str(&run(&r.0, &["version", "--json"]).out).unwrap();
    assert_eq!(j["version"], thermo_version::VERSION);
    assert_eq!(j["build"], thermo_version::BUILD);
    let keys: Vec<&String> = j.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["build", "bundle", "executable", "version"]);
}

// ---------------------------------------------------------------------------------------------
// accounts
// ---------------------------------------------------------------------------------------------

#[test]
fn accounts_add_list_remove_on_a_temp_root() {
    let r = Root::new("accounts");
    let f = Fake::default();
    let o = run_with(&r.0, &f, &["accounts", "list"], "");
    assert_eq!((o.code, o.out.as_str()), (0, "No accounts.\n"));
    let o = run_with(
        &r.0,
        &f,
        &["accounts", "add", "HomeHub"],
        "correct horse 1\n",
    );
    assert_eq!(
        (o.code, o.out.as_str()),
        (0, "Account homehub saved\n"),
        "{}",
        o.err
    );
    let o = run_with(&r.0, &f, &["--add-account", "mini"], "another-pass\r\n");
    assert_eq!((o.code, o.out.as_str()), (0, "Account mini saved\n"));
    assert_eq!(
        run(&r.0, &["accounts", "list", "--json"]).out,
        "[\n  \"homehub\",\n  \"mini\"\n]\n"
    );
    assert_eq!(
        run(&r.0, &["--list-accounts"]).out,
        "[\"homehub\",\"mini\"]\n"
    );
    assert_eq!(run(&r.0, &["accounts", "list"]).out, "homehub\nmini\n");
    // The account verifies with the password from stdin (CRLF stripped).
    let file = r.sharing().load_accounts().unwrap();
    assert!(thermo_core::accounts::verify(
        "another-pass",
        file.record("mini")
    ));
    assert!(thermo_core::accounts::verify(
        "correct horse 1",
        file.record("homehub")
    ));
    // Errors.
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "x"], "").code,
        2,
        "no password"
    );
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "x"], "\n").code,
        2,
        "empty password"
    );
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "-bad-"], "password1\n").code,
        2
    );
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "bad name"], "password1\n").code,
        1
    );
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "short"], "short\n").code,
        1
    );
    // Safe while the app runs (accounts.lock).
    f.app.set(true);
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "add", "x2"], "password12\n").code,
        0
    );
    assert_eq!(
        run_with(&r.0, &f, &["accounts", "remove", "x2"], "").code,
        0
    );
    f.app.set(false);
    let o = run(&r.0, &["accounts", "remove", "MINI"]);
    assert_eq!((o.code, o.out.as_str()), (0, "Account mini removed\n"));
    let o = run(&r.0, &["accounts", "remove", "mini"]);
    assert_eq!(
        (o.code, o.err.as_str()),
        (1, "thermo: no such account: mini\n")
    );
    let o = run(&r.0, &["--remove-account", "mini"]);
    assert_eq!((o.code, o.out.as_str()), (0, "No such account\n"));
    assert_eq!(run(&r.0, &["--list-accounts"]).out, "[\"homehub\"]\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(r.sharing().accounts_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[cfg(windows)]
    assert!(thermo_core::private_files::is_private(&r.sharing().accounts_path()).unwrap());
}

// ---------------------------------------------------------------------------------------------
// sharing + hosts on files
// ---------------------------------------------------------------------------------------------

fn invite(id: &str, name: &str) -> PeerInvite {
    PeerInvite {
        host_id: id.into(),
        name: name.into(),
        hostname: format!("{}.home.example", name.to_lowercase()),
        pin: "ab".repeat(32),
        token: thermo_wire::util::base64_encode(&[7u8; 32]),
        ..PeerInvite::default()
    }
}

const HOST: &str = "FD4E8D33-F145-4F22-B390-29F0FBBDA878";
const MINI: &str = "2E22F368-0000-4000-8000-000000000001";
const STUDIO: &str = "9165FC28-0000-4000-8000-000000000002";

fn seed(r: &Root) {
    let mut c = ShareConfig::new(HOST.into());
    c.enabled = true;
    c.clients
        .insert("1".repeat(64), "acct:homehub:1:hub".into());
    c.clients.insert("2".repeat(64), "Párování 2026".into());
    c.peers = vec![invite(MINI, "mini"), invite(STUDIO, "Studio")];
    r.sharing().save_config(&c).unwrap();
    r.sharing().set_account("homehub", "password-1").unwrap();
}

#[test]
fn sharing_info_and_hosts_list_golden() {
    let r = Root::new("golden");
    seed(&r);
    let o = run(&r.0, &["sharing", "info", "--json"]);
    assert_eq!(o.code, 0);
    assert_eq!(
        o.out,
        format!(
            r#"{{
  "accounts" : [
    "homehub"
  ],
  "authorized_clients" : 2,
  "enabled" : true,
  "fingerprint" : "",
  "host_id" : "{HOST}",
  "peers" : [
    {{
      "host_id" : "{MINI}",
      "hostname" : "mini.home.example",
      "name" : "mini"
    }},
    {{
      "host_id" : "{STUDIO}",
      "hostname" : "studio.home.example",
      "name" : "Studio"
    }}
  ]
}}
"#
        )
    );
    // Legacy flag: compact, sorted.
    let o = run(&r.0, &["--sharing-info"]);
    assert!(o
        .out
        .starts_with(r#"{"accounts":["homehub"],"authorized_clients":2,"enabled":true,"#));
    let o = run(&r.0, &["hosts", "list", "--json"]);
    let pin = "ab".repeat(32);
    assert_eq!(
        o.out,
        format!(
            "[\n  {{\n    \"fingerprint\" : \"{pin}\",\n    \"host_id\" : \"{MINI}\",\n    \"hostname\" : \"mini.home.example\",\n    \"name\" : \"mini\",\n    \"port\" : 49286\n  }},\n  {{\n    \"fingerprint\" : \"{pin}\",\n    \"host_id\" : \"{STUDIO}\",\n    \"hostname\" : \"studio.home.example\",\n    \"name\" : \"Studio\",\n    \"port\" : 49286\n  }}\n]\n"
        )
    );
    let o = run(&r.0, &["hosts", "list"]);
    assert!(o.out.starts_with("ID    "), "{}", o.out);
    assert!(o.out.contains("mini.home.example"));
    // An invalid config is an error, never overwritten.
    std::fs::write(r.sharing().config_path(), b"{}").unwrap();
    assert_eq!(run(&r.0, &["hosts", "list"]).code, 1);
    assert_eq!(
        run(&r.0, &["sharing", "info", "--json"]).code,
        2,
        "Mac: legacy-backed"
    );
    assert_eq!(run(&r.0, &["sharing", "info"]).code, 1);
    assert_eq!(std::fs::read(r.sharing().config_path()).unwrap(), b"{}");
}

#[test]
fn pairing_changes_refuse_while_the_app_runs() {
    let r = Root::new("busy");
    seed(&r);
    let f = Fake::default();
    // The app's single-instance mutex …
    f.app.set(true);
    for args in [
        &["hosts", "remove", "mini"][..],
        &["sharing", "enable"],
        &["sharing", "revoke-legacy"],
        &[
            "sharing",
            "export-invite",
            "x.json",
            "--hostname",
            "pc.local",
        ],
        &["hosts", "login", "127.0.0.1", "--username", "u"],
    ] {
        let o = run_with(&r.0, &f, args, "");
        assert_eq!(o.code, 5, "{args:?}: {}", o.err);
        assert!(o.err.contains("Thermo is running"), "{args:?}");
    }
    // Legacy flags keep the Mac's historical 2.
    assert_eq!(run_with(&r.0, &f, &["--enable-sharing"], "").code, 2);
    f.app.set(false);
    // … or instance.lock held by the app (here: this test).
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(r.sharing().root.join("instance.lock"))
        .unwrap();
    lock.lock().unwrap();
    assert_eq!(run(&r.0, &["hosts", "remove", "mini"]).code, 5);
    assert_eq!(run(&r.0, &["--revoke-legacy-pairings"]).code, 2);
    // Reading and status never take the lock.
    assert_eq!(run(&r.0, &["hosts", "list"]).code, 0);
    let s: Value = serde_json::from_str(&run(&r.0, &["status", "--json"]).out).unwrap();
    assert_eq!(s["app"]["running"], true);
    assert_eq!(s["app"]["instance_lock"], true);
    drop(lock);
    let s: Value = serde_json::from_str(&run(&r.0, &["status", "--json"]).out).unwrap();
    assert_eq!(s["app"]["running"], false);
    let o = run(&r.0, &["hosts", "remove", "MINI.home.example"]);
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.out.starts_with(&format!("Removed {MINI}")));
    let o = run(&r.0, &["--revoke-legacy-pairings"]);
    assert_eq!(o.out, "Removed 1 legacy pairing token(s)\n");
    let c = r.sharing().load_config().unwrap();
    assert_eq!(c.peers.len(), 1);
    assert_eq!(c.clients.len(), 1);
}

#[test]
fn invites_export_import_and_enable() {
    let a = Root::new("inv-a");
    let b = Root::new("inv-b");
    let file = a.0.join("invite.json");
    let o = run(
        &a.0,
        &[
            "sharing",
            "export-invite",
            file.to_str().unwrap(),
            "--hostname",
            "test-pc.local",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    let inv: PeerInvite = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    inv.validate().unwrap();
    assert_eq!(inv.name, "TEST-PC");
    let ca = a.sharing().load_config().unwrap();
    assert!(ca.enabled);
    assert_eq!(ca.host_id, inv.host_id);
    let token = thermo_wire::util::base64_decode(&inv.token).unwrap();
    assert!(ca
        .clients
        .contains_key(&thermo_core::accounts::sha256_hex(&token)));
    let fp = thermo_share::identity::TlsIdentity::load(&a.sharing().identity_dir())
        .unwrap()
        .pin;
    assert_eq!(inv.pin, fp);
    let info: Value = serde_json::from_str(&run(&a.0, &["sharing", "info", "--json"]).out).unwrap();
    assert_eq!(info["fingerprint"], fp);
    // Import on another root, twice (replaces), and never our own invite.
    for _ in 0..2 {
        assert_eq!(
            run(&b.0, &["sharing", "import-invite", file.to_str().unwrap()]).code,
            0
        );
    }
    assert_eq!(b.sharing().load_config().unwrap().peers, vec![inv.clone()]);
    assert_eq!(
        run(&a.0, &["--import-invite", file.to_str().unwrap()]).code,
        2
    );
    assert_eq!(
        run(&b.0, &["sharing", "import-invite", "/nonexistent/x.json"]).code,
        2
    );
    assert!(!b.sharing().load_config().unwrap().enabled);
    assert_eq!(run(&b.0, &["sharing", "enable"]).code, 0);
    assert!(b.sharing().load_config().unwrap().enabled);
    let c = run(
        &a.0,
        &[
            "sharing",
            "export-invite",
            "x",
            "--hostname",
            "h",
            "--client-id",
            "nope",
        ],
    );
    assert_eq!(c.code, 2);
}

// ---------------------------------------------------------------------------------------------
// local data: minutes, sensors / disks mapping
// ---------------------------------------------------------------------------------------------

#[test]
fn minutes_from_the_history_files() {
    let r = Root::new("minutes");
    let now = thermo_core::clock::unix_now();
    let mut store = thermo_core::readings::MinuteStore::new(r.0.join("History"));
    let mut rows = vec![];
    for i in [30.0, 20.0, 5.0] {
        let mut m = MinuteRow::new(((now / 60.0).floor() - i) * 60.0, 60);
        m.cpu = Some(12.5);
        m.cpu_max = Some(80.0);
        m.mem_used = Some(8 << 30);
        store.append(&m).unwrap();
        rows.push(m);
    }
    let o = run(&r.0, &["minutes", "--json"]);
    let got: Vec<MinuteRow> = serde_json::from_str(&o.out).unwrap();
    assert_eq!(got, rows[2..].to_vec(), "default: last 15 minutes");
    let got: Vec<MinuteRow> =
        serde_json::from_str(&run(&r.0, &["minutes", "--last", "60", "--json"]).out).unwrap();
    assert_eq!(got, rows);
    let o = run(&r.0, &["minutes", "--last", "60", "--limit", "2"]);
    assert_eq!(o.code, 0);
    assert!(o.out.starts_with("MINUTE "), "{}", o.out);
    assert!(o.out.ends_with("(more rows; raise --limit)\n"), "{}", o.out);
    assert!(
        o.out.contains("12 %") && o.out.contains("8.0 GB"),
        "{}",
        o.out
    );
    // Golden: sorted keys, integral doubles without a fraction, Swift spacing.
    let one: Value =
        serde_json::from_str(&run(&r.0, &["minutes", "--last", "6", "--json"]).out).unwrap();
    let text = thermo_cli::out::pretty(&one);
    assert_eq!(
        text,
        format!(
            "[\n  {{\n    \"cpu\" : 12.5,\n    \"cpuMax\" : 80,\n    \"memUsed\" : 8589934592,\n    \"seconds\" : 60,\n    \"t\" : {}\n  }}\n]",
            rows[2].t as i64
        )
    );
    let empty = Root::new("minutes-empty");
    assert_eq!(run(&empty.0, &["minutes", "--json"]).out, "[\n\n]\n");
}

fn synthetic_sample() -> thermo_sys::model::Sample {
    use std::collections::BTreeMap;
    use thermo_sys::model::*;
    let total = CoreLoad {
        id: 0,
        busy: 25.0,
        ..Default::default()
    };
    Sample {
        seq: 1,
        t_ns: 1,
        unix_ms: 1,
        interval_ns: Some(1_000_000_000),
        cpu_times: vec![],
        cpu: Some(CpuLoad {
            total,
            cores: vec![],
            busiest: None,
        }),
        processes: Avail::unavailable("disabled by options"),
        gpu: Avail::Ok(GpuSection {
            total_percent: Some(37.5),
            adapters: vec![GpuAdapter {
                luid: "0x0_0x1".into(),
                phys: 0,
                name: Some("AMD Radeon RX 6900 XT".into()),
                vendor_id: Some(0x1002),
                device_id: Some(0x73bf),
                software: false,
                utilization: Some(37.5),
                busiest_engine: Some("3D".into()),
                engine_types: BTreeMap::new(),
                dedicated_used: Some(2 << 30),
                shared_used: Some(1 << 28),
                dedicated_total: Some(16 << 30),
                shared_total: Some(32 << 30),
            }],
            processes: vec![],
            interval_ms: Some(1000.0),
            source: "PDH GPU Engine".into(),
            formula: "max engine type".into(),
        }),
        memory: Avail::Ok(Memory {
            total: 64 << 30,
            available: 48 << 30,
            in_use: Some(15 << 30),
            modified: Some(1 << 30),
            standby: Some(40 << 30),
            free: Some(8 << 30),
            cached: Some(41 << 30),
            compressed: Some(1 << 29),
            committed: 20 << 30,
            commit_limit: 70 << 30,
            page_file_total: Some(6 << 30),
            page_file_used: Some(1 << 20),
            kernel_paged: 1 << 29,
            kernel_nonpaged: 1 << 28,
            load_percent: 25,
        }),
        disks: Avail::unavailable("not sampled"),
        sensors: vec![
            Sensor {
                id: "adl0.edge".into(),
                label: "GPU edge".into(),
                kind: SensorKind::Gpu,
                celsius: 48.0,
                source: "AMD ADL PMLog".into(),
            },
            Sensor {
                id: "adl0.hotspot".into(),
                label: "GPU hotspot".into(),
                kind: SensorKind::GpuHotspot,
                celsius: 61.0,
                source: "AMD ADL PMLog".into(),
            },
        ],
        sensor_gaps: vec![SensorGap {
            kind: SensorKind::Cpu,
            label: "CPU".into(),
            reason: "no PawnIO driver".into(),
        }],
        fans: vec![],
        power: Power {
            cpu: Avail::unavailable("no RAPL counter"),
            gpu: Avail::Ok(PowerReading {
                watts: 45.5,
                label: "ASIC".into(),
                source: "AMD ADL PMLog ASIC_POWER".into(),
            }),
            extra: vec![],
        },
        ages_ms: BTreeMap::new(),
        timing_us: BTreeMap::new(),
    }
}

#[test]
fn sensors_json_matches_the_mac_keys() {
    let s = synthetic_sample();
    let v = thermo_cli::mapping::sensors_json(&s, Some(false));
    let mac_keys = [
        "gpuMem",
        "gpuMemAlloc",
        "gpuPercent",
        "memPressure",
        "memPressureKernel",
        "memTotal",
        "memUsed",
        "memoryBreakdown",
        "memoryBreakdownDerived",
        "swapUsed",
    ];
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    let mut expect: Vec<&str> = mac_keys.to_vec();
    expect.push("windows");
    expect.sort();
    assert_eq!(keys, expect);
    let mac = json!({
        "gpuMem": 2u64 << 30, "gpuMemAlloc": null, "gpuPercent": 37.5, "memPressure": null,
        "memPressureKernel": null, "memTotal": 64u64 << 30, "memUsed": 15u64 << 30, "swapUsed": 1 << 20,
        "memoryBreakdown": {"total": 64u64 << 30, "used": 15u64 << 30, "swapUsed": 1 << 20,
                            "compressed": 1 << 29, "cached": 41u64 << 30, "free": 8u64 << 30},
        "memoryBreakdownDerived": {"appsAndSystem": null, "available": 49u64 << 30, "gpuAvailable": null, "pressureName": null},
    });
    for (k, want) in mac.as_object().unwrap() {
        assert_eq!(&v[k], want, "{k}");
    }
    let w = &v["windows"];
    assert_eq!(w["gpuTemperature"], 48.0);
    assert_eq!(w["gpuHotspot"], 61.0);
    assert_eq!(w["cpuTemperature"], Value::Null);
    assert_eq!(w["cpuPercent"], 25.0);
    assert_eq!(w["power"]["gpu"]["watts"], 45.5);
    assert_eq!(w["power"]["cpu"]["unavailable"], "no RAPL counter");
    assert!(w["needsService"]["cpuTemperature"]
        .as_str()
        .unwrap()
        .contains("PawnIO"));
    assert!(w["needsService"]["otherUsersProcesses"].is_string());
    // Golden head of the pretty document: sorted, Swift style.
    let text = thermo_cli::out::pretty(&v);
    assert!(text.starts_with("{\n  \"gpuMem\" : 2147483648,\n  \"gpuMemAlloc\" : null,\n  \"gpuPercent\" : 37.5,\n  \"memPressure\" : null,\n"), "{text}");
    // MemoryBreakdown validates as the wire type.
    let b: thermo_wire::MemoryBreakdown =
        serde_json::from_value(v["memoryBreakdown"].clone()).unwrap();
    b.validate().unwrap();
    let rows = thermo_cli::mapping::sensors_rows(&s);
    assert_eq!(rows[1], vec!["GPU".to_string(), "38 %".into()]);
    assert_eq!(rows[2][1], "2.0 GB / 16.0 GB");
    assert!(rows[6][1].contains("PawnIO"));
}

#[test]
fn disks_map_to_the_home_hub_shape() {
    use thermo_sys::model::Disk;
    let disks = vec![
        Disk {
            mount: "C:\\".into(),
            label: "Windows".into(),
            fs: "NTFS".into(),
            total: 1_000_000_000_000,
            free: 400_000_000_000,
            used: 600_000_000_000,
            physical_disk: Some(1),
            physical_name: None,
            device: Some("Samsung SSD 980 PRO 1TB ".into()),
            bus: Some("NVMe".into()),
            temperature: Some(41.0),
        },
        Disk {
            mount: "D:\\".into(),
            label: "".into(),
            fs: "NTFS".into(),
            total: 2_000_000_000_000,
            free: 3_000_000_000_000,
            used: 0,
            physical_disk: None,
            physical_name: None,
            device: None,
            bus: None,
            temperature: Some(30.0),
        },
        Disk {
            mount: "E:\\".into(),
            total: 0,
            ..Default::default()
        },
    ];
    let rows = thermo_cli::mapping::disk_spaces(&disks);
    assert_eq!(rows.len(), 2);
    let v = thermo_cli::out::to_value(&rows);
    assert_eq!(
        thermo_cli::out::pretty(&v),
        r#"[
  {
    "free" : 400000000000,
    "fs" : "NTFS",
    "mount" : "C:\\",
    "name" : "Samsung SSD 980 PRO 1TB",
    "physicalDevice" : "PhysicalDrive1",
    "temperature" : 41,
    "total" : 1000000000000,
    "used" : 600000000000
  },
  {
    "free" : 2000000000000,
    "fs" : "NTFS",
    "mount" : "D:\\",
    "name" : "D:\\",
    "total" : 2000000000000,
    "used" : 0
  }
]"#
    );
    let reply = DisksReply {
        observed_at: 1.0,
        measured_at: Some(1.0),
        disks: rows,
    };
    reply.validate().unwrap();
}

// ---------------------------------------------------------------------------------------------
// status / doctor
// ---------------------------------------------------------------------------------------------

fn healthy() -> Fake {
    Fake {
        installed: true,
        service: ServiceState {
            installed: true,
            state: Some("running".into()),
            pid: Some(4242),
            program: Some(r"C:\Program Files\Thermo\thermo-service.exe".into()),
            start_type: Some("auto".into()),
            error: None,
        },
        pipe: PipeState {
            reachable: true,
            server_version: Some("0.15.0".into()),
            pid: Some(4242),
            error: None,
        },
        firewall: FirewallState {
            rules: vec!["Thermo (TCP 49286)".into()],
            ..Default::default()
        },
        group: GroupState {
            exists: true,
            sid: Some("S-1-5-21-1-2-3-1009".into()),
            listed: Some(true),
            in_token: Some(true),
            error: None,
        },
        path: Some(r"C:\Program Files\Thermo\bin\thermo.exe".into()),
        ..Default::default()
    }
}

#[test]
fn status_json_shape() {
    let r = Root::new("status");
    seed(&r);
    let o = run_with(&r.0, &healthy(), &["status", "--json"], "");
    assert_eq!(o.code, 0);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "app",
            "binary",
            "firewall",
            "group",
            "installed",
            "launcher",
            "pipe",
            "service",
            "sharing",
            "update"
        ]
    );
    assert_eq!(v["service"]["running"], true);
    assert_eq!(v["service"]["name"], "ThermoCollector");
    assert_eq!(
        v["sharing"],
        json!({"accounts": 1, "enabled": true, "host_id": HOST, "peers": 2, "valid": true,
        "config": r.sharing().config_path().display().to_string()})
    );
    assert_eq!(v["update"]["feed"], Value::Null);
    assert_eq!(v["update"]["configured"], false);
    assert_eq!(v["firewall"]["present"], true);
    assert_eq!(v["binary"]["build"], thermo_cli::BUILD);
    assert_eq!(v["installed"]["build"], 114);
    assert_eq!(v["group"]["name"], "Thermo Users");
    assert_eq!(v["group"]["in_token"], true);
    // Keys sorted at every level in the text itself.
    assert!(o.out.contains("\"app\" : {\n    \"instance_lock\" : false,\n    \"instance_mutex\" : false,\n    \"running\" : false\n  },"), "{}", o.out);
    let o = run_with(&r.0, &healthy(), &["status"], "");
    assert!(
        o.out.contains("ThermoCollector running (pid 4242)"),
        "{}",
        o.out
    );
    let o = run_with(&r.0, &Fake::default(), &["status"], "");
    assert_eq!(o.code, 0, "status never fails");
    assert!(o.out.contains("not installed"));
}

#[test]
fn doctor_fails_on_failing_checks_only() {
    let r = Root::new("doctor");
    seed(&r);
    // Healthy: the update-feed warning (not configured yet) does not fail.
    let o = run_with(&r.0, &healthy(), &["doctor", "--json"], "");
    assert_eq!(o.code, 0, "{}", o.out);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    assert_eq!(v["ok"], true);
    let checks = v["checks"].as_array().unwrap();
    for c in checks {
        let keys: Vec<&String> = c.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["check", "detail", "fix", "result"]);
    }
    let result = |name: &str| {
        checks
            .iter()
            .find(|c| c["check"] == name)
            .unwrap_or_else(|| panic!("{name}"))["result"]
            .clone()
    };
    assert_eq!(result("update feed"), "warn");
    assert_eq!(result("collector pipe"), "ok");
    assert_eq!(result("firewall rule"), "ok");
    assert_eq!(result("sharing identity"), "warn");
    // Nothing installed: fails (exit 1) and prints fixes.
    let o = run_with(&r.0, &Fake::default(), &["doctor"], "");
    assert_eq!(o.code, 1);
    assert!(o.out.contains("✗  app installed"), "{}", o.out);
    assert!(o.out.contains("→ collector service:"), "{}", o.out);
    // A blocking firewall rule fails; a missing rule only warns.
    let mut f = healthy();
    f.firewall = FirewallState {
        blocking: vec!["Block all".into()],
        ..Default::default()
    };
    assert_eq!(run_with(&r.0, &f, &["doctor"], "").code, 1);
    f.firewall = FirewallState::default();
    let o = run_with(&r.0, &f, &["doctor", "--json"], "");
    assert_eq!(o.code, 0);
    assert!(o.out.contains("cannot connect"));
    // Running service with an unreachable pipe fails; a stopped service fails anyway.
    let mut f = healthy();
    f.pipe = PipeState {
        error: Some("access denied".into()),
        ..Default::default()
    };
    assert_eq!(run_with(&r.0, &f, &["doctor"], "").code, 1);
    // Thermo Users: missing group, not a member, added after sign-in → fail; elevated → warn.
    let group = |g: GroupState| {
        let mut f = healthy();
        f.group = g;
        let o = run_with(&r.0, &f, &["doctor", "--json"], "");
        let v: Value = serde_json::from_str(&o.out).unwrap();
        let c = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["check"] == "Thermo Users group")
            .unwrap()
            .clone();
        (o.code, c)
    };
    let (code, c) = group(GroupState::default());
    assert_eq!((code, c["result"].as_str()), (1, Some("fail")));
    assert!(c["detail"].as_str().unwrap().contains("does not exist"));
    let (code, c) = group(GroupState {
        exists: true,
        listed: Some(false),
        in_token: Some(false),
        ..Default::default()
    });
    assert_eq!((code, c["result"].as_str()), (1, Some("fail")));
    assert!(c["fix"]
        .as_str()
        .unwrap()
        .contains("net localgroup \"Thermo Users\""));
    let (code, c) = group(GroupState {
        exists: true,
        listed: Some(true),
        in_token: Some(false),
        ..Default::default()
    });
    assert_eq!((code, c["result"].as_str()), (1, Some("fail")));
    assert!(
        c["detail"].as_str().unwrap().contains("after it signed in"),
        "{c}"
    );
    assert!(c["fix"].as_str().unwrap().contains("Sign out"));
    // Invalid sharing config fails.
    std::fs::write(r.sharing().config_path(), b"{").unwrap();
    assert_eq!(run_with(&r.0, &healthy(), &["doctor"], "").code, 1);
}

// ---------------------------------------------------------------------------------------------
// hosts login / samples / test / pull-test against an in-process share server
// ---------------------------------------------------------------------------------------------

struct Source {
    session: String,
}

impl ShareSource for Source {
    fn supports_pull(&self) -> bool {
        true
    }
    fn samples(&self, after: Option<&ReadingCursor>, max: usize) -> Option<SamplesReply> {
        let newest = (thermo_core::clock::unix_now() - 1_762_000_000.0) as u64;
        let from = after.map_or(newest.saturating_sub(9), |a| a.seq + 1);
        let readings = (from..=newest)
            .take(max)
            .map(|seq| {
                let mut r = Reading::new(1_762_000_000.0 + seq as f64, 4);
                r.seq = seq;
                r.cpu = Some(12.5);
                r
            })
            .collect();
        Some(SamplesReply {
            session: self.session.clone(),
            observed_at: thermo_core::clock::unix_now(),
            oldest_seq: Some(1),
            newest_seq: Some(newest),
            gap: false,
            readings,
        })
    }
    fn minutes(&self, _after: Option<f64>, _max: usize) -> Option<MinutesReply> {
        Some(MinutesReply {
            observed_at: thermo_core::clock::unix_now(),
            rows: vec![MinuteRow::new(1_762_869_960.0, 60)],
            more: false,
        })
    }
    fn disks(&self) -> Option<DisksReply> {
        Some(DisksReply {
            observed_at: thermo_core::clock::unix_now(),
            measured_at: None,
            disks: vec![DiskSpace::new("NVMe", "C:\\", "NTFS", 1000, 400)],
        })
    }
}

struct TestServer {
    rt: tokio::runtime::Runtime,
    server: Arc<ShareServer>,
    _dir: Root,
}

impl TestServer {
    fn start() -> TestServer {
        let dir = Root::new("server");
        dir.sharing()
            .set_account("cli-interop", "correct horse battery")
            .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let session = thermo_core::accounts::new_uuid();
        let server = rt.block_on(async {
            let mut o = ServerOptions::new(dir.sharing(), "Test PC");
            o.bind = "127.0.0.1:0".parse().unwrap();
            o.app_version = Some("0.15.0".into());
            o.app_build = Some(114);
            Arc::new(
                ShareServer::start(
                    o,
                    Arc::new(Source {
                        session: session.clone(),
                    }),
                )
                .await
                .unwrap(),
            )
        });
        let s = server.clone();
        rt.spawn(async move {
            let mut seq = 0;
            loop {
                seq += 1;
                let mut snap = SharedSnapshot::default();
                snap.host.id = s.host_id();
                snap.host.name = "Test PC".into();
                snap.host.cores = 2;
                snap.host.groups = vec![CoreGroupInfo {
                    name: "CPU".into(),
                    ids: vec![0, 1],
                }];
                snap.session = session.clone();
                snap.sequence = seq;
                snap.sample_continuous = thermo_core::clock::continuous_now();
                snap.sample_unix = thermo_core::clock::unix_now();
                snap.gpu = Some(20.0);
                snap.cores = (0..2)
                    .map(|i| CoreReading {
                        id: i,
                        live: Some(10.0),
                        rolling: Some(9.0),
                        sample_coverage: 1.0,
                        shares: vec![],
                    })
                    .collect();
                snap.validate(None).unwrap();
                s.publish(snap);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        TestServer {
            rt,
            server,
            _dir: dir,
        }
    }
    fn port(&self) -> String {
        self.server.local_addr().port().to_string()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server.shutdown();
        let _ = &self.rt;
    }
}

#[test]
fn hosts_login_against_a_share_server() {
    let srv = TestServer::start();
    let port = srv.port();
    let pin = srv.server.pin().to_string();
    let r = Root::new("login");
    let f = Fake::default();
    let base = [
        "hosts",
        "login",
        "127.0.0.1",
        "--port",
        port.as_str(),
        "--username",
        "CLI-Interop",
    ];
    let with = |extra: &[&str]| -> Vec<String> {
        base.iter().chain(extra).map(|s| s.to_string()).collect()
    };
    let call = |args: &[String], stdin: &str| {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        run_with(&r.0, &f, &a, stdin)
    };
    // 1. Fingerprint only: exit 3, nothing sent, nothing saved.
    let o = call(&with(&[]), "");
    assert_eq!(o.code, 3, "{}", o.err);
    assert_eq!(o.out, format!("fingerprint {pin}\n"));
    assert!(o.err.contains("--accept-pin"));
    // 2. Wrong pin: the password is never sent (exit 2).
    let o = call(
        &with(&["--accept-pin", &"0".repeat(64), "--test"]),
        "correct horse battery\n",
    );
    assert_eq!(o.code, 2);
    assert!(o.err.contains("fingerprint changed"), "{}", o.err);
    // 3. Wrong password: denied (exit 2).
    let o = call(
        &with(&["--accept-pin", &pin, "--test"]),
        "wrong password!\n",
    );
    assert_eq!(o.code, 2, "{}", o.err);
    assert!(o.err.contains("Sign-in refused"), "{}", o.err);
    std::thread::sleep(Duration::from_millis(1100)); // login throttle (1 s after one failure)
                                                     // 4. No password on stdin.
    assert_eq!(call(&with(&["--accept-pin", &pin, "--test"]), "").code, 2);
    // 5. --test signs in without saving (spaces/upper case in the pin are accepted, like the Mac).
    let spaced = pin
        .to_uppercase()
        .chars()
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    let o = call(
        &with(&["--accept-pin", &spaced, "--test"]),
        "correct horse battery\n",
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        o.out,
        format!(
            "Connected Test PC {} (test, not saved)\n",
            srv.server.host_id()
        )
    );
    assert!(!r.sharing().config_path().exists());
    // 6. The app is running: refused before connecting (exit 5); the legacy flag keeps 2.
    f.app.set(true);
    assert_eq!(
        call(&with(&["--accept-pin", &pin]), "correct horse battery\n").code,
        5
    );
    let legacy: Vec<String> = [
        "--login-host",
        "127.0.0.1",
        "--port",
        &port,
        "--username",
        "cli-interop",
        "--accept-pin",
        &pin,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    assert_eq!(call(&legacy, "correct horse battery\n").code, 2);
    f.app.set(false);
    // 7. Saved login.
    let o = call(
        &with(&["--accept-pin", &pin, "--label", "cli-test"]),
        "correct horse battery\n",
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        o.out,
        format!("Connected Test PC {}\n", srv.server.host_id())
    );
    let c = r.sharing().load_config().unwrap();
    assert_eq!(c.peers.len(), 1);
    assert_eq!(c.peers[0].pin, pin);
    assert_eq!(c.peers[0].port, srv.server.local_addr().port() as i64);
    let server_side = srv.server.config();
    assert!(server_side
        .clients
        .values()
        .any(|v| v.starts_with("acct:cli-interop:") && v.ends_with(":cli-test")));
    // 8. samples over the pull API with the saved token.
    let o = run_with(
        &r.0,
        &f,
        &["samples", "--host", "Test PC", "--limit", "3", "--json"],
        "",
    );
    assert_eq!(o.code, 0, "{}", o.err);
    let readings: Vec<Reading> = serde_json::from_str(&o.out).unwrap();
    assert_eq!(readings.len(), 3);
    assert!(readings.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    let o = run_with(
        &r.0,
        &f,
        &["samples", "--host", "127.0.0.1", "--limit", "2"],
        "",
    );
    assert!(o.out.starts_with("TIME "), "{}", o.out);
    // 9. Live stream test (legacy --network-test spelling, compact JSON).
    let id = c.peers[0].host_id.clone();
    let o = run_with(&r.0, &f, &["--network-test", &id, "--seconds", "5"], "");
    assert_eq!(o.code, 0, "{}", o.err);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    assert!(v["samples"].as_u64().unwrap() >= 3, "{v}");
    assert_eq!(v["gpu_max"], 20);
    assert!(!o.out.contains('\n') || o.out.trim_end().lines().count() == 1);
    // 10. Home Hub-style polling.
    let o = run_with(
        &r.0,
        &f,
        &[
            "hosts",
            "pull-test",
            &id,
            "--seconds",
            "5",
            "--interval",
            "1",
        ],
        "",
    );
    assert_eq!(o.code, 0, "{}\n{}", o.out, o.err);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    assert_eq!(v["failed"], 0);
    assert_eq!(v["gaps"], 0);
    assert_eq!(v["sequence_breaks"], 0);
    assert_eq!(v["minute_rows_last_15m"], 1);
    assert_eq!(v["disks"][0]["name"], "NVMe");
    // 11. Forget it again.
    let o = run_with(&r.0, &f, &["hosts", "remove", &id], "");
    assert_eq!(o.code, 0);
    assert!(r.sharing().load_config().unwrap().peers.is_empty());
    // 12. A bad token is denied: the stream test sees no snapshot (exit 3).
    let mut c = r.sharing().load_config().unwrap();
    let mut bad = invite("00000000-0000-4000-8000-000000000009", "gone");
    bad.hostname = "127.0.0.1".into();
    bad.port = srv.server.local_addr().port() as i64;
    bad.pin = pin.clone();
    c.peers.push(bad);
    r.sharing().save_config(&c).unwrap();
    let o = run_with(&r.0, &f, &["hosts", "test", "gone", "--seconds", "5"], "");
    assert_eq!(o.code, 3, "{}", o.out);
}

#[test]
fn hosts_login_to_nothing_fails_with_2() {
    let r = Root::new("nohost");
    // A port nothing listens on (bind, read the port, close).
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let p = port.to_string();
    let o = run(
        &r.0,
        &[
            "hosts",
            "login",
            "127.0.0.1",
            "--port",
            &p,
            "--username",
            "u",
        ],
    );
    assert_eq!(o.code, 2, "{}", o.err);
    assert!(o.err.starts_with("thermo: "));
    assert_eq!(
        run(
            &r.0,
            &["hosts", "login", "bad host!", "--username", "u", "--test"]
        )
        .code,
        2
    );
    assert_eq!(
        run(
            &r.0,
            &["hosts", "login", "h", "--username", "u", "--port", "0"]
        )
        .code,
        2
    );
}

// ---------------------------------------------------------------------------------------------
// Review phase 2, finding 2: a password is never read from a terminal with echo on
// ---------------------------------------------------------------------------------------------

/// Runs with stdin claimed to be a terminal; returns the result and how many input bytes were read.
fn run_interactive(root: &Path, system: &dyn System, args: &[&str], stdin: &str) -> (Out, u64) {
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut input = std::io::Cursor::new(stdin.as_bytes().to_vec());
    let mut ctx = Ctx {
        out: &mut out,
        err: &mut err,
        input: &mut input,
        interactive: true,
        paths: Ok(thermo_cli::Paths::under(root)),
        system,
        legacy: false,
    };
    let code = thermo_cli::run(&argv, &mut ctx);
    drop(ctx);
    let consumed = input.position();
    (
        Out {
            code,
            out: String::from_utf8(out).unwrap(),
            err: String::from_utf8(err).unwrap(),
        },
        consumed,
    )
}

#[test]
fn terminal_password_is_refused_when_echo_cannot_be_disabled() {
    let r = Root::new("noecho");
    let f = Fake::default(); // its console refuses echo suppression
    for args in [
        &["accounts", "add", "homehub"][..],
        &["--add-account", "homehub"],
    ] {
        let (o, consumed) = run_interactive(&r.0, &f, args, "correct horse 1\n");
        assert_eq!(o.code, 2, "{args:?}: {}", o.err);
        assert_eq!(consumed, 0, "{args:?}: the password must not be read");
        assert!(o.err.contains("echo"), "{args:?}: {}", o.err);
        assert!(!r.sharing().accounts_path().exists(), "{args:?}");
    }
    // hosts login: the fingerprint step may run, the password-bearing login must not.
    let srv = TestServer::start();
    let (port, pin) = (srv.port(), srv.server.pin().to_string());
    let before = srv.server.config().clients.len();
    let (o, consumed) = run_interactive(
        &r.0,
        &f,
        &[
            "hosts",
            "login",
            "127.0.0.1",
            "--port",
            &port,
            "--username",
            "cli-interop",
            "--accept-pin",
            &pin,
        ],
        "correct horse battery\n",
    );
    assert_eq!(o.code, 2, "{}", o.err);
    assert_eq!(consumed, 0);
    assert!(o.err.contains("echo"), "{}", o.err);
    assert!(!r.sharing().config_path().exists(), "nothing saved");
    assert_eq!(srv.server.config().clients.len(), before, "no token issued");
    // Redirected stdin (not a terminal) still works without any console call.
    let o = run_with(
        &r.0,
        &f,
        &["accounts", "add", "homehub"],
        "correct horse 1\n",
    );
    assert_eq!(o.code, 0, "{}", o.err);
}

// ---------------------------------------------------------------------------------------------
// Review phase 2, finding 6: numeric options are finite and in range, checked before any network
// ---------------------------------------------------------------------------------------------

#[test]
fn numeric_options_are_validated_before_any_network() {
    let r = Root::new("numbers");
    // A saved peer on a port nothing listens on: a test that got past validation would run.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut c = ShareConfig::new(HOST.into());
    let mut p = invite(MINI, "mini");
    p.hostname = "127.0.0.1".into();
    p.port = port as i64;
    c.peers = vec![p];
    r.sharing().save_config(&c).unwrap();
    let ps = port.to_string();
    let mut cases: Vec<Vec<&str>> = vec![];
    for v in [
        "NaN", "nan", "inf", "-inf", "infinity", "abc", "", "0", "-5", "4.9", "601", "1e400",
    ] {
        cases.push(vec!["hosts", "test", "mini", "--seconds", v]);
    }
    for v in ["NaN", "abc", "0", "-1", "1.5", "99999999999"] {
        cases.push(vec!["hosts", "test", "mini", "--select-pid", v]);
    }
    for v in ["NaN", "inf", "abc", "0", "-1", "4", "3601"] {
        cases.push(vec!["hosts", "pull-test", "mini", "--seconds", v]);
    }
    for v in ["NaN", "-inf", "abc", "0", "0.4", "61"] {
        cases.push(vec!["hosts", "pull-test", "mini", "--interval", v]);
    }
    for v in ["NaN", "abc", "0", "-1", "601", "1.5"] {
        cases.push(vec!["samples", "--host", "mini", "--limit", v]);
    }
    for v in ["NaN", "inf", "-inf", "abc", "0", "-1"] {
        cases.push(vec!["minutes", "--last", v]);
    }
    for v in ["NaN", "abc", "0", "-1", "1.5"] {
        cases.push(vec!["minutes", "--limit", v]);
    }
    for v in ["NaN", "abc", "0", "-1", "65536"] {
        cases.push(vec![
            "hosts",
            "login",
            "127.0.0.1",
            "--username",
            "u",
            "--test",
            "--port",
            v,
        ]);
    }
    // The legacy spellings go through the same checks.
    cases.push(vec!["--network-test", MINI, "--seconds", "NaN"]);
    cases.push(vec!["--pull-test", MINI, "--interval", "NaN"]);
    for args in &cases {
        let t = std::time::Instant::now();
        let o = std::panic::catch_unwind(|| run(&r.0, args))
            .unwrap_or_else(|_| panic!("{args:?} panicked"));
        assert_eq!(o.code, 2, "{args:?}: {} {}", o.out, o.err);
        assert!(o.err.starts_with("thermo: "), "{args:?}: {}", o.err);
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "{args:?} reached the network"
        );
    }
    // Boundary values are accepted (minutes is local, so it can run here).
    for args in [
        &["minutes", "--last", "0.5", "--limit", "1"][..],
        &["minutes", "--last", "1e5", "--limit", "20000", "--json"],
    ] {
        assert_eq!(run(&r.0, args).code, 0, "{args:?}");
    }
    let _ = ps;
}

/// Echo suppression works: the password is read, the prompt goes to stderr, the mode is restored —
/// also when stdin ends early or the read itself fails.
#[test]
fn terminal_password_with_echo_off_and_restored() {
    let r = Root::new("echo-ok");
    let log = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let f = Fake {
        echo: Some(log.clone()),
        ..Default::default()
    };
    let (o, consumed) = run_interactive(
        &r.0,
        &f,
        &["accounts", "add", "homehub"],
        "correct horse 1\n",
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(consumed, 16);
    assert_eq!(o.err, "Password for homehub: \n");
    assert_eq!(*log.borrow(), ["off", "restored"]);
    // EOF: nothing typed → exit 2, mode restored.
    log.borrow_mut().clear();
    let (o, _) = run_interactive(&r.0, &f, &["accounts", "add", "mini"], "");
    assert_eq!(o.code, 2);
    assert_eq!(*log.borrow(), ["off", "restored"]);
    // A failing read restores the mode too.
    struct Broken;
    impl std::io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("console gone"))
        }
    }
    impl std::io::BufRead for Broken {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            Err(std::io::Error::other("console gone"))
        }
        fn consume(&mut self, _: usize) {}
    }
    log.borrow_mut().clear();
    let (mut out, mut err, mut input) = (Vec::new(), Vec::new(), Broken);
    let mut ctx = Ctx {
        out: &mut out,
        err: &mut err,
        input: &mut input,
        interactive: true,
        paths: Ok(thermo_cli::Paths::under(&r.0)),
        system: &f,
        legacy: false,
    };
    let code = thermo_cli::run(&words(&["accounts", "add", "mini"]), &mut ctx);
    assert_eq!(code, 2);
    assert_eq!(*log.borrow(), ["off", "restored"]);
    assert!(r
        .sharing()
        .load_accounts()
        .unwrap()
        .record("mini")
        .is_none());
}

/// The Windows updater's argument rules (Docs/CLI.md): simulation-only options, URL schemes and
/// ranges are usage errors before anything is fetched; without a (simulated) service the commands
/// exit 17 (degraded: not running).
#[test]
fn update_arguments_and_missing_service() {
    let r = Root::new("update-args");
    for args in [
        &["update", "check", "--prefix", "x"][..],
        &["update", "check", "--simulate"],
        &["update", "--test-fail-health"],
        &["update", "apply", "--test-inject", "crash-after:install"],
        &["update", "check", "--feed", "http://example.org/feed"],
        &["update", "apply", "--timeout", "3"],
        &["update", "rollback", "--to", "0"],
        &["update", "check", "--trust-key", "k"],
        &[
            "update",
            "status",
            "--simulate",
            "--prefix",
            "/definitely/missing",
        ],
    ] {
        let o = run(&r.0, args);
        assert_eq!(o.code, 2, "{args:?}: {} {}", o.out, o.err);
    }
    #[cfg(windows)]
    {
        let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("update-nosvc-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(".thermo-simulation-root"), b"").unwrap();
        let p = d.display().to_string();
        for args in [
            &[
                "update",
                "check",
                "--simulate",
                "--prefix",
                &p,
                "--feed",
                "file:///D:/nothing",
            ][..],
            &["update", "status", "--simulate", "--prefix", &p],
            &["update", "rollback", "--yes", "--simulate", "--prefix", &p],
        ] {
            let o = run(&r.0, args);
            assert_eq!(o.code, 17, "{args:?}: {} {}", o.out, o.err);
            assert!(o.err.contains("not running"), "{}", o.err);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// `status` / `doctor` show the updater's state (phase 3b): configured → ok; an incomplete rollback →
/// doctor fails; service not answering → warning.
#[test]
fn status_and_doctor_show_the_update_state() {
    let r = Root::new("update-state");
    seed(&r);
    let mut f = healthy();
    f.update = UpdateInfo {
        configured: true,
        feed: Some("https://feed.example/windows/stable.json".into()),
        trusted_keys: 1,
        service_reachable: true,
        installed: Some("0.15.1 (build 115)".into()),
        last_check: Some(json!({"status": "up-to-date", "checkedAt": "2026-11-11T12:00:00Z"})),
        quarantine: vec![116],
        kept: vec![115, 114],
        ..Default::default()
    };
    let o = run_with(&r.0, &f, &["status", "--json"], "");
    let v: Value = serde_json::from_str(&o.out).unwrap();
    assert_eq!(v["update"]["configured"], true);
    assert_eq!(v["update"]["quarantine"], json!([116]));
    let o = run_with(&r.0, &f, &["status"], "");
    assert!(
        o.out.contains(
            "https://feed.example/windows/stable.json · 1 key(s) · last check up-to-date"
        ),
        "{}",
        o.out
    );
    assert!(o.out.contains("quarantined [116]"), "{}", o.out);
    let check = |f: &Fake| {
        let o = run_with(&r.0, f, &["doctor", "--json"], "");
        let v: Value = serde_json::from_str(&o.out).unwrap();
        let c = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["check"] == "update feed")
            .unwrap()
            .clone();
        (o.code, c["result"].as_str().unwrap().to_string())
    };
    assert_eq!(check(&f), (0, "ok".into()));
    f.update.pending_recovery = true;
    f.update.last_result = Some(json!({"result": "rollback_incomplete"}));
    assert_eq!(check(&f), (1, "fail".into()));
    f.update = UpdateInfo {
        error: Some("pipe closed".into()),
        ..Default::default()
    };
    assert_eq!(check(&f).1, "warn");
}

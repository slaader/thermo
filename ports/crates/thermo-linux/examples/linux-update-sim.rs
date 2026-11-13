//! The Linux update simulation (Docs/UPDATES.md, "Linux: testing"): `Tools/test-update-sim-linux.sh`
//! or `cargo run --example linux-update-sim -p thermo-linux [-- <name filter>]`. Linux only (dpkg-deb).
//!
//! Every case gets its own simulation root (`<tmp>/case/` with the `.thermo-simulation-root`
//! marker), a `file://` feed signed with throwaway Ed25519 keys, and synthetic packages built with
//! `dpkg-deb --build`: their `usr/libexec/thermo/thermod` is a small shell script that writes the
//! daemon status file the health check reads (healthy, wrong build, crash on start, …). The real
//! updater code runs against that root (`dpkg-deb -x` instead of `dpkg -i`, a detached child
//! instead of systemd); nothing outside the temporary directory is touched, nothing runs as root.

use std::path::{Path, PathBuf};
use std::process::Command;
use thermo_core::update::{key_string, linux_feed, seal, signing_key};
use thermo_linux::layout::{Layout, SIM_MARKER};
use thermo_linux::update::config::Settings;
use thermo_linux::update::run::{self, ApplyOptions};
use thermo_service::update::txn::Faults;

#[derive(Clone, Copy, PartialEq)]
enum Daemon {
    Healthy,
    /// Reports another build than its package.
    WrongBuild,
    /// Exits at once.
    Crash,
}

struct Pkg {
    version: &'static str,
    build: i64,
    daemon: Daemon,
    /// Keys the package installs (default: the feed's signing key).
    keys: Option<Vec<String>>,
    /// Debian Version field override (a package that lies about itself).
    deb_version: Option<String>,
    /// The package ships a `usr/bin/thermo` that cannot run (exit 127).
    broken_cli: bool,
    /// The package ships a `preinst` (one that would refuse a downgrade). Thermo's packages never
    /// do; the updater refuses such a rollback target (review round 3).
    preinst: bool,
}

fn pkg(version: &'static str, build: i64) -> Pkg {
    Pkg {
        version,
        build,
        daemon: Daemon::Healthy,
        keys: None,
        deb_version: None,
        broken_cli: false,
        preinst: false,
    }
}

struct Case {
    dir: PathBuf,
    prefix: PathBuf,
    feed: PathBuf,
    key: ring::signature::Ed25519KeyPair,
    other: ring::signature::Ed25519KeyPair,
}

fn sh(cmd: &mut Command) {
    let out = cmd.output().expect("spawn");
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

impl Case {
    fn new(name: &str) -> Case {
        let dir =
            std::env::temp_dir().join(format!("thermo-linux-sim-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let prefix = dir.join("root");
        std::fs::create_dir_all(&prefix).unwrap();
        std::fs::write(prefix.join(SIM_MARKER), "").unwrap();
        let feed = dir.join("feed/linux");
        std::fs::create_dir_all(feed.join("releases")).unwrap();
        Case {
            dir,
            prefix,
            feed,
            key: signing_key(&[7u8; 32]),
            other: signing_key(&[9u8; 32]),
        }
    }

    fn layout(&self) -> Layout {
        Layout::simulation(&self.prefix)
    }

    fn settings(&self) -> Settings {
        Settings::load(
            self.layout(),
            Some(&format!("file://{}/", self.feed.display())),
        )
        .unwrap()
    }

    fn keys(&self) -> Vec<String> {
        vec![key_string(&self.key)]
    }

    /// A .deb with the shell-script daemon.
    fn build_deb(&self, p: &Pkg) -> PathBuf {
        let tree = self.dir.join(format!(
            "pkg-{}-{:?}-{}-{}",
            p.build, p.daemon as u8, p.broken_cli, p.preinst
        ));
        let _ = std::fs::remove_dir_all(&tree);
        let bin = tree.join("usr/libexec/thermo");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(tree.join("DEBIAN")).unwrap();
        std::fs::create_dir_all(tree.join("usr/share/thermo/keys")).unwrap();
        let report = if p.daemon == Daemon::WrongBuild {
            p.build + 1000
        } else {
            p.build
        };
        let body = match p.daemon {
            Daemon::Crash => "exit 3\n".to_string(),
            _ => format!(
                "mkdir -p \"$root/run/thermo\"\nwhile :; do\n  printf '{{\"schema\":1,\"version\":\"{}\",\"build\":{report},\"pid\":%d,\"updatedAt\":%s}}\\n' $$ \"$(date +%s.%N)\" > \"$root/run/thermo/.status.tmp\"\n  mv \"$root/run/thermo/.status.tmp\" \"$root/run/thermo/status.json\"\n  sleep 1\ndone\n",
                p.version
            ),
        };
        let script = format!(
            "#!/bin/sh\n# simulated thermod {} (build {})\nroot=\"$2\"\n{body}",
            p.version, p.build
        );
        let d = bin.join("thermod");
        std::fs::write(&d, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        if p.preinst {
            let pre = tree.join("DEBIAN/preinst");
            std::fs::write(
                &pre,
                "#!/bin/sh\nif [ \"$1\" = upgrade ]; then echo refusing >&2; exit 1; fi\nexit 0\n",
            )
            .unwrap();
            std::fs::set_permissions(&pre, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        if p.broken_cli {
            let cli = tree.join("usr/bin/thermo");
            std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
            std::fs::write(&cli, "#!/bin/sh\nexit 127\n").unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let keys = p.keys.clone().unwrap_or_else(|| self.keys());
        std::fs::write(
            tree.join("usr/share/thermo/keys/UpdatePublicKeys.txt"),
            keys.join("\n") + "\n",
        )
        .unwrap();
        std::fs::set_permissions(
            tree.join("usr/share/thermo/keys/UpdatePublicKeys.txt"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let version = p
            .deb_version
            .clone()
            .unwrap_or_else(|| linux_feed::deb_version(p.version, p.build));
        std::fs::write(
            tree.join("DEBIAN/control"),
            format!("Package: thermo\nVersion: {version}\nArchitecture: amd64\nMaintainer: sim <sim@example.org>\nDescription: simulated Thermo\n"),
        )
        .unwrap();
        let out = self.dir.join(format!(
            "thermo-{}-{}-{}-{}.deb",
            p.build, p.daemon as u8, p.broken_cli, p.preinst
        ));
        sh(Command::new("dpkg-deb")
            .args(["--root-owner-group", "-Zxz", "--build"])
            .arg(&tree)
            .arg(&out)
            .stdout(std::process::Stdio::null()));
        out
    }

    /// Manifest + envelope for a package, signed by `signer`; returns the envelope bytes.
    fn envelope(
        &self,
        p: &Pkg,
        deb: &Path,
        signer: &ring::signature::Ed25519KeyPair,
        tweak: impl Fn(&mut serde_json::Value),
    ) -> Vec<u8> {
        let (sha, size) = thermo_core::update::sha256_file(deb).unwrap();
        let mut m = serde_json::json!({
            "schema": 2, "product": linux_feed::PRODUCT, "platform": linux_feed::PLATFORM,
            "channel": "stable", "version": p.version, "build": p.build, "minimumOS": "2.31",
            "package": "thermo", "architecture": "amd64",
            "url": format!("releases/{}/{}", p.build, linux_feed::deb_name(p.version, p.build)),
            "sha256": sha, "size": size, "keys": p.keys.clone().unwrap_or_else(|| self.keys()),
            "source": {"revision": "a".repeat(40), "dirty": false},
            "notes": "simulated", "publishedAt": "2026-11-13T12:00:00Z"});
        tweak(&mut m);
        seal(&serde_json::to_vec(&m).unwrap(), &[signer])
    }

    /// Publishes `p` into the feed (immutable release dir + entry point).
    fn publish(&self, p: &Pkg) {
        self.publish_with(p, &self.key, |_| {})
    }

    fn publish_with(
        &self,
        p: &Pkg,
        signer: &ring::signature::Ed25519KeyPair,
        tweak: impl Fn(&mut serde_json::Value),
    ) {
        let deb = self.build_deb(p);
        let env = self.envelope(p, &deb, signer, tweak);
        let rel = self.feed.join(format!("releases/{}", p.build));
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::copy(&deb, rel.join(linux_feed::deb_name(p.version, p.build))).unwrap();
        std::fs::write(rel.join("stable.json"), &env).unwrap();
        std::fs::write(self.feed.join("stable.json"), &env).unwrap();
    }

    /// Simulates the package installer's first install of `p` (what `apt install ./x.deb` does):
    /// extract, record, start the daemon, install the keys.
    fn install_initial(&self, p: &Pkg) {
        let deb = self.build_deb(p);
        let l = self.layout();
        std::fs::create_dir_all(&l.root).unwrap();
        std::fs::create_dir_all(l.state()).unwrap();
        sh(Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&l.root));
        // The installed CLI (the updater copies it as its recovery runner): the real `thermo`
        // built for this run (THERMO_SIM_CLI, set by Tools/test-update-sim-linux.sh).
        if let Some(cli) = std::env::var_os("THERMO_SIM_CLI") {
            std::fs::create_dir_all(l.cli().parent().unwrap()).unwrap();
            std::fs::copy(cli, l.cli()).unwrap();
        }
        std::fs::create_dir_all(l.sim_installed().parent().unwrap()).unwrap();
        std::fs::write(
            l.sim_installed(),
            serde_json::to_vec(&serde_json::json!({"version": p.version, "build": p.build}))
                .unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(l.default_feed_file().parent().unwrap()).unwrap();
        std::fs::write(
            l.default_feed_file(),
            format!("file://{}/\n", self.feed.display()),
        )
        .unwrap();
        start_daemon(&l);
    }

    /// The installed build per the simulated dpkg record (`ii` only; `rc` or a partial state is
    /// not installed).
    fn installed(&self) -> Option<i64> {
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(self.layout().sim_installed()).ok()?).ok()?;
        if v["status"].as_str().is_some_and(|s| s.trim() != "ii") {
            return None;
        }
        v["build"].as_i64()
    }

    fn running_build(&self) -> Option<i64> {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        thermo_linux::status::DaemonStatus::load(&self.layout().status_file())
            .ok()
            .filter(|s| {
                s.age(thermo_core::clock::unix_now())
                    .is_some_and(|a| a < 5.0)
            })
            .map(|s| s.build)
    }

    fn policy(&self) -> thermo_wire::updates::UpdatePolicy {
        thermo_service::update::policy::load(&self.layout().policy()).unwrap()
    }

    fn pending(&self) -> bool {
        thermo_service::update::txn::Journal::load(&self.layout().journal())
            .is_some_and(|j| j.pending())
    }

    fn stop(&self) {
        let l = self.layout();
        if let Ok(b) = std::fs::read(l.sim_service()) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&b) {
                if let Some(pid) = v["pid"].as_i64() {
                    // Only our own simulated daemon (the pid may have been recycled).
                    let ours = std::fs::read(format!("/proc/{pid}/cmdline"))
                        .map(|c| String::from_utf8_lossy(&c).contains(&*l.root.to_string_lossy()))
                        .unwrap_or(false);
                    if ours {
                        unsafe { libc_kill(pid as i32) };
                    }
                }
            }
        }
    }
}

/// A case that returns early (a failed check) still stops the daemon it started.
impl Drop for Case {
    fn drop(&mut self) {
        self.stop();
    }
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
unsafe fn libc_kill(pid: i32) {
    if pid > 0 {
        kill(pid, 15);
        std::thread::sleep(std::time::Duration::from_millis(200));
        kill(pid, 9);
    }
}

/// The initial install's daemon (later ones are started by the updater's effects).
fn start_daemon(l: &Layout) {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(l.daemon());
    c.arg("--simulate-root")
        .arg(&l.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    unsafe {
        c.pre_exec(|| {
            extern "C" {
                fn setsid() -> i32;
                fn signal(sig: i32, handler: usize) -> usize;
            }
            // Earlier cases ran a transaction in this process, which ignores SIGHUP/SIGINT/
            // SIGTERM; a daemon must not inherit that (SIG_DFL = 0).
            for sig in [1, 2, 13, 15] {
                signal(sig, 0);
            }
            setsid();
            Ok(())
        });
    }
    let child = c.spawn().unwrap();
    std::fs::create_dir_all(l.sim_service().parent().unwrap()).unwrap();
    std::fs::write(
        l.sim_service(),
        serde_json::to_vec(&serde_json::json!({"pid": child.id()})).unwrap(),
    )
    .unwrap();
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
}

fn opts() -> ApplyOptions {
    ApplyOptions {
        timeout: 6,
        reason: "simulation".into(),
        ..Default::default()
    }
}

fn quiet(_: &str) {}

type CaseFn = fn() -> Result<(), String>;

fn check(cond: bool, what: &str) -> Result<(), String> {
    if cond {
        Ok(())
    } else {
        Err(what.to_string())
    }
}

fn happy_path() -> Result<(), String> {
    let c = Case::new("happy");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.code == 10 && k.status == "available",
        "check says available (10)",
    )?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "installed" && r.exit_code == 0,
        &format!("installed: {r:?}"),
    )?;
    check(c.installed() == Some(101), "dpkg (simulated) has 101")?;
    check(c.running_build() == Some(101), "daemon runs 101")?;
    check(
        c.policy().highest_seen_build == 101,
        "stale-feed floor raised",
    )?;
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.code == 0 && k.status == "up-to-date",
        "then up to date (0)",
    )?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "nothing_to_do" && r.exit_code == 0,
        "second apply: nothing to do",
    )?;
    // Manual rollback to the kept 100, which quarantines 101.
    let r = run::rollback(&s, None, &opts(), &quiet);
    check(
        r.result == "restored" && r.exit_code == 0,
        &format!("rollback: {r:?}"),
    )?;
    check(
        c.installed() == Some(100) && c.running_build() == Some(100),
        "100 back and running",
    )?;
    check(
        c.policy().is_quarantined(101),
        "101 quarantined after a manual rollback",
    )?;
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.status == "quarantined" && k.code == 0,
        "101 is no longer offered",
    )?;
    // Roll forward needs --to.
    let r = run::rollback(&s, Some(101), &opts(), &quiet);
    check(
        r.result == "restored" && c.installed() == Some(101),
        "roll forward with --to 101",
    )?;
    c.stop();
    Ok(())
}

fn health_failure_rolls_back(daemon: Daemon) -> Result<(), String> {
    let c = Case::new(if daemon == Daemon::Crash {
        "crash"
    } else {
        "wrongbuild"
    });
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&Pkg {
        daemon,
        ..pkg("0.18.0", 101)
    });
    let s = c.settings();
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "rolled_back" && r.exit_code == 13,
        &format!("rolled back (13): {r:?}"),
    )?;
    check(
        c.installed() == Some(100) && c.running_build() == Some(100),
        "100 restored and running",
    )?;
    check(c.policy().is_quarantined(101), "101 quarantined")?;
    check(!c.pending(), "journal finished")?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "nothing_to_do",
        "the quarantined build is not retried",
    )?;
    c.stop();
    Ok(())
}

fn wrong_build() -> Result<(), String> {
    health_failure_rolls_back(Daemon::WrongBuild)
}
fn crash_on_start() -> Result<(), String> {
    health_failure_rolls_back(Daemon::Crash)
}

fn keys_mismatch() -> Result<(), String> {
    let c = Case::new("keys");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    // The manifest lists the signing key, the package installs another one.
    let mut p = pkg("0.18.0", 101);
    p.keys = Some(vec![key_string(&c.other)]);
    let deb = c.build_deb(&p);
    let keys = c.keys();
    let env = c.envelope(&p, &deb, &c.key, |m| m["keys"] = serde_json::json!(keys));
    let rel = c.feed.join("releases/101");
    std::fs::create_dir_all(&rel).unwrap();
    std::fs::copy(&deb, rel.join(linux_feed::deb_name("0.18.0", 101))).unwrap();
    std::fs::write(c.feed.join("stable.json"), &env).unwrap();
    let r = run::apply(&c.settings(), &opts(), &quiet);
    check(
        r.exit_code == 13 && c.installed() == Some(100),
        &format!("keys checked after install: {r:?}"),
    )?;
    c.stop();
    Ok(())
}

fn refused_before_any_change() -> Result<(), String> {
    let c = Case::new("refused");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    let s = c.settings();
    // Untrusted signer.
    c.publish_with(&pkg("0.18.0", 101), &c.other, |_| {});
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.exit_code == 12,
        &format!("untrusted signature → 12: {r:?}"),
    )?;
    // SHA-256 mismatch.
    c.publish_with(&pkg("0.18.0", 101), &c.key, |m| {
        m["sha256"] = serde_json::json!("b".repeat(64))
    });
    let r = run::apply(&s, &opts(), &quiet);
    check(r.exit_code == 12, &format!("hash mismatch → 12: {r:?}"))?;
    // Size cap: the manifest says fewer bytes than the file has.
    c.publish_with(&pkg("0.18.0", 101), &c.key, |m| {
        m["size"] = serde_json::json!(100)
    });
    let r = run::apply(&s, &opts(), &quiet);
    check(r.exit_code == 12, &format!("byte cap → 12: {r:?}"))?;
    // A package whose control file is another version.
    c.publish(&Pkg {
        deb_version: Some("0.0.9-101".into()),
        ..pkg("0.18.0", 101)
    });
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.exit_code == 12 && r.message.contains("not thermo 0.18.0-101"),
        &format!("control fields → 12: {r:?}"),
    )?;
    // A Windows manifest in the Linux feed.
    c.publish_with(&pkg("0.18.0", 101), &c.key, |m| {
        m["product"] = serde_json::json!("cz.sgdovin.Thermo.windows");
    });
    let r = run::apply(&s, &opts(), &quiet);
    check(r.exit_code == 12, &format!("other product → 12: {r:?}"))?;
    check(
        c.installed() == Some(100) && c.running_build() == Some(100),
        "nothing changed",
    )?;
    check(!c.pending(), "no journal")?;
    // Feed unavailable, not configured.
    std::fs::remove_file(c.feed.join("stable.json")).unwrap();
    let r = run::apply(&s, &opts(), &quiet);
    check(r.exit_code == 14, &format!("feed missing → 14: {r:?}"))?;
    std::fs::remove_file(c.layout().keys_file()).unwrap();
    let r = run::apply(&c.settings(), &opts(), &quiet);
    check(r.exit_code == 15, &format!("no keys → 15: {r:?}"))?;
    c.stop();
    Ok(())
}

fn stale_feed() -> Result<(), String> {
    let c = Case::new("stale");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    std::fs::create_dir_all(c.layout().update_dir()).unwrap();
    thermo_service::update::policy::update(&c.layout().policy(), &c.layout().policy_lock(), |p| {
        p.see(105)
    })
    .unwrap();
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.status == "stale-feed" && k.code == 12,
        &format!("replayed feed refused: {} {}", k.status, k.code),
    )?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.exit_code == 12 && c.installed() == Some(100),
        "and not installed",
    )?;
    c.stop();
    Ok(())
}

fn no_rollback_package() -> Result<(), String> {
    let c = Case::new("noseed");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101)); // releases/100 is not in the feed
    let s = c.settings();
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.exit_code == 1 && r.message.contains("--allow-no-rollback") && c.installed() == Some(100),
        &format!("refused without a rollback package: {r:?}"),
    )?;
    let o = ApplyOptions {
        allow_no_rollback: true,
        ..opts()
    };
    let r = run::apply(&s, &o, &quiet);
    check(
        r.result == "installed" && c.installed() == Some(101),
        &format!("installed with --allow-no-rollback: {r:?}"),
    )?;
    c.stop();
    Ok(())
}

fn busy_lock() -> Result<(), String> {
    let c = Case::new("busy");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    std::fs::create_dir_all(c.layout().update_dir()).unwrap();
    let held = thermo_service::update::fsutil::Lock::try_acquire(&c.layout().lock())
        .unwrap()
        .unwrap();
    // flock locks are per open file description: a second open in this process conflicts too.
    let r = run::apply(&s, &opts(), &quiet);
    check(r.exit_code == 5, &format!("lock held → 5: {r:?}"))?;
    check(run::update_busy(&s), "busy probe sees it")?;
    drop(held);
    check(!run::update_busy(&s), "and its release")?;
    c.stop();
    Ok(())
}

fn remote_request() -> Result<(), String> {
    let c = Case::new("remote");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    let s = c.settings();
    let r = run::remote(&s, "test");
    check(r.state == "upToDate", &format!("up to date: {r:?}"))?;
    c.publish(&pkg("0.18.0", 101));
    let r = run::remote(&s, "test");
    check(
        r.state == "started" && r.offered.as_deref() == Some("0.18.0 (build 101)"),
        &format!("started: {r:?}"),
    )?;
    check(
        c.layout().update_request().is_file(),
        "request file written for thermo-update.path",
    )?;
    check(
        c.installed() == Some(100),
        "the daemon side installs nothing itself",
    )?;
    std::fs::create_dir_all(c.layout().config_file().parent().unwrap()).unwrap();
    std::fs::write(c.layout().config_file(), "remote-updates = no\n").unwrap();
    let r = run::remote(&c.settings(), "test");
    check(
        r.state == "disabled",
        &format!("disabled by update.conf: {r:?}"),
    )?;
    c.stop();
    Ok(())
}

/// Review round 2, finding 9: a crash after the recovery marker but before the first journal
/// (nothing was changed) leaves an orphan marker; the registered entry point clears it and remote
/// requests stop answering busy. A corrupt or unreadable journal keeps the marker (fail closed).
fn orphan_recovery_marker_is_cleared() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("THERMO_SIM_CLI")
        .ok_or("THERMO_SIM_CLI is not set (run Tools/test-update-sim-linux.sh)")?;
    let run_entry = |c: &Case| {
        Command::new(c.layout().recovery_runner())
            .args(["update", "_recover", "--simulate", "--prefix"])
            .arg(&c.prefix)
            .output()
            .map(|o| o.status.code())
            .map_err(|e| e.to_string())
    };
    let c = Case::new("orphan");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let o = ApplyOptions {
        crash_after_marker: true,
        ..opts()
    };
    let r = run::apply(&s, &o, &quiet);
    check(
        r.message.contains("simulated crash"),
        &format!("crash: {r:?}"),
    )?;
    check(
        c.layout().recovery_marker().exists() && !c.layout().journal().exists(),
        "marker without a journal (fresh install)",
    )?;
    for attempt in 1..=2 {
        let code = run_entry(&c)?;
        check(
            code == Some(0),
            &format!("entry point attempt {attempt}: exit {code:?}"),
        )?;
    }
    check(
        !c.layout().recovery_marker().exists(),
        "the orphan marker is cleared",
    )?;
    let rr = run::remote(&s, "test");
    check(
        rr.state == "started",
        &format!("remote updates work again: {rr:?}"),
    )?;
    check(
        c.installed() == Some(100),
        "nothing was installed by the recovery",
    )?;
    // Corrupt and unreadable journals with a marker: recovery refuses, the marker stays.
    for (what, bytes, mode) in [
        ("corrupt", &b"{ not json"[..], 0o644u32),
        ("unreadable", &b"{}"[..], 0o000),
    ] {
        let c = Case::new(&format!("orphan-{what}"));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&pkg("0.18.0", 101));
        run::apply(&c.settings(), &o, &quiet);
        std::fs::write(c.layout().journal(), bytes).unwrap();
        std::fs::set_permissions(c.layout().journal(), std::fs::Permissions::from_mode(mode))
            .unwrap();
        let code = run_entry(&c)?;
        check(
            code != Some(0),
            &format!("{what} journal: recovery must not report success ({code:?})"),
        )?;
        check(
            c.layout().recovery_marker().exists(),
            &format!("{what} journal: the marker stays"),
        )?;
        let rr = run::remote(&c.settings(), "test");
        check(
            rr.state == "busy",
            &format!("{what} journal: still busy, never started: {rr:?}"),
        )?;
        std::fs::set_permissions(c.layout().journal(), std::fs::Permissions::from_mode(0o644))
            .unwrap();
    }
    Ok(())
}

/// Review round 2, finding 11: recovery needs only the journal and the retained packages; an
/// invalid feed (package default or `feed=` in update.conf) must not block it, while an ordinary
/// check keeps rejecting that feed.
fn recovery_does_not_need_a_valid_feed() -> Result<(), String> {
    std::env::var_os("THERMO_SIM_CLI")
        .ok_or("THERMO_SIM_CLI is not set (run Tools/test-update-sim-linux.sh)")?;
    for what in ["default feed", "update.conf feed"] {
        let c = Case::new(&format!("badfeed-{}", what.split(' ').next().unwrap()));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&Pkg {
            daemon: Daemon::Crash,
            broken_cli: true,
            ..pkg("0.18.0", 101)
        });
        let r = run::apply(
            &c.settings(),
            &ApplyOptions {
                faults: Faults::parse("crash-after:install").unwrap(),
                ..opts()
            },
            &quiet,
        );
        check(
            r.message.contains("simulated crash"),
            &format!("{what}: crash: {r:?}"),
        )?;
        let l = c.layout();
        if what == "default feed" {
            std::fs::write(l.default_feed_file(), "http://invalid-feed/linux/\n").unwrap();
        } else {
            std::fs::create_dir_all(l.config_file().parent().unwrap()).unwrap();
            std::fs::write(l.config_file(), "feed = http://invalid-feed/linux/\n").unwrap();
        }
        let out = Command::new(l.recovery_runner())
            .args(["update", "_recover", "--simulate", "--prefix"])
            .arg(&c.prefix)
            .output()
            .map_err(|e| e.to_string())?;
        check(
            out.status.success(),
            &format!(
                "{what}: recovery with an invalid feed, exit {:?}: {}{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )?;
        check(
            c.installed() == Some(100) && !c.pending(),
            &format!("{what}: 100 restored"),
        )?;
        let rejected = match Settings::load(l.clone(), None) {
            Err(_) => true,
            Ok(s) => run::check(&s, false, false).is_err(),
        };
        check(
            rejected,
            &format!("{what}: an ordinary check still rejects the feed"),
        )?;
    }
    Ok(())
}

/// Review round 1, finding 2: an update interrupted after dpkg changed the system — with the new
/// daemon and the new CLI unable to run — is recovered by the registered entry point alone
/// (`thermo-update-recover.service`, started at boot, by its timer and on the runner's failure),
/// never by a manual `update status`. A remote request meanwhile does not call it up to date.
fn interrupted_update_recovers_without_a_manual_call() -> Result<(), String> {
    for (point, daemon) in [
        ("install", Daemon::Crash),
        ("undo-install", Daemon::WrongBuild),
    ] {
        let c = Case::new(&format!("boot-{point}"));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&Pkg {
            daemon,
            broken_cli: true,
            ..pkg("0.18.0", 101)
        });
        let s = c.settings();
        let o = ApplyOptions {
            faults: Faults::parse(&format!("crash-after:{point}")).unwrap(),
            ..opts()
        };
        let r = run::apply(&s, &o, &quiet);
        check(
            r.message.contains("simulated crash"),
            &format!("{point}: crash: {r:?}"),
        )?;
        let cli_runs = Command::new(c.layout().cli()).arg("--version").output();
        check(
            cli_runs.map(|o| !o.status.success()).unwrap_or(true),
            &format!("{point}: the installed CLI is the broken new one"),
        )?;
        let rr = run::remote(&s, "test");
        check(
            rr.state != "upToDate",
            &format!("{point}: a remote request must not call a pending update up to date: {rr:?}"),
        )?;
        boot(&c, point)?;
        check(
            c.installed() == Some(100),
            &format!("{point}: 100 restored"),
        )?;
        check(
            c.running_build() == Some(100),
            &format!("{point}: the daemon runs 100"),
        )?;
        if point == "undo-install" {
            check(
                c.policy().is_quarantined(101),
                "the unhealthy 101 is quarantined",
            )?;
        }
    }
    let units = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer/linux/systemd");
    let updater = std::fs::read_to_string(units.join("thermo-update.service")).unwrap();
    check(
        updater.contains("OnFailure=thermo-recover.service"),
        "a failed remote run starts the recovery at once",
    )?;
    Ok(())
}

/// "Reboot" of a simulation root: the daemon is gone; systemd starts the updater's own recovery
/// units (`/etc/systemd/system/thermo-recover.{service,timer}`, enabled through
/// `timers.target.wants`) when their conditions hold. Runs the service's `ExecStart` mapped into
/// the root, then requires a terminal journal and the registration removed again.
fn boot(c: &Case, label: &str) -> Result<(), String> {
    let cli = std::env::var_os("THERMO_SIM_CLI")
        .ok_or("THERMO_SIM_CLI is not set (run Tools/test-update-sim-linux.sh)")?;
    c.stop();
    let l = c.layout();
    let svc = l.p("/etc/systemd/system/thermo-recover.service");
    let timer = l.p("/etc/systemd/system/thermo-recover.timer");
    let wants = l.p("/etc/systemd/system/timers.target.wants/thermo-recover.timer");
    let unit = std::fs::read_to_string(&svc)
        .map_err(|e| format!("{label}: the recovery service is not registered: {e}"))?;
    let t = std::fs::read_to_string(&timer)
        .map_err(|e| format!("{label}: the recovery timer is not registered: {e}"))?;
    check(
        t.contains("OnBootSec="),
        &format!("{label}: the timer runs at boot"),
    )?;
    check(
        std::fs::symlink_metadata(&wants).is_ok(),
        &format!("{label}: the timer is enabled (timers.target.wants)"),
    )?;
    let value = |k: &str| {
        unit.lines()
            .filter_map(|l| l.strip_prefix(&format!("{k}=")))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    for cond in value("ConditionPathExists")
        .into_iter()
        .chain(value("ConditionFileIsExecutable"))
    {
        check(
            l.p(&cond).exists(),
            &format!("{label}: the recovery unit's condition {cond} holds"),
        )?;
    }
    let exec = value("ExecStart");
    let argv: Vec<&str> = exec
        .first()
        .ok_or("no ExecStart")?
        .split_whitespace()
        .collect();
    let runner = l.p(argv[0]);
    check(
        std::fs::read(&runner).ok() == std::fs::read(&cli).ok(),
        &format!("{label}: the runner is the root-owned copy of the CLI from before the update"),
    )?;
    let out = Command::new(&runner)
        .args(&argv[1..])
        .args(["--simulate", "--prefix"])
        .arg(&c.prefix)
        .output()
        .map_err(|e| e.to_string())?;
    check(
        out.status.success(),
        &format!(
            "{label}: recovery entry point exit {:?}: {}{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )?;
    check(!c.pending(), &format!("{label}: journal terminal"))?;
    check(
        !l.recovery_marker().exists() && !svc.exists() && !timer.exists() && !wants.exists(),
        &format!("{label}: marker and recovery registration removed after the recovery"),
    )?;
    Ok(())
}

/// A deliberate removal as dpkg leaves it: `rc` (removed, config files kept) or purged (no
/// record). The package's files are gone; the updater's runner, marker and units remain.
fn remove_deliberately(c: &Case, purged: bool) {
    let l = c.layout();
    c.stop();
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(l.sim_installed()).unwrap()).unwrap();
    if purged {
        let _ = std::fs::remove_file(l.sim_installed());
    } else {
        std::fs::write(
            l.sim_installed(),
            serde_json::to_vec(
                &serde_json::json!({"version": v["version"], "build": v["build"], "status": "rc"}),
            )
            .unwrap(),
        )
        .unwrap();
    }
    for f in [l.cli(), l.daemon()] {
        let _ = std::fs::remove_file(f);
    }
}

/// After the recovery: still removed, the interrupted update cancelled (journal set aside),
/// nothing armed.
fn stays_removed(c: &Case, label: &str) -> Result<(), String> {
    check(c.installed().is_none(), &format!("{label}: stays removed"))?;
    let l = c.layout();
    check(
        l.update_dir().join("journal.cancelled.json").exists() && !c.pending(),
        &format!("{label}: the interrupted update is cancelled (journal set aside)"),
    )?;
    check(
        !l.recovery_marker().exists() && !l.p("/etc/systemd/system/thermo-recover.timer").exists(),
        &format!("{label}: no recovery armed"),
    )?;
    Ok(())
}

/// Review round 3, findings 13 and 15 (and the rest of 8): a deliberate removal while an update
/// is pending must stay removed — decided by recovery from the dpkg state, not by any maintainer
/// script, environment flag or lock. A later root apply must not reinstall either.
fn deliberate_removal_with_a_pending_update_stays_removed() -> Result<(), String> {
    for purged in [false, true] {
        let label = if purged { "purged" } else { "removed (rc)" };
        let c = Case::new(if purged {
            "removed-purged"
        } else {
            "removed-rc"
        });
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&pkg("0.18.0", 101));
        let s = c.settings();
        let o = ApplyOptions {
            faults: Faults::parse("crash-after:install").unwrap(),
            ..opts()
        };
        let r = run::apply(&s, &o, &quiet);
        check(
            r.message.contains("simulated crash"),
            &format!("{label}: crash: {r:?}"),
        )?;
        remove_deliberately(&c, purged);
        boot(&c, label)?;
        stays_removed(&c, label)?;
        let r = run::apply(&s, &opts(), &quiet);
        check(
            c.installed().is_none(),
            &format!("{label}: a later apply does not reinstall: {r:?}"),
        )?;
    }
    Ok(())
}

/// Review round 3, finding 14: after a rollback to an older package (whose maintainer scripts
/// know nothing of the new recovery), a deliberate removal still stays removed.
fn rollback_to_older_then_removal_stays_removed() -> Result<(), String> {
    let c = Case::new("older-removed");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let r = run::apply(&s, &opts(), &quiet);
    check(r.result == "installed", &format!("101: {r:?}"))?;
    let o = ApplyOptions {
        faults: Faults::parse("crash-after:install").unwrap(),
        ..opts()
    };
    let r = run::rollback(&s, None, &o, &quiet);
    check(
        r.message.contains("simulated crash") && c.installed() == Some(100),
        &format!("rollback interrupted with 100 installed: {r:?}"),
    )?;
    remove_deliberately(&c, false);
    boot(&c, "older then removed")?;
    stays_removed(&c, "older then removed")
}

/// Review round 3, finding 15: a removal is never blocked or undone by the update lock. With the
/// lock held (a live run), the recovery leaves the state alone; once free it cancels.
fn removal_under_lock_contention_stays_removed() -> Result<(), String> {
    let c = Case::new("removed-locked");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let o = ApplyOptions {
        faults: Faults::parse("crash-after:install").unwrap(),
        ..opts()
    };
    run::apply(&s, &o, &quiet);
    let held = thermo_service::update::fsutil::Lock::try_acquire(&c.layout().lock())
        .unwrap()
        .unwrap();
    remove_deliberately(&c, false);
    let out = Command::new(c.layout().recovery_runner())
        .args(["update", "_recover", "--simulate", "--prefix"])
        .arg(&c.prefix)
        .output()
        .map_err(|e| e.to_string())?;
    check(
        out.status.success() && c.installed().is_none() && c.pending(),
        "with the lock held: nothing done, nothing reinstalled",
    )?;
    drop(held);
    boot(&c, "after the lock")?;
    stays_removed(&c, "after the lock")
}

/// What the package's `prerm remove` does, best effort: a pending journal set aside, the marker
/// and the recovery units removed.
fn prerm_cleanup(c: &Case) {
    let l = c.layout();
    let _ = std::fs::rename(l.journal(), l.update_dir().join("journal.cancelled.json"));
    for f in [
        l.recovery_marker(),
        l.p("/etc/systemd/system/thermo-recover.service"),
        l.p("/etc/systemd/system/thermo-recover.timer"),
        l.p("/etc/systemd/system/timers.target.wants/thermo-recover.timer"),
    ] {
        let _ = std::fs::remove_file(f);
    }
}

/// Review round 3, finding 15 ("cover an active recovery"): a deliberate removal while an update
/// or its recovery runs — here during a health check — is cancelled by that same run. Before, the
/// run ended `rollback_incomplete` and wrote its pending journal back after the prerm had set it
/// aside: nothing armed, but a later reinstall was then "recovered" to the old build (seen on real
/// dpkg). Variants: during the update's health check (the prerm's cleanup lost), and during the
/// recovery's health check (the prerm's cleanup done meanwhile).
fn removal_during_a_running_transaction_is_cancelled() -> Result<(), String> {
    use std::time::{Duration, Instant};
    for during_recovery in [false, true] {
        let label = if during_recovery {
            "removed during the recovery's health check"
        } else {
            "removed during the update's health check"
        };
        let c = Case::new(if during_recovery {
            "removed-in-recovery"
        } else {
            "removed-in-update"
        });
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&pkg("0.18.0", 101));
        let s = c.settings();
        let l = c.layout();
        if during_recovery {
            let o = ApplyOptions {
                faults: Faults::parse("crash-after:install").unwrap(),
                ..opts()
            };
            run::apply(&s, &o, &quiet);
        }
        let (step, want) = if during_recovery {
            ("undo-install: dpkg-deb -x", 100)
        } else {
            ("install: dpkg-deb -x", 101)
        };
        let n0 = std::fs::read(l.log_file()).map(|b| b.len()).unwrap_or(0);
        let pid0 = std::fs::read(l.sim_service()).ok();
        // The run: the retained runner's entry point (boot/timer), or an ordinary update.
        let child = if during_recovery {
            Some(
                Command::new(l.recovery_runner())
                    .args(["update", "_recover", "--simulate", "--prefix"])
                    .arg(&c.prefix)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        let update = (!during_recovery).then(|| {
            let s = c.settings();
            std::thread::spawn(move || run::apply(&s, &opts(), &quiet))
        });
        // Wait until that run has installed `want` and started its daemon (its health check
        // runs at least 3 s), then remove the package.
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let log = std::fs::read(l.log_file()).unwrap_or_default();
            let new = String::from_utf8_lossy(log.get(n0..).unwrap_or_default()).to_string();
            let restarted = std::fs::read(l.sim_service())
                .ok()
                .is_some_and(|b| Some(&b) != pid0.as_ref());
            let up = thermo_linux::status::DaemonStatus::load(&l.status_file())
                .ok()
                .is_some_and(|st| {
                    st.build == want
                        && st
                            .age(thermo_core::clock::unix_now())
                            .is_some_and(|a| a < 2.0)
                });
            if new.contains(step) && restarted && up {
                break;
            }
            if Instant::now() > deadline {
                return Err(format!("{label}: the daemon of {want} never started"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        remove_deliberately(&c, false);
        if during_recovery {
            prerm_cleanup(&c);
        }
        if let Some(mut ch) = child {
            ch.wait().map_err(|e| e.to_string())?;
        }
        if let Some(u) = update {
            let r = u.join().map_err(|_| "update thread panicked")?;
            check(
                r.result == "cancelled",
                &format!("{label}: the update reports its cancellation: {r:?}"),
            )?;
        }
        stays_removed(&c, label)?;
        check(
            !l.journal().exists(),
            &format!("{label}: no journal written back after the removal"),
        )?;
        // Reinstalled by hand later (a newer build): nothing old is "recovered" over it.
        c.install_initial(&pkg("0.18.0", 101));
        let r = run::recover(&s, &quiet).map_err(|e| e.message)?;
        check(
            r.is_none() && c.installed() == Some(101),
            &format!("{label}: a later reinstall is left alone: {r:?}"),
        )?;
    }
    Ok(())
}

/// dpkg's frontend lock as apt takes it for a whole package operation (in the simulation root):
/// `None` if someone else still holds it after `wait`.
fn apt_lock(c: &Case, wait: std::time::Duration) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    let p = c.layout().p("/var/lib/dpkg/lock-frontend");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&p)
        .unwrap();
    let deadline = std::time::Instant::now() + wait;
    loop {
        let mut fl: libc::flock = unsafe { std::mem::zeroed() };
        fl.l_type = libc::F_WRLCK as _;
        fl.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &fl) } == 0 {
            return Some(f);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn log_len(c: &Case) -> usize {
    std::fs::read(c.layout().log_file())
        .map(|b| b.len())
        .unwrap_or(0)
}

fn log_since(c: &Case, n0: usize) -> String {
    let log = std::fs::read(c.layout().log_file()).unwrap_or_default();
    String::from_utf8_lossy(log.get(n0..).unwrap_or_default()).to_string()
}

fn wait_log(c: &Case, n0: usize, needle: &str, secs: u64) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while !log_since(c, n0).contains(needle) {
        if std::time::Instant::now() > deadline {
            return Err(format!("the run never logged {needle:?}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

/// The run as its own process (dpkg's lock is per process): an ordinary update through the
/// installed CLI, or the retained runner's recovery entry point.
fn spawn_run(c: &Case, recovery: bool) -> Result<std::process::Child, String> {
    let l = c.layout();
    let mut cmd = if recovery {
        let mut x = Command::new(l.recovery_runner());
        x.args(["update", "_recover"]);
        x
    } else {
        let mut x = Command::new(l.cli());
        x.args(["update", "--yes", "--timeout", "6"]);
        x
    };
    cmd.args(["--simulate", "--prefix"])
        .arg(&c.prefix)
        .stdout(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())
}

/// Review round 4, finding 16: a deliberate removal racing one of the updater's installs (forward
/// update and undo/recovery; remove and purge) never ends reinstalled. A test barrier holds the run
/// right before its "dpkg" — after its state check, where a real `dpkg -i` child can be preempted
/// before it takes dpkg's lock. Install first: the removal (apt) must find dpkg's frontend lock
/// taken, wait, then happen and stay. Removal first (holding the lock): the run waits for the
/// lock, then sees the removal and is cancelled without installing anything.
fn removal_racing_an_install_is_serialized() -> Result<(), String> {
    use std::time::Duration;
    for (install_first, recovery, purged) in [
        (true, false, false),
        (true, true, true),
        (false, false, true),
        (false, true, false),
    ] {
        let label = format!(
            "{} first, {}, {}",
            if install_first { "install" } else { "removal" },
            if recovery { "recovery" } else { "update" },
            if purged { "purge" } else { "remove" }
        );
        let c = Case::new(&format!(
            "race-{}{}{}",
            install_first as u8, recovery as u8, purged as u8
        ));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&pkg("0.18.0", 101));
        let l = c.layout();
        if recovery {
            let o = ApplyOptions {
                faults: Faults::parse("crash-after:install").unwrap(),
                ..opts()
            };
            run::apply(&c.settings(), &o, &quiet);
        }
        let n0 = log_len(&c);
        let hold = l.root.join(".thermo-sim-hold-dpkg");
        let mut child;
        if install_first {
            std::fs::write(&hold, "").unwrap();
            child = spawn_run(&c, recovery)?;
            wait_log(&c, n0, "dpkg held at the test barrier", 60)?;
            // apt starts the removal now.
            let lock = apt_lock(&c, Duration::ZERO);
            let waited = lock.is_none();
            if let Some(lock) = lock {
                remove_deliberately(&c, purged); // nothing stopped it: the gap of finding 16
                drop(lock);
            }
            let _ = std::fs::remove_file(&hold);
            if waited {
                let lock = apt_lock(&c, Duration::from_secs(60))
                    .ok_or(format!("{label}: dpkg's lock was never released"))?;
                remove_deliberately(&c, purged);
                drop(lock);
            }
            child.wait().map_err(|e| e.to_string())?;
            stays_removed(&c, &label)?;
            check(
                waited,
                &format!("{label}: the removal had to wait for the run's dpkg lock"),
            )?;
        } else {
            let lock = apt_lock(&c, Duration::ZERO).ok_or("dpkg lock busy")?;
            child = spawn_run(&c, recovery)?;
            let waited = wait_log(&c, n0, "waiting for dpkg's frontend lock", 30);
            remove_deliberately(&c, purged);
            drop(lock);
            child.wait().map_err(|e| e.to_string())?;
            waited.map_err(|e| format!("{label}: {e}"))?;
            check(
                !log_since(&c, n0).contains("dpkg-deb -x"),
                &format!("{label}: cancelled without installing anything"),
            )?;
        }
        stays_removed(&c, &label)?;
        check(
            !l.journal().exists(),
            &format!("{label}: no journal written back"),
        )?;
    }
    Ok(())
}

fn wait_phase(c: &Case, phase: &str, secs: u64) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        if thermo_service::update::txn::Journal::load(&c.layout().journal())
            .is_some_and(|j| j.phase.name() == phase)
        {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            return Err(format!("the run never reached phase {phase}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The administrator's own install is left exactly as it is: no journal written back, nothing
/// armed, and neither a later root status nor the recovery entry point "recovers" it.
fn admins_install_stays(c: &Case, label: &str, build: i64) -> Result<(), String> {
    let l = c.layout();
    check(
        c.installed() == Some(build),
        &format!(
            "{label}: the administrator's build {build} stays (installed: {:?})",
            c.installed()
        ),
    )?;
    check(
        !l.journal().exists(),
        &format!("{label}: no journal written back"),
    )?;
    check(
        !l.recovery_marker().exists() && !l.p("/etc/systemd/system/thermo-recover.timer").exists(),
        &format!("{label}: nothing armed"),
    )?;
    let r = run::recover(&c.settings(), &quiet).map_err(|e| e.message)?;
    check(
        r.is_none() && c.installed() == Some(build),
        &format!("{label}: a later status recovers nothing: {r:?}"),
    )?;
    let out = Command::new(l.recovery_runner())
        .args(["update", "_recover", "--simulate", "--prefix"])
        .arg(&c.prefix)
        .output()
        .map_err(|e| e.to_string())?;
    check(
        out.status.success() && c.installed() == Some(build),
        &format!("{label}: a later timer run changes nothing"),
    )
}

/// Review round 4, finding 17: a removal during a health check followed by a prompt reinstall by
/// the administrator — of another build, or of the very same build before the next poll — cancels
/// the run. It never rolls back over, commits on behalf of, or later "recovers" the
/// administrator's install. Variants: the update's health check with another build seen by a poll
/// (the reviewer's reproduction: before, rolled back to 100 over 102), the same build reinstalled
/// before the next poll (before: committed as this run's install), and the recovery's health check
/// with another build (before: a pending journal written back).
fn removal_and_reinstall_during_a_health_check_cancel_the_run() -> Result<(), String> {
    for (label, recovery, same_build) in [
        ("update, another build", false, false),
        ("update, the same build before the next poll", false, true),
        ("recovery, another build", true, false),
    ] {
        let c = Case::new(&format!(
            "reinstalled-{}{}",
            recovery as u8, same_build as u8
        ));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&Pkg {
            daemon: if recovery {
                Daemon::Healthy
            } else {
                Daemon::WrongBuild
            },
            ..pkg("0.18.0", 101)
        });
        let s = c.settings();
        let admins = if same_build {
            pkg("0.18.0", 101)
        } else {
            pkg("0.19.0", 102)
        };
        let mut child = None;
        let mut update = None;
        if recovery {
            let o = ApplyOptions {
                faults: Faults::parse("crash-after:install").unwrap(),
                ..opts()
            };
            run::apply(&s, &o, &quiet);
            child = Some(spawn_run(&c, true)?);
            wait_phase(&c, "undo_started", 60)?;
        } else {
            let s2 = c.settings();
            let o = ApplyOptions {
                timeout: 15,
                ..opts()
            };
            update = Some(std::thread::spawn(move || run::apply(&s2, &o, &quiet)));
            wait_phase(&c, "started", 60)?;
        }
        remove_deliberately(&c, false);
        prerm_cleanup(&c);
        if !same_build {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        c.install_initial(&admins);
        let result = if let Some(mut ch) = child {
            ch.wait().map_err(|e| e.to_string())?;
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(c.layout().last_run()).unwrap_or_default(),
            )
            .ok()
            .and_then(|v| v["result"].as_str().map(String::from))
            .unwrap_or_default()
        } else {
            let r = update
                .unwrap()
                .join()
                .map_err(|_| "update thread panicked")?;
            r.result
        };
        check(
            result == "cancelled",
            &format!("{label}: the run is cancelled (result {result})"),
        )?;
        admins_install_stays(&c, label, admins.build)?;
    }
    Ok(())
}

/// What a `dpkg -i` killed together with its run leaves behind: dpkg's record in an unfinished
/// `status`, and the updater's ownership record without the state after dpkg (dpkg never
/// returned). The simulation cannot kill its in-process "dpkg" half-way, so it writes exactly that.
fn killed_inside_dpkg(c: &Case, status: &str, version: &str, build: i64) {
    let l = c.layout();
    std::fs::write(
        l.sim_installed(),
        serde_json::to_vec(
            &serde_json::json!({"version": version, "build": build, "status": status}),
        )
        .unwrap(),
    )
    .unwrap();
    let mut o: serde_json::Value =
        serde_json::from_slice(&std::fs::read(l.ownership()).unwrap()).unwrap();
    o["after"] = serde_json::Value::Null;
    std::fs::write(l.ownership(), serde_json::to_vec(&o).unwrap()).unwrap();
}

/// Review round 3: partial dpkg states and a wrong installed version are the updater's own
/// unfinished work: recovery restores them.
fn partial_dpkg_states_are_restored() -> Result<(), String> {
    for status in ["iU", "iF", "iH"] {
        let c = Case::new(&format!("partial-{status}"));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        c.publish(&pkg("0.18.0", 101));
        let o = ApplyOptions {
            faults: Faults::parse("crash-after:install").unwrap(),
            ..opts()
        };
        run::apply(&c.settings(), &o, &quiet);
        killed_inside_dpkg(&c, status, "0.18.0", 101);
        boot(&c, status)?;
        check(
            c.installed() == Some(100),
            &format!("{status}: restored to 100"),
        )?;
        check(
            c.running_build() == Some(100),
            &format!("{status}: running 100"),
        )?;
    }
    Ok(())
}

/// Review round 3 (simplification): rollback and downgrade are a plain `dpkg -i` of the retained
/// package and the package is never removed. A target that ships a `preinst` (which could refuse a
/// downgrade; Thermo's packages ship none) is refused inside the journaled transaction before dpkg
/// is touched.
fn rollback_target_with_a_preinst_is_refused() -> Result<(), String> {
    let c = Case::new("preinst");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&Pkg {
        preinst: true,
        ..pkg("0.17.1", 100)
    });
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "installed" && c.installed() == Some(101),
        &format!("101: {r:?}"),
    )?;
    let log_before = std::fs::read_to_string(c.layout().log_file())
        .unwrap_or_default()
        .len();
    let r = run::rollback(&s, None, &opts(), &quiet);
    check(
        r.result == "aborted" && r.exit_code == 1 && r.message.contains("preinst"),
        &format!("refused, journaled: {r:?}"),
    )?;
    let log = std::fs::read_to_string(c.layout().log_file()).unwrap_or_default();
    check(
        !log[log_before..].contains("dpkg-deb -x") && !log[log_before..].contains("uninstall"),
        "dpkg was not touched for the refused target, and nothing was removed",
    )?;
    check(
        c.installed() == Some(101) && c.running_build() == Some(101),
        "101 stays",
    )?;
    check(!c.pending(), "the journal is terminal")?;
    check(
        !c.layout().recovery_marker().exists(),
        "no recovery left armed",
    )?;
    Ok(())
}

/// Review round 1, finding 3: the terminal journal is durable before the policy is written. A
/// crash in between (failed-health undo, manual rollback) or a failed policy write must not lose
/// the quarantine: the next run repairs the policy before it evaluates an offer.
fn terminal_journal_keeps_its_quarantine() -> Result<(), String> {
    // (a) failed health check, crash before the policy.
    let c = Case::new("policy-undo");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&Pkg {
        daemon: Daemon::WrongBuild,
        ..pkg("0.18.0", 101)
    });
    let s = c.settings();
    let o = ApplyOptions {
        crash_before_policy: true,
        ..opts()
    };
    let r = run::apply(&s, &o, &quiet);
    check(
        r.message.contains("simulated crash"),
        &format!("crash injected: {r:?}"),
    )?;
    check(c.installed() == Some(100), "100 restored before the crash")?;
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.status == "quarantined",
        &format!("101 quarantined after the crash: {}", k.status),
    )?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "nothing_to_do" && c.installed() == Some(100),
        &format!("not retried: {r:?}"),
    )?;
    c.stop();
    // (b) manual rollback, crash before the policy.
    let c = Case::new("policy-rollback");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    let r = run::apply(&s, &opts(), &quiet);
    check(r.result == "installed", &format!("101 installed: {r:?}"))?;
    let o = ApplyOptions {
        crash_before_policy: true,
        ..opts()
    };
    run::rollback(&s, None, &o, &quiet);
    check(c.installed() == Some(100), "rolled back to 100")?;
    let k = run::check(&s, false, true).map_err(|e| e.message)?;
    check(
        k.status == "quarantined",
        &format!("101 quarantined after a manual rollback: {}", k.status),
    )?;
    c.stop();
    // (c) the policy write fails; the next run repairs it before evaluating the offer.
    let c = Case::new("policy-write");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&Pkg {
        daemon: Daemon::WrongBuild,
        ..pkg("0.18.0", 101)
    });
    let s = c.settings();
    let o = ApplyOptions {
        fail_policy_write: true,
        ..opts()
    };
    let r = run::apply(&s, &o, &quiet);
    check(
        r.exit_code == 13 && !c.policy().is_quarantined(101),
        &format!("policy not written: {r:?}"),
    )?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "nothing_to_do" && c.installed() == Some(100) && c.policy().is_quarantined(101),
        &format!("repaired before the offer was evaluated: {r:?}"),
    )?;
    c.stop();
    Ok(())
}

/// Review round 1, finding 1: a damaged retained package of the installed build is replaced by
/// the feed's verified copy (not kept because its metadata matches), so a failed update can still
/// roll back to it.
fn damaged_rollback_cache_is_repaired() -> Result<(), String> {
    let c = Case::new("cache");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let s = c.settings();
    // Fill the store (seed 100, download 101) without installing: crash after the journal.
    let o = ApplyOptions {
        faults: Faults::parse("crash-after:journal").unwrap(),
        ..opts()
    };
    run::apply(&s, &o, &quiet);
    run::recover(&s, &quiet).map_err(|e| e.message)?;
    check(
        c.installed() == Some(100),
        "still 100 after the aborted run",
    )?;
    let kept = c
        .layout()
        .store()
        .join("100")
        .join(linux_feed::deb_name("0.17.1", 100));
    check(kept.is_file(), "100 is in the store")?;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&kept)
        .unwrap();
    std::io::Write::write_all(&mut f, b"damage").unwrap();
    drop(f);
    c.publish(&Pkg {
        daemon: Daemon::WrongBuild,
        ..pkg("0.19.0", 102)
    });
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.result == "rolled_back" && r.exit_code == 13,
        &format!("the unhealthy 102 is rolled back to a repaired 100: {r:?}"),
    )?;
    check(c.installed() == Some(100), "100 installed again")?;
    let (sha, _) = thermo_core::update::sha256_file(&kept).unwrap();
    let feed_copy = c
        .feed
        .join("releases/100")
        .join(linux_feed::deb_name("0.17.1", 100));
    let (want, _) = thermo_core::update::sha256_file(&feed_copy).unwrap();
    check(
        sha == want,
        "the store holds the feed's verified bytes, not the damaged ones",
    )?;
    c.stop();
    Ok(())
}

/// Review round 1, finding 4: an update.conf the daemon cannot read, or cannot parse, refuses
/// remote updates (fail closed); the root unattended entry point honours `remote-updates = no`
/// itself; a manual apply stays available.
fn remote_opt_out_fails_closed() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let c = Case::new("optout");
    c.install_initial(&pkg("0.17.1", 100));
    c.publish(&pkg("0.17.1", 100));
    c.publish(&pkg("0.18.0", 101));
    let conf = c.layout().config_file();
    std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
    let req = c.layout().update_request();
    let bad: Vec<(&str, Vec<u8>, u32)> = vec![
        ("unreadable", b"remote-updates = no\n".to_vec(), 0o000),
        ("oversized", vec![b'#'; 70 * 1024], 0o644),
        (
            "invalid UTF-8",
            b"remote-updates = no\n\xff\xfe\n".to_vec(),
            0o644,
        ),
        ("invalid value", b"remote-updates = maybe\n".to_vec(), 0o644),
    ];
    for (what, bytes, mode) in bad {
        let _ = std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o644));
        std::fs::write(&conf, &bytes).unwrap();
        std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(mode)).unwrap();
        let _ = std::fs::remove_file(&req);
        let r = run::remote(&c.settings(), "test");
        check(
            r.state != "started" && !req.exists(),
            &format!("{what} update.conf must refuse remote updates: {r:?}"),
        )?;
    }
    std::fs::set_permissions(&conf, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&conf, "remote-updates = no\n").unwrap();
    let o = ApplyOptions {
        unattended: true,
        ..opts()
    };
    let r = run::apply(&c.settings(), &o, &quiet);
    check(
        c.installed() == Some(100) && r.exit_code == 0,
        &format!("the unattended entry point honours remote-updates = no: {r:?}"),
    )?;
    let r = run::apply(&c.settings(), &opts(), &quiet);
    check(
        r.result == "installed" && c.installed() == Some(101),
        &format!("a manual apply still installs: {r:?}"),
    )?;
    c.stop();
    Ok(())
}

/// A crash after each step, then the recovery (`thermo update status` as root): the installed
/// build is one that passed its health check, the journal is finished, and the daemon runs it.
fn crash_recovery() -> Result<(), String> {
    for point in [
        "journal",
        "stop-apps",
        "install",
        "start",
        "health",
        "commit",
        "undo-install",
        "undo-start",
    ] {
        let c = Case::new(&format!("crash-{point}"));
        c.install_initial(&pkg("0.17.1", 100));
        c.publish(&pkg("0.17.1", 100));
        let undo = point.starts_with("undo-");
        c.publish(&Pkg {
            daemon: if undo {
                Daemon::WrongBuild
            } else {
                Daemon::Healthy
            },
            ..pkg("0.18.0", 101)
        });
        let s = c.settings();
        let o = ApplyOptions {
            faults: Faults::parse(&format!("crash-after:{point}")).unwrap(),
            ..opts()
        };
        let r = run::apply(&s, &o, &quiet);
        check(
            r.message.contains("simulated crash"),
            &format!("{point}: crash injected: {r:?}"),
        )?;
        let rec = run::recover(&s, &quiet).map_err(|e| e.message)?;
        let want = if point == "commit" || (point == "health" && !undo) {
            101
        } else {
            100
        };
        let got = c.installed();
        // After a crash past the health check of a healthy build, recovery may finish the commit
        // (101) or — before the commit record — undo it (100); both are coherent. Undo cases
        // always end on 100.
        let ok = match point {
            "health" => got == Some(100) || got == Some(101),
            _ => got == Some(want),
        };
        check(
            ok,
            &format!("{point}: installed {got:?} after recovery {rec:?}"),
        )?;
        check(
            !c.pending(),
            &format!("{point}: journal finished after recovery"),
        )?;
        check(
            c.running_build() == got,
            &format!("{point}: daemon runs the installed build"),
        )?;
        c.stop();
        let _ = std::fs::remove_dir_all(&c.dir);
    }
    Ok(())
}

fn simulation_root_rules() -> Result<(), String> {
    let d = std::env::temp_dir().join(format!("thermo-linux-sim-{}-nomarker", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    check(
        thermo_linux::layout::simulation_root(d.to_str().unwrap()).is_err(),
        "no marker → refused",
    )?;
    check(
        thermo_linux::layout::simulation_root("/var/lib").is_err(),
        "system dir → refused",
    )?;
    let _ = std::fs::remove_dir_all(&d);
    Ok(())
}

fn not_root_needs_sudo() -> Result<(), String> {
    if run::is_root() {
        return Ok(()); // only meaningful as a normal user
    }
    let s = Settings::load(Layout::system(), Some("file:///nonexistent/linux/"))?;
    let r = run::apply(&s, &opts(), &quiet);
    check(
        r.exit_code == 11 || r.exit_code == 15,
        &format!("a real apply as a normal user changes nothing (11, or 15 without keys): {r:?}"),
    )
}

fn main() {
    let filter: Option<String> = std::env::args().nth(1);
    let cases: &[(&str, CaseFn)] = &[
        (
            "happy path, check codes, manual rollback, roll forward",
            happy_path,
        ),
        (
            "health failure: wrong build reported → rolled back, quarantined",
            wrong_build,
        ),
        (
            "health failure: daemon crashes on start → rolled back",
            crash_on_start,
        ),
        (
            "health failure: installed keys differ from the manifest",
            keys_mismatch,
        ),
        (
            "refused before any change: signature, hash, cap, control, product, feed, keys",
            refused_before_any_change,
        ),
        ("stale (replayed) feed refused", stale_feed),
        (
            "no rollback package: refused, --allow-no-rollback installs",
            no_rollback_package,
        ),
        ("update lock held → busy (5)", busy_lock),
        (
            "remote request: upToDate, started + trigger file, disabled",
            remote_request,
        ),
        (
            "orphan recovery marker cleared; corrupt journal keeps it",
            orphan_recovery_marker_is_cleared,
        ),
        (
            "recovery does not need a valid feed (default or update.conf)",
            recovery_does_not_need_a_valid_feed,
        ),
        (
            "deliberate removal with a pending update stays removed (rc and purged)",
            deliberate_removal_with_a_pending_update_stays_removed,
        ),
        (
            "rollback to an older package, then removal: stays removed",
            rollback_to_older_then_removal_stays_removed,
        ),
        (
            "removal under update-lock contention stays removed",
            removal_under_lock_contention_stays_removed,
        ),
        (
            "removal while an update or its recovery runs is cancelled by that run",
            removal_during_a_running_transaction_is_cancelled,
        ),
        (
            "removal racing an install: serialized by dpkg's frontend lock, never reinstalled",
            removal_racing_an_install_is_serialized,
        ),
        (
            "removal and a prompt reinstall during a health check cancel the run",
            removal_and_reinstall_during_a_health_check_cancel_the_run,
        ),
        (
            "partial dpkg states (iU, iF, iH) are restored",
            partial_dpkg_states_are_restored,
        ),
        (
            "rollback target with a preinst is refused, journaled, dpkg untouched",
            rollback_target_with_a_preinst_is_refused,
        ),
        (
            "interrupted update recovered by the boot/failure entry point, not a manual call",
            interrupted_update_recovers_without_a_manual_call,
        ),
        (
            "terminal journal keeps its quarantine (crash or failed policy write)",
            terminal_journal_keeps_its_quarantine,
        ),
        (
            "damaged rollback cache is repaired before an update",
            damaged_rollback_cache_is_repaired,
        ),
        (
            "remote opt-out fails closed (unreadable/invalid conf), unattended honours it",
            remote_opt_out_fails_closed,
        ),
        ("crash after every step, then recovery", crash_recovery),
        ("simulation root rules", simulation_root_rules),
        (
            "real apply as a normal user changes nothing",
            not_root_needs_sudo,
        ),
    ];
    let (mut pass, mut fail) = (0, 0);
    for (name, f) in cases {
        if filter.as_deref().is_some_and(|x| !name.contains(x)) {
            continue;
        }
        let t = std::time::Instant::now();
        match f() {
            Ok(()) => {
                pass += 1;
                println!("ok    {name} ({:.1} s)", t.elapsed().as_secs_f64());
            }
            Err(e) => {
                fail += 1;
                println!("FAIL  {name}: {e}");
            }
        }
    }
    println!("\n{pass} passed, {fail} failed");
    std::process::exit(if fail == 0 { 0 } else { 1 });
}

//! The Windows update simulation (Docs/UPDATES.md, "Windows: testing without touching the
//! installation"); run by `Tools/test-update-sim-windows.ps1`:
//!
//! ```text
//! cargo run -p thermo-service --example update-sim -- --bin <dir with thermo.exe + thermo-service.exe> --work <dir> [-k <substring>]
//! ```
//!
//! Every case works in its own **simulation root** under `--work` (marked with
//! `.thermo-simulation-root`): a simulated product in `<root>\ProgramFiles\Thermo`, a simulated
//! service (`thermo-service --console --update-sim-root <root>`, on its own pipe), the SYSTEM store
//! in `<root>\ProgramData`, the user cache in `<root>\User`, a `file://` feed in `<root>\feed`
//! signed with throwaway Ed25519 keys. It never touches `%ProgramFiles%\Thermo`, the
//! `ThermoCollector` service, Windows Installer or the network, and only ever stops processes it
//! started (pid + creation time + image path).

#[cfg(not(windows))]
fn main() {
    eprintln!("update-sim: Windows only (it drives the simulation service over a named pipe)");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(sim::main());
}

#[cfg(windows)]
mod sim {
    use ring::signature::Ed25519KeyPair;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use thermo_core::update::{key_string, seal, sha256_hex, signing_key, windows_feed};
    use thermo_service::update::client::{self, Settings};
    use thermo_service::update::effects;
    use thermo_service::update::fetch::file_url;
    use thermo_service::update::layout::{Layout, SIMULATION_MARKER};
    use thermo_service::update::proto::{Purpose, StatusInfo, UpdateRequest, UpdateResponse};
    use thermo_service::update::sim::{Behaviour, SimPackage};
    use thermo_wire::updates::InstalledVersion;

    type R = Result<(), String>;
    type Case = (String, Box<dyn Fn(&Env) -> R>);
    const PROGRAM_FILES_SDDL: &str =
        "O:BAG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

    macro_rules! ensure {
        ($c:expr, $($m:tt)+) => { if !$c { return Err(format!($($m)+)); } };
    }

    pub struct Env {
        work: PathBuf,
        bin: PathBuf,
        key: Ed25519KeyPair,
        other: Ed25519KeyPair,
        filter: Option<String>,
    }

    impl Env {
        fn pubkey(&self) -> String {
            key_string(&self.key)
        }
    }

    struct Root {
        root: PathBuf,
        layout: Layout,
        feed: PathBuf,
        feed_url: String,
    }

    impl Drop for Root {
        fn drop(&mut self) {
            teardown(&self.root);
        }
    }

    // ------------------------------------------------------------------ fixtures

    fn v(b: i64) -> InstalledVersion {
        InstalledVersion {
            version: format!("0.{}.0", b - 180),
            build: b,
        }
    }

    fn pkg(env: &Env, b: i64, behaviour: Behaviour) -> SimPackage {
        SimPackage {
            version: v(b).version,
            build: b,
            keys: vec![env.pubkey()],
            behaviour,
        }
    }

    fn ok() -> Behaviour {
        Behaviour {
            service_starts: true,
            ..Default::default()
        }
    }

    fn unhealthy() -> Behaviour {
        Behaviour {
            service_starts: false,
            ..Default::default()
        }
    }

    /// Stops what a simulation root runs: waits for its runner, stops its service, then every
    /// process whose image lies inside that root (simulated apps, services, runner copies) — each
    /// checked again by pid and image path before it is terminated.
    fn teardown(root: &Path) {
        let l = Layout::simulation(root);
        let end = Instant::now() + Duration::from_secs(60);
        while thermo_service::update::fsutil::Lock::held(&l.lock()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = effects::sim_service_stop(&l);
        for (pid, image) in sim_processes(root) {
            let _ = effects::terminate_verified(pid, None, &image);
        }
    }

    /// Processes whose executable lies inside `root`.
    fn sim_processes(root: &Path) -> Vec<(u32, PathBuf)> {
        let prefix = format!("{}\\", root.display());
        let ps = format!(
            "Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and $_.ExecutablePath.StartsWith('{}', [StringComparison]::OrdinalIgnoreCase) }} | ForEach-Object {{ \"$($_.ProcessId)|$($_.ExecutablePath)\" }}",
            prefix.replace('\'', "''")
        );
        let Ok(o) = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .output()
        else {
            return vec![];
        };
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| {
                let (pid, path) = l.trim().split_once('|')?;
                let path = PathBuf::from(path);
                path.starts_with(root).then_some((pid.parse().ok()?, path))
            })
            .collect()
    }

    fn new_root(env: &Env, name: &str) -> Result<Root, String> {
        let slug: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .take(40)
            .collect();
        let root = env.work.join(slug);
        if root.exists() {
            teardown(&root);
            std::fs::remove_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        }
        // Like %ProgramFiles%\Thermo: SYSTEM and Administrators write, Users read and execute
        // (the service refuses keys anyone else may write).
        let pf = root.join("ProgramFiles").join("Thermo");
        std::fs::create_dir_all(&pf).map_err(|e| e.to_string())?;
        drop(thermo_service::update::acl::secure_dir(
            &pf,
            PROGRAM_FILES_SDDL,
        )?);
        std::fs::create_dir_all(pf.join("bin")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(root.join("User")).map_err(|e| e.to_string())?;
        std::fs::write(root.join(SIMULATION_MARKER), b"").map_err(|e| e.to_string())?;
        let root = std::fs::canonicalize(&root).map_err(|e| e.to_string())?;
        let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
        let pf = root.join("ProgramFiles").join("Thermo");
        std::fs::copy(
            env.bin.join("thermo-service.exe"),
            pf.join("thermo-service.exe"),
        )
        .map_err(|e| format!("copy service: {e}"))?;
        std::fs::copy(
            env.bin.join("thermo.exe"),
            pf.join("bin").join("thermo.exe"),
        )
        .map_err(|e| format!("copy cli: {e}"))?;
        // What a simulated package installs (and a simulated uninstall removes).
        let payload = root.join("payload");
        std::fs::create_dir_all(&payload).map_err(|e| e.to_string())?;
        for exe in ["thermo-service.exe", "thermo.exe"] {
            std::fs::copy(env.bin.join(exe), payload.join(exe))
                .map_err(|e| format!("payload: {e}"))?;
        }
        let feed = root.join("feed");
        std::fs::create_dir_all(&feed).map_err(|e| e.to_string())?;
        let feed_url = file_url(&feed) + "/";
        Ok(Root {
            layout: Layout::simulation(&root),
            root,
            feed,
            feed_url,
        })
    }

    /// Installs `p` as the simulated product (the manual first install) and starts the service.
    fn base(r: &Root, p: &SimPackage) -> R {
        thermo_service::update::sim::write_product(&r.layout, p).map_err(|e| e.to_string())?;
        effects::sim_service_start(&r.layout)?;
        wait_service(r, p.build)
    }

    fn wait_service(r: &Root, build: i64) -> R {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match effects::pipe_status(&r.layout.pipe) {
                Ok(s) if s.service_build == build => return Ok(()),
                Ok(s) if Instant::now() > end => {
                    return Err(format!("service reports {}", s.service_build))
                }
                Err(e) if Instant::now() > end => {
                    return Err(format!("simulated service not up: {e}"))
                }
                _ => std::thread::sleep(Duration::from_millis(200)),
            }
        }
    }

    #[derive(Default)]
    struct Pub<'a> {
        entry: bool,
        other_key: bool,
        mutate: Option<&'a dyn Fn(&mut Value)>,
        envelope: Option<&'a dyn Fn(&mut Value)>,
        pad: usize,
        extra: usize,
    }

    /// Publishes `p` into the feed: `releases/<b>/<msi>` + `releases/<b>/stable.json`, and the entry
    /// point when `o.entry`.
    fn publish(env: &Env, r: &Root, p: &SimPackage, o: Pub) -> Result<Vec<u8>, String> {
        let bytes = p.bytes(o.pad.max(64));
        let name = windows_feed::msi_name(&p.version, p.build);
        let mut m = json!({
            "schema": 2, "product": windows_feed::PRODUCT, "platform": windows_feed::PLATFORM, "channel": "stable",
            "version": p.version, "build": p.build, "minimumOS": "10.0.19041",
            "url": format!("releases/{}/{name}", p.build), "sha256": sha256_hex(&bytes), "size": bytes.len(),
            "keys": [env.pubkey()], "source": {"revision": "a".repeat(40), "dirty": false},
            "notes": format!("### Simulated\n- build {}", p.build), "publishedAt": "2026-11-11T12:00:00Z"
        });
        if let Some(f) = o.mutate {
            f(&mut m);
        }
        let mbytes = serde_json::to_vec_pretty(&m).unwrap();
        let key = if o.other_key { &env.other } else { &env.key };
        let mut envelope = seal(&mbytes, &[key]);
        if let Some(f) = o.envelope {
            let mut e: Value = serde_json::from_slice(&envelope).unwrap();
            f(&mut e);
            envelope = serde_json::to_vec_pretty(&e).unwrap();
        }
        let dir = r.feed.join("releases").join(p.build.to_string());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut file = bytes.clone();
        file.extend(std::iter::repeat_n(b'#', o.extra));
        std::fs::write(dir.join(&name), &file).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("stable.json"), &envelope).map_err(|e| e.to_string())?;
        if o.entry {
            std::fs::write(r.feed.join("stable.json"), &envelope).map_err(|e| e.to_string())?;
        }
        Ok(envelope)
    }

    fn entry(env: &Env, r: &Root, p: &SimPackage) -> R {
        publish(
            env,
            r,
            p,
            Pub {
                entry: true,
                ..Default::default()
            },
        )
        .map(|_| ())
    }

    fn release(env: &Env, r: &Root, p: &SimPackage) -> R {
        publish(env, r, p, Pub::default()).map(|_| ())
    }

    struct Out {
        code: i32,
        out: String,
        err: String,
    }

    impl Out {
        fn json(&self) -> Value {
            serde_json::from_str(self.out.trim()).unwrap_or(Value::Null)
        }
    }

    /// `thermo <args> --simulate --prefix <root>` (+ `--feed` for check/apply).
    fn thermo(env: &Env, r: &Root, args: &[&str]) -> Out {
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let wants_feed = a.len() == 1
            || matches!(a.get(1).map(String::as_str), Some("check" | "apply"))
            || a.get(1).is_some_and(|x| x.starts_with("--"));
        a.extend([
            "--simulate".into(),
            "--prefix".into(),
            r.root.display().to_string(),
        ]);
        if wants_feed && a[0] == "update" && !args.contains(&"--feed") {
            a.extend(["--feed".into(), r.feed_url.clone()]);
        }
        let o = Command::new(env.bin.join("thermo.exe"))
            .args(&a)
            .env("THERMO_CONFIG_ROOT", r.root.join("User").join("config"))
            .output()
            .expect("run thermo");
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&o.stdout).into(),
            err: String::from_utf8_lossy(&o.stderr).into(),
        }
    }

    fn expect(o: &Out, code: i32, what: &str) -> R {
        ensure!(
            o.code == code,
            "{what}: exit {} (expected {code})\nstdout: {}\nstderr: {}",
            o.code,
            o.out.trim(),
            o.err.trim()
        );
        Ok(())
    }

    fn status(r: &Root) -> Result<StatusInfo, String> {
        effects::pipe_status(&r.layout.pipe)
    }

    /// One build installed, the service running and reporting it, nothing pending or running.
    fn consistent(r: &Root, build: i64) -> R {
        let inst = thermo_service::update::sim::installed(&r.layout);
        ensure!(
            inst.as_ref().map(|v| v.build) == Some(build),
            "installed {:?}, expected build {build}",
            inst
        );
        ensure!(
            effects::sim_service_running(&r.layout).is_some(),
            "the simulated service is not running"
        );
        wait_service(r, build)?;
        let st = status(r)?;
        ensure!(
            !st.pending,
            "a transaction is still pending: {:?}",
            st.journal
        );
        ensure!(!st.busy, "the update lock is still held");
        ensure!(
            st.store.iter().any(|p| p.build == build && p.active)
                || st.store.is_empty()
                || !st.store.iter().any(|p| p.active),
            "store active is not {build}: {:?}",
            st.store
        );
        Ok(())
    }

    fn wait_for<F: FnMut() -> bool>(what: &str, secs: u64, mut f: F) -> R {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if f() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err(format!("timed out waiting for {what}"))
    }

    /// Waits until no runner holds the lock for 2 s in a row (a crashed or finished runner; the
    /// service may start its own recovery right after a crash). Uses the lock file itself, so it
    /// also works while no service runs.
    fn runner_gone(r: &Root) -> R {
        std::thread::sleep(Duration::from_millis(500));
        let mut free_since: Option<Instant> = None;
        wait_for("the runner to exit", 180, || {
            if thermo_service::update::fsutil::Lock::held(&r.layout.lock()) {
                free_since = None;
                false
            } else {
                free_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2)
            }
        })
    }

    fn start_app(r: &Root, window: bool) -> Result<u32, String> {
        if window {
            std::fs::write(r.root.join("User").join("window-open"), b"")
                .map_err(|e| e.to_string())?;
        }
        let exe = r.layout.install_dir.join("bin").join("thermo.exe");
        let child = Command::new(&exe)
            .args(["update", "_sim-app", "--simulate", "--prefix"])
            .arg(&r.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        std::mem::forget(child);
        wait_for("the simulated app to start", 20, || {
            app_log(r).contains(&format!("start pid={pid}"))
        })?;
        std::thread::sleep(Duration::from_millis(1500)); // connected and registered
        Ok(pid)
    }

    fn app_log(r: &Root) -> String {
        std::fs::read_to_string(r.root.join("apps").join("started.log")).unwrap_or_default()
    }

    fn log(r: &Root) -> String {
        std::fs::read_to_string(r.layout.log_file()).unwrap_or_default()
    }

    fn quarantined(r: &Root, b: i64) -> Result<bool, String> {
        Ok(status(r)?.policy.is_quarantined(b))
    }

    /// A hostile user-side client: talks to the pipe directly.
    fn raw(r: &Root) -> Result<thermo_service::win::client::CollectorClient, String> {
        thermo_service::win::client::CollectorClient::connect(Some(&r.layout.pipe), "hostile", 5000)
            .map(|(c, _)| c)
    }

    fn send(c: &mut thermo_service::win::client::CollectorClient, req: UpdateRequest) -> R {
        c.send(&thermo_service::protocol::ClientMessage::Update {
            request: Box::new(req),
        })
        .map_err(|e| e.to_string())
    }

    fn reply(
        c: &mut thermo_service::win::client::CollectorClient,
    ) -> Result<UpdateResponse, String> {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            match c.recv(500) {
                Ok(Some(thermo_service::protocol::ServerMessage::Update { reply })) => {
                    return Ok(*reply)
                }
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Err("no reply".into())
    }

    // ------------------------------------------------------------------ cases

    fn c_check(env: &Env) -> R {
        let r = new_root(env, "check")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let o = thermo(env, &r, &["update", "check", "--json"]);
        expect(&o, 10, "check")?;
        let j = o.json();
        ensure!(
            j["status"] == "available"
                && j["available"]["build"] == 201
                && j["installed"]["build"] == 200,
            "{j}"
        );
        ensure!(j["rollback_package"] == false, "nothing seeded yet: {j}");
        expect(&thermo(env, &r, &["update", "check"]), 10, "check (text)")?;
        // Unconfigured: no feed.
        let o = thermo(env, &r, &["update", "status", "--json"]);
        expect(&o, 0, "status")?;
        ensure!(o.json()["trusted_keys"] == 1, "{}", o.out);
        Ok(())
    }

    fn c_happy(env: &Env) -> R {
        let r = new_root(env, "happy path")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let app = start_app(&r, true)?;
        let o = thermo(env, &r, &["update", "--json"]);
        expect(&o, 0, "update")?;
        let j = o.json();
        ensure!(j["result"] == "installed" && j["to"] == 201, "{j}");
        let run = j["runId"].as_str().unwrap_or_default().to_string();
        consistent(&r, 201)?;
        let st = status(&r)?;
        let kept: Vec<(i64, bool)> = st.store.iter().map(|p| (p.build, p.active)).collect();
        ensure!(kept == vec![(201, true), (200, false)], "store {kept:?}");
        ensure!(st.policy.highest_seen_build == 201, "{:?}", st.policy);
        let al = app_log(&r);
        ensure!(
            al.contains(&format!("quit pid={app} run={run}")),
            "the app was not asked to quit: {al}"
        );
        ensure!(
            al.contains(&format!("after_update={run} reopened={run}")),
            "the app was not restarted with its window: {al}"
        );
        // Idempotent: nothing more to do.
        let o = thermo(env, &r, &["update", "check", "--json"]);
        expect(&o, 0, "check after")?;
        ensure!(o.json()["status"] == "up-to-date", "{}", o.out);
        let o = thermo(env, &r, &["update", "--json"]);
        expect(&o, 0, "update again")?;
        ensure!(o.json()["result"] == "nothing_to_do", "{}", o.out);
        consistent(&r, 201)
    }

    fn c_verification(env: &Env) -> R {
        let r = new_root(env, "verification")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        let p = pkg(env, 201, ok());
        let product = |m: &mut Value| m["product"] = json!("cz.sgdovin.Thermo");
        let platform = |m: &mut Value| m["platform"] = json!("macos-arm64");
        let mac = |m: &mut Value| {
            m["product"] = json!("cz.sgdovin.Thermo");
            m.as_object_mut().unwrap().remove("platform");
            m["helpers"] = json!({"traceSha256": "c".repeat(64), "agentSha256": "d".repeat(64)});
            m["url"] = json!("releases/201/Thermo-0.21.0-201.zip");
        };
        let tamper = |e: &mut Value| {
            let mut b = thermo_wire::util::base64_decode(e["manifest"].as_str().unwrap()).unwrap();
            let s = String::from_utf8(b.clone())
                .unwrap()
                .replace("build 201", "build 2O1");
            b = s.into_bytes();
            e["manifest"] = json!(thermo_wire::util::base64_encode(&b));
        };
        let huge = |e: &mut Value| e["junk"] = json!("x".repeat(130 * 1024));
        let five = |e: &mut Value| {
            let s = e["signatures"][0].clone();
            e["signatures"] = json!([s.clone(), s.clone(), s.clone(), s.clone(), s]);
        };
        let prerelease = |m: &mut Value| m["version"] = json!("0.21.0-beta.1");
        let dirty = |m: &mut Value| m["source"]["dirty"] = json!(true);
        let cases: Vec<(&str, Pub)> = vec![
            (
                "signed by an untrusted key",
                Pub {
                    entry: true,
                    other_key: true,
                    ..Default::default()
                },
            ),
            (
                "manifest bytes changed after signing",
                Pub {
                    entry: true,
                    envelope: Some(&tamper),
                    ..Default::default()
                },
            ),
            (
                "wrong product",
                Pub {
                    entry: true,
                    mutate: Some(&product),
                    ..Default::default()
                },
            ),
            (
                "wrong platform",
                Pub {
                    entry: true,
                    mutate: Some(&platform),
                    ..Default::default()
                },
            ),
            (
                "a Mac manifest",
                Pub {
                    entry: true,
                    mutate: Some(&mac),
                    ..Default::default()
                },
            ),
            (
                "envelope over 128 KiB",
                Pub {
                    entry: true,
                    envelope: Some(&huge),
                    ..Default::default()
                },
            ),
            (
                "five signatures",
                Pub {
                    entry: true,
                    envelope: Some(&five),
                    ..Default::default()
                },
            ),
            (
                "a prerelease",
                Pub {
                    entry: true,
                    mutate: Some(&prerelease),
                    ..Default::default()
                },
            ),
            (
                "a dirty build",
                Pub {
                    entry: true,
                    mutate: Some(&dirty),
                    ..Default::default()
                },
            ),
        ];
        for (what, o) in cases {
            publish(env, &r, &p, o)?;
            expect(
                &thermo(env, &r, &["update", "check"]),
                12,
                &format!("check: {what}"),
            )?;
            expect(
                &thermo(env, &r, &["update", "--yes"]),
                12,
                &format!("update: {what}"),
            )?;
            consistent(&r, 200)?;
            ensure!(
                !status(&r)?.store.iter().any(|s| s.build == 201),
                "{what}: 201 was stored"
            );
        }
        Ok(())
    }

    fn c_stale(env: &Env) -> R {
        let r = new_root(env, "stale feed")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 202, ok()))?;
        expect(&thermo(env, &r, &["update", "check"]), 10, "check 202")?;
        // The feed goes back to 201 (replayed / withheld release).
        entry(env, &r, &pkg(env, 201, ok()))?;
        let o = thermo(env, &r, &["update", "check", "--json"]);
        expect(&o, 12, "check replayed 201")?;
        ensure!(
            o.json()["status"].is_null() || o.out.contains("stale-feed") || o.err.contains("stale"),
            "{} {}",
            o.out,
            o.err
        );
        expect(&thermo(env, &r, &["update"]), 12, "update replayed 201")?;
        consistent(&r, 200)?;
        // An older build than installed: never installed, not an error.
        entry(env, &r, &pkg(env, 199, ok()))?;
        let o = thermo(env, &r, &["update", "check", "--json"]);
        ensure!(
            o.code == 12 || o.json()["status"] == "downgrade-refused",
            "199: {} {}",
            o.out,
            o.err
        );
        consistent(&r, 200)
    }

    fn c_mismatch(env: &Env) -> R {
        let r = new_root(env, "size and hash mismatch")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        let p = pkg(env, 201, ok());
        let size = |m: &mut Value| m["size"] = json!(m["size"].as_i64().unwrap() + 1);
        let hash = |m: &mut Value| m["sha256"] = json!("0".repeat(64));
        for (what, f) in [("size", &size as &dyn Fn(&mut Value)), ("SHA-256", &hash)] {
            publish(
                env,
                &r,
                &p,
                Pub {
                    entry: true,
                    mutate: Some(f),
                    ..Default::default()
                },
            )?;
            expect(
                &thermo(env, &r, &["update"]),
                12,
                &format!("{what} mismatch"),
            )?;
            consistent(&r, 200)?;
        }
        // A hostile client streams other bytes of the signed size: the service refuses them.
        let env_ok = publish(
            env,
            &r,
            &p,
            Pub {
                entry: true,
                ..Default::default()
            },
        )?;
        let good = p.bytes(64);
        let mut c = raw(&r)?;
        send(
            &mut c,
            UpdateRequest::Begin {
                purpose: Purpose::Install,
                envelope: thermo_wire::util::base64_encode(&env_ok),
                expect_build: Some(201),
                allow_quarantined: false,
            },
        )?;
        let ready = reply(&mut c)?;
        ensure!(matches!(ready, UpdateResponse::Ready { .. }), "{ready:?}");
        let mut bad = good.clone();
        let n = bad.len();
        bad[n - 1] ^= 1;
        send(
            &mut c,
            UpdateRequest::Chunk {
                data: thermo_wire::util::base64_encode(&bad),
            },
        )?;
        send(
            &mut c,
            UpdateRequest::Commit {
                options: thermo_service::update::proto::RunOptions {
                    run_id: "hostile-1".into(),
                    timeout: 60,
                    ..Default::default()
                },
            },
        )?;
        match reply(&mut c)? {
            UpdateResponse::Error { code: 12, .. } => {}
            other => return Err(format!("hostile bytes: {other:?}")),
        }
        drop(c);
        consistent(&r, 200)?;
        ensure!(
            !status(&r)?.store.iter().any(|s| s.build == 201),
            "hostile package stored"
        );
        Ok(())
    }

    fn c_byte_cap(env: &Env) -> R {
        let r = new_root(env, "byte cap")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        let p = pkg(env, 201, ok());
        let env_ok = publish(
            env,
            &r,
            &p,
            Pub {
                entry: true,
                extra: 4096,
                ..Default::default()
            },
        )?;
        let o = thermo(env, &r, &["update"]);
        expect(&o, 12, "oversized package")?;
        ensure!(o.err.contains("exceeds"), "{}", o.err);
        consistent(&r, 200)?;
        // Hostile: more bytes than signed → refused mid-stream, nothing kept.
        let mut c = raw(&r)?;
        send(
            &mut c,
            UpdateRequest::Begin {
                purpose: Purpose::Install,
                envelope: thermo_wire::util::base64_encode(&env_ok),
                expect_build: Some(201),
                allow_quarantined: false,
            },
        )?;
        ensure!(
            matches!(reply(&mut c)?, UpdateResponse::Ready { .. }),
            "ready"
        );
        let mut big = p.bytes(64);
        big.extend([b'#'; 10]);
        send(
            &mut c,
            UpdateRequest::Chunk {
                data: thermo_wire::util::base64_encode(&big),
            },
        )?;
        match reply(&mut c)? {
            UpdateResponse::Error { code: 12, message } if message.contains("signed size") => {}
            other => return Err(format!("overflow: {other:?}")),
        }
        drop(c);
        let incoming: Vec<_> = std::fs::read_dir(r.layout.incoming())
            .map_err(|e| e.to_string())?
            .collect();
        ensure!(incoming.is_empty(), "upload left behind: {incoming:?}");
        // The lock was released: a normal install afterwards works.
        publish(
            env,
            &r,
            &p,
            Pub {
                entry: true,
                ..Default::default()
            },
        )?;
        expect(
            &thermo(env, &r, &["update"]),
            0,
            "update after the hostile upload",
        )?;
        consistent(&r, 201)
    }

    fn c_msi_failure(env: &Env) -> R {
        let r = new_root(env, "msi failure")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(
            env,
            &r,
            &pkg(
                env,
                201,
                Behaviour {
                    install_exit: 1603,
                    ..ok()
                },
            ),
        )?;
        start_app(&r, false)?;
        let o = thermo(env, &r, &["update", "--json"]);
        expect(&o, 1, "update with msiexec 1603")?;
        ensure!(o.json()["result"] == "aborted", "{}", o.out);
        consistent(&r, 200)?;
        ensure!(
            app_log(&r).matches("start pid=").count() >= 2,
            "the app was not restarted: {}",
            app_log(&r)
        );
        ensure!(
            !quarantined(&r, 201)?,
            "an install failure is not a health failure"
        );
        Ok(())
    }

    fn c_health(env: &Env) -> R {
        let variants: Vec<(&str, Behaviour)> = vec![
            ("service does not start", unhealthy()),
            (
                "wrong build reported",
                Behaviour {
                    reported_build: Some(999),
                    ..ok()
                },
            ),
            (
                "wrong keys installed",
                Behaviour {
                    keys_override: Some(vec![key_string(&env.other)]),
                    ..ok()
                },
            ),
        ];
        for (what, b) in variants {
            let r = new_root(env, &format!("health {what}"))?;
            base(&r, &pkg(env, 200, ok()))?;
            release(env, &r, &pkg(env, 200, ok()))?;
            entry(env, &r, &pkg(env, 201, b))?;
            let o = thermo(env, &r, &["update", "--timeout", "8", "--json"]);
            expect(&o, 13, what)?;
            ensure!(o.json()["result"] == "rolled_back", "{what}: {}", o.out);
            consistent(&r, 200)?;
            ensure!(quarantined(&r, 201)?, "{what}: 201 not quarantined");
            let o = thermo(env, &r, &["update", "check", "--json"]);
            expect(&o, 0, "check quarantined")?;
            ensure!(o.json()["status"] == "quarantined", "{}", o.out);
            expect(
                &thermo(env, &r, &["update", "check", "--allow-quarantined"]),
                10,
                "--allow-quarantined",
            )?;
            // Not offered again: a second update installs nothing.
            let o = thermo(env, &r, &["update", "--json"]);
            expect(&o, 0, "update quarantined")?;
            ensure!(o.json()["result"] == "nothing_to_do", "{}", o.out);
        }
        Ok(())
    }

    fn c_downgrade_refused(env: &Env) -> R {
        let r = new_root(env, "downgrade refused")?;
        let old = pkg(
            env,
            200,
            Behaviour {
                refuse_downgrade: true,
                ..ok()
            },
        );
        base(&r, &old)?;
        release(env, &r, &old)?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        start_app(&r, true)?;
        let o = thermo(env, &r, &["update", "--timeout", "8"]);
        expect(&o, 13, "rollback through uninstall")?;
        consistent(&r, 200)?;
        ensure!(
            log(&r).contains("uninstalling first"),
            "no uninstall fallback in the log"
        );
        Ok(())
    }

    fn crash_case(env: &Env, point: &str) -> R {
        let undo = point.starts_with("undo-");
        let refuse = matches!(point, "undo-uninstall" | "undo-install-2");
        let r = new_root(env, &format!("crash {point}"))?;
        let old = pkg(
            env,
            200,
            Behaviour {
                refuse_downgrade: refuse,
                ..ok()
            },
        );
        base(&r, &old)?;
        release(env, &r, &old)?;
        entry(
            env,
            &r,
            &pkg(env, 201, if undo { unhealthy() } else { ok() }),
        )?;
        start_app(&r, false)?;
        let inject = format!("crash-after:{point}");
        let o = thermo(
            env,
            &r,
            &[
                "update",
                "--no-wait",
                "--timeout",
                "8",
                "--test-inject",
                &inject,
                "--json",
            ],
        );
        expect(&o, 0, "start")?;
        let run = o.json()["runId"].as_str().unwrap_or_default().to_string();
        runner_gone(&r)?;
        let crashed = log(&r).contains(&format!("simulated crash after {point}"));
        let pending = thermo_service::update::txn::Journal::load(&r.layout.journal())
            .is_some_and(|j| j.pending());
        // Recovery by `thermo update status` (unless the restarted service already did it).
        let o = thermo(env, &r, &["update", "status", "--json"]);
        expect(&o, 0, "status (recovery)")?;
        if pending {
            ensure!(
                !o.json()["recovery"].is_null(),
                "no recovery ran: {}",
                o.out
            );
        }
        let want = if point == "commit" || (!crashed && !undo) {
            201
        } else {
            200
        };
        consistent(&r, want)?;
        // One app instance, not one per runner: an instance the crashed runner restarted is
        // journaled and stopped by the recovery even with the service gone.
        let apps: Vec<_> = sim_processes(&r.root)
            .into_iter()
            .filter(|(_, p)| {
                p.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("thermo.exe"))
            })
            .collect();
        ensure!(apps.len() <= 1, "app instances left running: {apps:?}");
        // The original run has a result (finished by the recovery).
        let res = std::fs::read_to_string(r.layout.run_result(&run)).unwrap_or_default();
        ensure!(!res.is_empty(), "run {run} has no result");
        // Idempotent: nothing left to recover, and an update afterwards behaves.
        let o = thermo(env, &r, &["update", "status", "--json"]);
        expect(&o, 0, "status again")?;
        ensure!(o.json()["recovery"].is_null(), "recovered twice: {}", o.out);
        consistent(&r, want)?;
        if want == 200 && !undo {
            expect(&thermo(env, &r, &["update"]), 0, "update after recovery")?;
            consistent(&r, 201)?;
        }
        Ok(())
    }

    fn c_recover_at_start(env: &Env) -> R {
        let r = new_root(env, "recovery at service start")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        expect(
            &thermo(
                env,
                &r,
                &[
                    "update",
                    "--no-wait",
                    "--test-inject",
                    "crash-after:stop-apps",
                ],
            ),
            0,
            "start",
        )?;
        runner_gone(&r)?;
        ensure!(status(&r)?.pending, "not pending after the crash");
        // The service restarts (reboot, SCM recovery): it recovers by itself.
        effects::sim_service_stop(&r.layout)?;
        effects::sim_service_start(&r.layout)?;
        wait_for("recovery at start", 120, || {
            status(&r).map(|s| !s.pending && !s.busy).unwrap_or(false)
        })?;
        consistent(&r, 200)?;
        ensure!(
            log(&r).contains("service start: transaction"),
            "recovery was not started by the service"
        );
        Ok(())
    }

    fn c_kill_runner(env: &Env) -> R {
        let r = new_root(env, "runner killed")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let o = thermo(
            env,
            &r,
            &["update", "--no-wait", "--test-health-delay", "30", "--json"],
        );
        expect(&o, 0, "start")?;
        let run = o.json()["runId"].as_str().unwrap_or_default().to_string();
        wait_for("phase started", 60, || {
            status(&r)
                .ok()
                .and_then(|s| s.journal)
                .map(|j| j["phase"] == "started")
                .unwrap_or(false)
        })?;
        let pid = log(&r)
            .lines()
            .find_map(|l| {
                l.split(&format!("run {run}: runner pid "))
                    .nth(1)?
                    .split(' ')
                    .next()?
                    .parse::<u32>()
                    .ok()
            })
            .ok_or("runner pid not in the log")?;
        let image = r
            .layout
            .bin()
            .join(format!("thermo-update-runner-{run}.exe"));
        effects::terminate_verified(pid, None, &image)?;
        runner_gone(&r)?;
        ensure!(status(&r)?.pending, "not pending after the kill");
        expect(
            &thermo(env, &r, &["update", "status"]),
            0,
            "status (recovery)",
        )?;
        consistent(&r, 200)
    }

    fn c_rollback(env: &Env) -> R {
        for refuse in [false, true] {
            let r = new_root(env, &format!("rollback refuse={refuse}"))?;
            let b = Behaviour {
                refuse_downgrade: refuse,
                ..ok()
            };
            base(&r, &pkg(env, 200, b.clone()))?;
            release(env, &r, &pkg(env, 200, b.clone()))?;
            entry(env, &r, &pkg(env, 201, b))?;
            expect(&thermo(env, &r, &["update"]), 0, "update")?;
            consistent(&r, 201)?;
            expect(
                &thermo(env, &r, &["update", "rollback"]),
                3,
                "rollback without --yes (no terminal)",
            )?;
            let o = thermo(env, &r, &["update", "rollback", "--yes", "--json"]);
            expect(&o, 0, "rollback")?;
            ensure!(o.json()["result"] == "restored", "{}", o.out);
            consistent(&r, 200)?;
            ensure!(quarantined(&r, 201)?, "rolled-back build not quarantined");
            expect(
                &thermo(env, &r, &["update", "rollback", "--yes"]),
                3,
                "roll forward without --to",
            )?;
            let o = thermo(
                env,
                &r,
                &["update", "rollback", "--yes", "--to", "200", "--json"],
            );
            expect(&o, 0, "--to installed")?;
            ensure!(o.json()["result"] == "nothing_to_do", "{}", o.out);
            expect(
                &thermo(env, &r, &["update", "rollback", "--yes", "--to", "150"]),
                1,
                "--to not kept",
            )?;
            let o = thermo(
                env,
                &r,
                &["update", "rollback", "--yes", "--to", "201", "--json"],
            );
            expect(&o, 0, "explicit roll forward")?;
            consistent(&r, 201)?;
            ensure!(
                !quarantined(&r, 201)? && quarantined(&r, 200)?,
                "after the roll-forward: 201 released, 200 quarantined"
            );
            if refuse {
                ensure!(
                    log(&r).contains("uninstalling first"),
                    "downgrade without the uninstall fallback"
                );
            }
            // A crash inside the downgrade fallback of a rollback is recovered too.
            if refuse {
                expect(
                    &thermo(
                        env,
                        &r,
                        &[
                            "update",
                            "rollback",
                            "--yes",
                            "--to",
                            "200",
                            "--no-wait",
                            "--test-inject",
                            "crash-after:uninstall",
                        ],
                    ),
                    0,
                    "rollback crash",
                )?;
                runner_gone(&r)?;
                expect(
                    &thermo(env, &r, &["update", "status"]),
                    0,
                    "status after the crash",
                )?;
                consistent(&r, 201)?;
            }
        }
        Ok(())
    }

    fn c_busy(env: &Env) -> R {
        let r = new_root(env, "busy")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        expect(
            &thermo(
                env,
                &r,
                &["update", "--no-wait", "--test-health-delay", "12"],
            ),
            0,
            "first",
        )?;
        wait_for("the runner to hold the lock", 30, || {
            status(&r).map(|s| s.busy).unwrap_or(false)
        })?;
        expect(&thermo(env, &r, &["update"]), 5, "second update")?;
        expect(
            &thermo(env, &r, &["update", "rollback", "--yes"]),
            5,
            "rollback meanwhile",
        )?;
        runner_gone(&r)?;
        consistent(&r, 201)
    }

    fn c_no_rollback_package(env: &Env) -> R {
        let r = new_root(env, "no rollback package")?;
        base(&r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?; // releases/200 is missing from the feed
        let o = thermo(env, &r, &["update"]);
        expect(&o, 1, "update without a rollback package")?;
        ensure!(
            o.err.contains("no verified package of the installed build"),
            "{}",
            o.err
        );
        consistent(&r, 200)?;
        expect(
            &thermo(env, &r, &["update", "--allow-no-rollback"]),
            0,
            "--allow-no-rollback",
        )?;
        consistent(&r, 201)
    }

    fn settings(r: &Root, values: Value) -> Result<Settings, String> {
        std::fs::write(
            r.root.join("User").join("settings.json"),
            serde_json::to_vec(&values).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        Settings::new(Some(&r.root.display().to_string()), Some(&r.feed_url)).map_err(|e| e.message)
    }

    fn c_unattended(env: &Env) -> R {
        let r = new_root(env, "unattended")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        let s = settings(&r, json!({"autoUpdate": false}))?;
        ensure!(
            client::unattended(&s, "scheduled")
                .map_err(|e| e.message)?
                .is_none(),
            "installed although autoUpdate is off"
        );
        let s = settings(&r, json!({"autoUpdate": true}))?;
        let run = client::unattended(&s, "scheduled")
            .map_err(|e| e.message)?
            .ok_or("nothing started")?;
        let res = client::wait(&s, &run, Duration::from_secs(300)).map_err(|e| e.message)?;
        ensure!(res.result == "rolled_back", "{res:?}");
        consistent(&r, 200)?;
        // The quarantined build is not offered again: no loop.
        ensure!(
            client::unattended(&s, "scheduled")
                .map_err(|e| e.message)?
                .is_none(),
            "quarantined build re-installed"
        );
        entry(env, &r, &pkg(env, 202, ok()))?;
        let run = client::unattended(&s, "scheduled")
            .map_err(|e| e.message)?
            .ok_or("202 not started")?;
        let res = client::wait(&s, &run, Duration::from_secs(300)).map_err(|e| e.message)?;
        ensure!(res.result == "installed", "{res:?}");
        consistent(&r, 202)
    }

    struct Remote {
        settings: Settings,
    }

    impl thermo_share::ShareSource for Remote {
        fn update(&self) -> Option<thermo_wire::UpdateReply> {
            let (reply, job) = client::remote_update(&self.settings, None);
            if let Some(job) = job {
                std::thread::spawn(job);
            }
            Some(reply)
        }
    }

    fn c_remote(env: &Env) -> R {
        use thermo_wire::{Subscription, UpdateState};
        let r = new_root(env, "remote update")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let s = settings(&r, json!({}))?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let dir = thermo_core::private_files::PrivateDir::new(r.root.join("User").join("Sharing"));
        dir.update_accounts(|f| {
            f.accounts.push(
                thermo_core::accounts::record(
                    "mac",
                    "correct horse battery",
                    &[2; 16],
                    100_000,
                    1_762_870_000.0,
                )
                .unwrap(),
            );
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        let states: Result<Vec<String>, String> = rt.block_on(async {
            let mut o = thermo_share::ServerOptions::new(dir.clone(), "Sim PC");
            o.bind = "127.0.0.1:0".parse().unwrap();
            o.app_version = Some(v(200).version);
            o.app_build = Some(200);
            let server = thermo_share::ShareServer::start(
                o,
                Arc::new(Remote {
                    settings: s.clone(),
                }),
            )
            .await
            .map_err(|e| e.to_string())?;
            let port = server.local_addr().port();
            let pin = thermo_share::fetch_pin("127.0.0.1", port)
                .await
                .map_err(|e| format!("{e:?}"))?;
            let invite = thermo_share::login(
                "127.0.0.1",
                port,
                &pin,
                "mac",
                "correct horse battery",
                "Sim Mac",
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
            let conn = thermo_share::RemoteConnection::connect(&invite, 30_000, None)
                .await
                .map_err(|e| format!("{e:?}"))?;
            let mut out = vec![];
            for _ in 0..2 {
                let m = conn
                    .request(Subscription::of("update"), Duration::from_secs(30))
                    .await
                    .ok_or("no update reply")?;
                let u = m.update.ok_or("reply without update")?;
                out.push(format!("{}|{}", u.state, u.offered.unwrap_or_default()));
            }
            conn.bye().await;
            drop(server);
            Ok(out)
        });
        let states = states?;
        ensure!(
            states[0] == "started|0.21.0 (build 201)",
            "first reply {states:?}"
        );
        ensure!(
            states[1].starts_with("busy"),
            "second reply within 20 s {states:?}"
        );
        wait_for("the remote install", 240, || {
            status(&r)
                .map(|st| !st.busy && !st.pending && st.installed.map(|v| v.build) == Some(201))
                .unwrap_or(false)
        })?;
        consistent(&r, 201)?;
        // Other states (without the throttle).
        let (u, job) = client::remote_update(&s, None);
        ensure!(
            u.known() == Some(UpdateState::UpToDate) && job.is_none(),
            "{u:?}"
        );
        let off = settings(&r, json!({"remoteUpdates": false}))?;
        let (u, job) = client::remote_update(&off, None);
        ensure!(
            u.known() == Some(UpdateState::Disabled) && job.is_none(),
            "{u:?}"
        );
        let s = settings(&r, json!({"remoteUpdates": true}))?;
        entry(env, &r, &pkg(env, 199, ok()))?;
        let (u, _) = client::remote_update(&s, None);
        ensure!(
            matches!(u.known(), Some(UpdateState::Refused | UpdateState::Failed)),
            "199: {u:?}"
        );
        Ok(())
    }

    /// What a user could plant in `%ProgramData%\Thermo\Updates` before the service first runs
    /// (a junction where the store belongs, a hard-linked log) is removed, never written through.
    fn c_planted(env: &Env) -> R {
        let r = new_root(env, "planted store entries")?;
        let up = r.layout.root.clone();
        std::fs::create_dir_all(up.join("logs")).map_err(|e| e.to_string())?;
        let elsewhere = r.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).map_err(|e| e.to_string())?;
        let victim = r.root.join("victim.txt");
        std::fs::write(&victim, b"untouched\n").map_err(|e| e.to_string())?;
        std::fs::hard_link(&victim, up.join("logs").join("update.log"))
            .map_err(|e| format!("hard link: {e}"))?;
        let o = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(up.join("store"))
            .arg(&elsewhere)
            .output()
            .map_err(|e| e.to_string())?;
        ensure!(
            o.status.success(),
            "mklink /J: {}",
            String::from_utf8_lossy(&o.stdout)
        );
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        expect(&thermo(env, &r, &["update"]), 0, "update")?;
        consistent(&r, 201)?;
        ensure!(
            std::fs::read(&victim).map_err(|e| e.to_string())? == b"untouched\n",
            "the hard-linked file was written"
        );
        ensure!(
            std::fs::read_dir(&elsewhere)
                .map_err(|e| e.to_string())?
                .next()
                .is_none(),
            "the store was written through the junction"
        );
        let m = std::fs::symlink_metadata(up.join("store")).map_err(|e| e.to_string())?;
        ensure!(
            m.is_dir() && !m.file_type().is_symlink(),
            "the store is not a plain directory"
        );
        ensure!(
            log(&r).contains("upload of"),
            "the new update.log is not used"
        );
        Ok(())
    }

    /// Review phase 3 finding 1: a junction at `Updates` itself, and a foreign-owned `Updates`
    /// with a hard-linked `logs\update.log`: nothing outside may be written while deciding.
    fn c_planted_root(env: &Env) -> R {
        // (a) Updates is a junction to a directory outside the store.
        let r = new_root(env, "planted store root junction")?;
        let outside = r.root.join("outside-store");
        std::fs::create_dir_all(&outside).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&r.layout.data_dir).map_err(|e| e.to_string())?;
        let o = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&r.layout.root)
            .arg(&outside)
            .output()
            .map_err(|e| e.to_string())?;
        ensure!(o.status.success(), "mklink /J failed");
        base(&r, &pkg(env, 200, ok()))?;
        let written: Vec<_> = walk(&outside);
        ensure!(
            written.is_empty(),
            "written through the junction: {written:?}"
        );
        let m = std::fs::symlink_metadata(&r.layout.root).map_err(|e| e.to_string())?;
        ensure!(
            m.is_dir() && !m.file_type().is_symlink(),
            "Updates is still a link"
        );
        drop(r);
        // (b) Updates owned by somebody else (BUILTIN\Users) with a hard-linked log.
        let r = new_root(env, "planted store root foreign")?;
        let logs = r.layout.root.join("logs");
        std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        let victim = r.root.join("victim.txt");
        std::fs::write(&victim, b"untouched\n").map_err(|e| e.to_string())?;
        std::fs::hard_link(&victim, logs.join("update.log")).map_err(|e| e.to_string())?;
        let o = Command::new("icacls")
            .arg(&r.layout.root)
            .args(["/setowner", "*S-1-5-32-545"])
            .output()
            .map_err(|e| e.to_string())?;
        ensure!(
            o.status.success(),
            "icacls /setowner: {}",
            String::from_utf8_lossy(&o.stdout)
        );
        base(&r, &pkg(env, 200, ok()))?;
        ensure!(
            std::fs::read(&victim).map_err(|e| e.to_string())? == b"untouched\n",
            "the hard-linked file outside the store was written"
        );
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        expect(
            &thermo(env, &r, &["update"]),
            0,
            "update after the takeover",
        )?;
        consistent(&r, 201)
    }

    fn walk(d: &Path) -> Vec<PathBuf> {
        let mut out = vec![];
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            out.push(e.path());
            if e.path().is_dir() {
                out.extend(walk(&e.path()));
            }
        }
        out
    }

    /// Review phase 3 finding 2: a crash after the downgrade fallback's uninstall leaves no
    /// service and no installed CLI; `thermo update status` (an administrator, a retained CLI) and
    /// the protected entry point in the store still recover.
    fn c_crash_after_uninstall(env: &Env) -> R {
        for via in ["status", "entry point"] {
            let r = new_root(env, &format!("crash after downgrade uninstall {via}"))?;
            let old = pkg(
                env,
                200,
                Behaviour {
                    refuse_downgrade: true,
                    ..ok()
                },
            );
            base(&r, &old)?;
            release(env, &r, &old)?;
            entry(env, &r, &pkg(env, 201, unhealthy()))?;
            // A recorded app session: only SYSTEM can restart it (round 2, finding 11).
            start_app(&r, false)?;
            crashed_in_gap(env, &r)?;
            if via == "status" {
                let o = thermo(env, &r, &["update", "status", "--json"]);
                expect(&o, 0, "status with the service uninstalled")?;
            } else {
                let exe = r.layout.bin().join("thermo-update-recover.exe");
                ensure!(
                    exe.is_file(),
                    "no protected recovery entry point {}",
                    exe.display()
                );
                let o = Command::new(&exe)
                    .args(["--update-recover", "--update-sim-root"])
                    .arg(&r.root)
                    .output()
                    .map_err(|e| e.to_string())?;
                ensure!(
                    o.status.success(),
                    "entry point: {}",
                    String::from_utf8_lossy(&o.stderr)
                );
            }
            consistent(&r, 200)?;
            recovered_as_system(&r)?;
        }
        Ok(())
    }

    /// An unhealthy 201 rolls back through the downgrade fallback; the runner dies right after the
    /// uninstall (no product, no service).
    fn crashed_in_gap(env: &Env, r: &Root) -> R {
        expect(
            &thermo(
                env,
                r,
                &[
                    "update",
                    "--no-wait",
                    "--timeout",
                    "8",
                    "--test-inject",
                    "crash-after:undo-uninstall",
                ],
            ),
            0,
            "start",
        )?;
        runner_gone(r)?;
        ensure!(
            !r.layout.install_dir.join("thermo-service.exe").exists(),
            "the simulated uninstall did not remove the service binary"
        );
        Ok(())
    }

    /// Recovery finished (nothing pending), the stopped app is back, and the run was SYSTEM's.
    fn recovered_as_system(r: &Root) -> R {
        ensure!(
            thermo_service::update::txn::Journal::load(&r.layout.journal())
                .is_some_and(|j| !j.pending()),
            "still pending"
        );
        let apps = sim_processes(&r.root)
            .into_iter()
            .filter(|(_, p)| {
                p.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("thermo.exe"))
            })
            .count();
        ensure!(
            apps == 1,
            "{apps} app instances running (expected the restarted one)"
        );
        ensure!(
            log(r).contains("app restarted in session"),
            "the app was not restarted"
        );
        ensure!(
            !log(r).contains("os error 1314"),
            "an administrator's run tried to start the app"
        );
        Ok(())
    }

    /// Review phase 3 round 3, finding 14: the hand-off's task is queued; meanwhile another SYSTEM
    /// recovery (the boot task) finishes the transaction; then the queued task runs. The waiting
    /// caller — the administrator's entry point, and `thermo update status` — gets that run's own
    /// result promptly: nothing pending, the app back once, the run's task removed.
    fn c_handoff_after_recovery(env: &Env) -> R {
        for via in ["entry point", "status"] {
            let r = new_root(env, &format!("handoff after recovery {via}"))?;
            let old = pkg(
                env,
                200,
                Behaviour {
                    refuse_downgrade: true,
                    ..ok()
                },
            );
            base(&r, &old)?;
            release(env, &r, &old)?;
            entry(env, &r, &pkg(env, 201, unhealthy()))?;
            start_app(&r, false)?;
            crashed_in_gap(env, &r)?;
            let scm = r.layout.sim_dir("scm").unwrap();
            std::fs::write(scm.join("task-hold"), b"").map_err(|e| e.to_string())?;
            let entry_exe = r.layout.bin().join("thermo-update-recover.exe");
            let mut caller = if via == "status" {
                Command::new(env.bin.join("thermo.exe"))
                    .args(["update", "status", "--simulate", "--prefix"])
                    .arg(&r.root)
                    .env("THERMO_CONFIG_ROOT", r.root.join("User").join("config"))
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
            } else {
                Command::new(&entry_exe)
                    .args(["--update-recover", "--update-sim-root"])
                    .arg(&r.root)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
            }
            .map_err(|e| e.to_string())?;
            // The hand-off is registered and queued.
            let tasks = scm.join("tasks");
            let mut queued: Option<(String, String)> = None;
            wait_for("the queued hand-off", 60, || {
                queued = std::fs::read_dir(&tasks)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .find_map(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        let t: effects::SimTask =
                            thermo_service::update::fsutil::read_json(&e.path(), 1 << 16)?;
                        (n.starts_with("UpdateRecoveryNow-")).then(|| (t.name, t.args[2].clone()))
                    });
                queued.is_some()
            })?;
            let (task, id) = queued.unwrap();
            // A competing SYSTEM recovery (the boot task) finishes the transaction first.
            let o = Command::new(&entry_exe)
                .args(["--update-recover", "--update-sim-root"])
                .arg(&r.root)
                .env("THERMO_SIM_SYSTEM", "1")
                .output()
                .map_err(|e| e.to_string())?;
            ensure!(
                o.status.success(),
                "competing recovery: {:?}",
                o.status.code()
            );
            ensure!(
                thermo_service::update::txn::Journal::load(&r.layout.journal())
                    .is_some_and(|j| !j.pending()),
                "the competitor left it pending"
            );
            // Now the queued task runs.
            std::fs::remove_file(scm.join("task-hold")).map_err(|e| e.to_string())?;
            effects::task_run(&r.layout, &task)?;
            let end = Instant::now() + Duration::from_secs(120);
            let status = loop {
                if let Some(st) = caller.try_wait().map_err(|e| e.to_string())? {
                    break st;
                }
                if Instant::now() > end {
                    let _ = caller.kill();
                    return Err(format!("{via}: the caller got no result within 120 s"));
                }
                std::thread::sleep(Duration::from_millis(250));
            };
            ensure!(status.success(), "{via}: exit {:?}", status.code());
            let res: thermo_service::update::proto::RunResult =
                thermo_service::update::fsutil::read_json(&r.layout.run_result(&id), 1 << 20)
                    .ok_or(format!("no result for the handed run {id}"))?;
            ensure!(res.exit_code == 0, "handed run: {res:?}");
            ensure!(
                !effects::sim_task_file(&r.layout, &task).unwrap().exists(),
                "the run's task was not removed"
            );
            consistent(&r, 200)?;
            recovered_as_system(&r)?;
        }
        Ok(())
    }

    /// The administrator's caller (`status`, or the entry point without SYSTEM), not waited for.
    fn spawn_caller(env: &Env, r: &Root, via: &str) -> Result<std::process::Child, String> {
        let mut c = if via == "status" {
            let mut c = Command::new(env.bin.join("thermo.exe"));
            c.args(["update", "status", "--simulate", "--prefix"])
                .arg(&r.root)
                .env("THERMO_CONFIG_ROOT", r.root.join("User").join("config"));
            c
        } else {
            let mut c = Command::new(r.layout.bin().join("thermo-update-recover.exe"));
            c.args(["--update-recover", "--update-sim-root"])
                .arg(&r.root);
            c
        };
        c.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())
    }

    fn finished(c: &mut std::process::Child, secs: u64, what: &str) -> Result<i32, String> {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(st) = c.try_wait().map_err(|e| e.to_string())? {
                return Ok(st.code().unwrap_or(-1));
            }
            if Instant::now() > end {
                let _ = c.kill();
                return Err(format!("{what}: the caller got no result within {secs} s"));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// The fixture of finding 2/11/14: the downgrade fallback's uninstall interrupted, an app
    /// session recorded, no product and no service.
    fn gap_fixture(env: &Env, name: &str) -> Result<Root, String> {
        let r = new_root(env, name)?;
        let old = pkg(
            env,
            200,
            Behaviour {
                refuse_downgrade: true,
                ..ok()
            },
        );
        base(&r, &old)?;
        release(env, &r, &old)?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        start_app(&r, false)?;
        crashed_in_gap(env, &r)?;
        Ok(r)
    }

    /// The handed run finished: its own result (0), its task and acceptance marker gone, nothing
    /// pending, the app back once.
    fn handed_done(r: &Root, id: &str) -> R {
        let res: thermo_service::update::proto::RunResult =
            thermo_service::update::fsutil::read_json(&r.layout.run_result(id), 1 << 20)
                .ok_or(format!("no result for the handed run {id}"))?;
        ensure!(res.exit_code == 0, "handed run: {res:?}");
        ensure!(
            !effects::sim_task_file(&r.layout, &effects::now_task(id))
                .unwrap()
                .exists(),
            "the run's task was not removed"
        );
        ensure!(
            !thermo_service::update::runner::accepted(&r.layout, id).exists(),
            "the acceptance marker was left"
        );
        consistent(r, 200)?;
        recovered_as_system(r)
    }

    /// Review phase 3 round 4, finding 15: the handed SYSTEM process dies after accepting (before
    /// the lock, or during the recovery with the service still absent). Its waiting caller — the
    /// entry point and `thermo update status` — hands the same run again and gets its result, with
    /// no other command and no reboot. A live handed run waiting behind another runner's lock
    /// longer than the 90 s grace is not replaced.
    fn c_handed_runner_dies(env: &Env) -> R {
        for via in ["entry point", "status"] {
            for crash in ["accepted", "undo-quit-apps"] {
                let r = gap_fixture(env, &format!("handed dies {crash} {via}"))?;
                let scm = r.layout.sim_dir("scm").unwrap();
                std::fs::write(scm.join("handed-crash"), crash).map_err(|e| e.to_string())?;
                let mut c = spawn_caller(env, &r, via)?;
                let code = finished(&mut c, 240, via)?;
                ensure!(code == 0, "{via}, crash {crash}: exit {code}");
                let lg = log(&r);
                let line = lg
                    .lines()
                    .find(|l| l.contains("handing it to SYSTEM again"))
                    .ok_or(format!(
                        "{via}, crash {crash}: the dead run was not handed again"
                    ))?;
                let id = line
                    .split("run ")
                    .nth(1)
                    .and_then(|x| x.split(':').next())
                    .ok_or("no run id")?
                    .to_string();
                handed_done(&r, &id)?;
            }
        }
        // A live handed run behind another runner's lock for 100 s is not replaced.
        let r = gap_fixture(env, "handed waits behind a lock")?;
        let scm = r.layout.sim_dir("scm").unwrap();
        std::fs::write(scm.join("task-hold"), b"").map_err(|e| e.to_string())?;
        let mut c = spawn_caller(env, &r, "status")?;
        let tasks = scm.join("tasks");
        let mut queued: Option<(String, String)> = None;
        wait_for("the queued hand-off", 60, || {
            queued = std::fs::read_dir(&tasks)
                .into_iter()
                .flatten()
                .flatten()
                .find_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    let t: effects::SimTask =
                        thermo_service::update::fsutil::read_json(&e.path(), 1 << 16)?;
                    n.starts_with("UpdateRecoveryNow-")
                        .then(|| (t.name, t.args[2].clone()))
                });
            queued.is_some()
        })?;
        let (task, id) = queued.unwrap();
        let lock = thermo_service::update::fsutil::Lock::acquire_within(&r.layout.lock(), 50)
            .map_err(|e| e.to_string())?
            .ok_or("cannot take the update lock")?;
        std::fs::remove_file(scm.join("task-hold")).map_err(|e| e.to_string())?;
        effects::task_run(&r.layout, &task)?;
        wait_for("the handed run to accept", 30, || {
            thermo_service::update::runner::accepted(&r.layout, &id).exists()
        })?;
        std::thread::sleep(Duration::from_secs(100));
        ensure!(
            c.try_wait().map_err(|e| e.to_string())?.is_none(),
            "the caller gave up while the handed run waited"
        );
        ensure!(
            thermo_service::update::runner::handed_state(&r.layout, &id)
                == thermo_service::update::runner::Handed::Alive,
            "the waiting handed run is not seen as alive"
        );
        drop(lock);
        let code = finished(&mut c, 120, "status behind a lock")?;
        ensure!(code == 0, "status behind a lock: exit {code}");
        ensure!(
            !log(&r).contains("handing it to SYSTEM again"),
            "a live handed run was replaced"
        );
        handed_done(&r, &id)
    }

    /// Review phase 3 round 2, finding 11: when the SYSTEM hand-off cannot be set up, an
    /// administrator's recovery restores the product but cannot restart the app (1314): it stays
    /// pending (16) — never "signed out" — and the restored service's own recovery completes it.
    fn c_admin_recovery_without_system(env: &Env) -> R {
        let r = new_root(env, "admin recovery without SYSTEM")?;
        let old = pkg(
            env,
            200,
            Behaviour {
                refuse_downgrade: true,
                ..ok()
            },
        );
        base(&r, &old)?;
        release(env, &r, &old)?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        start_app(&r, false)?;
        crashed_in_gap(env, &r)?;
        let fault = r.layout.sim_dir("scm").unwrap().join("task-fault");
        std::fs::write(&fault, "exit").map_err(|e| e.to_string())?;
        let o = Command::new(r.layout.bin().join("thermo-update-recover.exe"))
            .args(["--update-recover", "--update-sim-root"])
            .arg(&r.root)
            .output()
            .map_err(|e| e.to_string())?;
        ensure!(
            o.status.code() == Some(16),
            "entry point without SYSTEM: exit {:?} (expected 16): {}",
            o.status.code(),
            String::from_utf8_lossy(&o.stdout)
        );
        ensure!(
            log(&r).contains("os error 1314"),
            "no privilege failure logged"
        );
        ensure!(
            !log(&r).contains("signed out"),
            "1314 treated as signed out"
        );
        ensure!(
            thermo_service::update::txn::Journal::load(&r.layout.journal())
                .is_some_and(|j| j.pending()),
            "not pending"
        );
        std::fs::remove_file(&fault).map_err(|e| e.to_string())?;
        expect(
            &thermo(env, &r, &["update", "status"]),
            0,
            "status (the restored service recovers)",
        )?;
        consistent(&r, 200)?;
        ensure!(
            thermo_service::update::txn::Journal::load(&r.layout.journal())
                .is_some_and(|j| !j.pending()),
            "still pending"
        );
        Ok(())
    }

    /// Review phase 3 round 2, finding 12: without the boot-time backstop (Task Scheduler fails to
    /// start, times out or refuses; the protected entry point cannot be staged) the downgrade
    /// fallback never uninstalls: the installed product and its service stay. With it, the task is
    /// SYSTEM's, at start-up, runs exactly the protected entry point, and is removed afterwards.
    fn c_backstop_required(env: &Env) -> R {
        let refusing = Behaviour {
            refuse_downgrade: true,
            ..ok()
        };
        for fault in ["spawn", "timeout", "exit", "image"] {
            let r = new_root(env, &format!("backstop {fault}"))?;
            base(&r, &pkg(env, 200, refusing.clone()))?;
            release(env, &r, &pkg(env, 200, refusing.clone()))?;
            entry(env, &r, &pkg(env, 201, refusing.clone()))?;
            expect(&thermo(env, &r, &["update"]), 0, "update")?;
            std::fs::write(r.layout.sim_dir("scm").unwrap().join("task-fault"), fault)
                .map_err(|e| e.to_string())?;
            let o = thermo(env, &r, &["update", "rollback", "--yes"]);
            ensure!(
                o.code != 0,
                "rollback succeeded without a backstop ({fault})"
            );
            ensure!(
                !log(&r).contains("simulated msiexec /x"),
                "uninstalled without the boot-time backstop ({fault})"
            );
            ensure!(
                log(&r).contains("boot-time recovery could not be set up"),
                "the missing backstop was not reported ({fault})"
            );
            consistent(&r, 201)?;
        }
        let r = new_root(env, "backstop registered")?;
        base(&r, &pkg(env, 200, refusing.clone()))?;
        release(env, &r, &pkg(env, 200, refusing.clone()))?;
        entry(env, &r, &pkg(env, 201, refusing.clone()))?;
        expect(&thermo(env, &r, &["update"]), 0, "update")?;
        expect(
            &thermo(
                env,
                &r,
                &[
                    "update",
                    "rollback",
                    "--yes",
                    "--no-wait",
                    "--test-inject",
                    "crash-after:uninstall",
                ],
            ),
            0,
            "rollback crash",
        )?;
        runner_gone(&r)?;
        let file = effects::sim_task_file(&r.layout, effects::BOOT_TASK).unwrap();
        let t: effects::SimTask = thermo_service::update::fsutil::read_json(&file, 1 << 16)
            .ok_or("no boot-time task registered across the uninstall")?;
        let entry_exe = r.layout.bin().join("thermo-update-recover.exe");
        ensure!(
            t.principal == "SYSTEM"
                && t.trigger == "onstart"
                && Path::new(&t.exe) == entry_exe
                && t.args == ["--update-recover"],
            "task {t:?}"
        );
        ensure!(
            std::fs::read(&entry_exe).ok()
                == std::fs::read(r.root.join("payload").join("thermo-service.exe")).ok(),
            "the protected entry point is not the runner image"
        );
        expect(
            &thermo(env, &r, &["update", "status"]),
            0,
            "status after the crash",
        )?;
        consistent(&r, 201)?;
        ensure!(
            !file.exists(),
            "the boot-time task was not removed afterwards"
        );
        Ok(())
    }

    /// Review phase 3 finding 3: recovery and undo re-verify a retained package before msiexec.
    fn c_recovery_reverifies(env: &Env) -> R {
        let corrupt = |r: &Root| -> R {
            let p = r.layout.store().join("200");
            let msi = std::fs::read_dir(&p)
                .map_err(|e| e.to_string())?
                .flatten()
                .find(|e| e.file_name().to_string_lossy().ends_with(".msi"))
                .ok_or("no stored 200")?
                .path();
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&msi)
                .map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut f, b"tampered").map_err(|e| e.to_string())
        };
        let installs_200 = |r: &Root| log(r).matches("200-windows-x64.msi (undo-install)").count();
        // The runner crashes after the health check, so the unhealthy 201's start-up recovery
        // (which finds the runner's lock held) cannot finish the job before the store is touched.
        let interrupted = |r: &Root| -> R {
            expect(
                &thermo(
                    env,
                    r,
                    &[
                        "update",
                        "--no-wait",
                        "--timeout",
                        "5",
                        "--test-health-delay",
                        "8",
                        "--test-inject",
                        "crash-after:health",
                    ],
                ),
                0,
                "start",
            )?;
            wait_for("phase started", 60, || {
                thermo_service::update::txn::Journal::load(&r.layout.journal())
                    .is_some_and(|j| j.phase.name() == "started")
            })
        };
        // (a) interrupted, then the retained package is modified, then recovery.
        let r = new_root(env, "recovery reverifies retained package")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        interrupted(&r)?;
        corrupt(&r)?;
        runner_gone(&r)?;
        let before = installs_200(&r);
        let o = thermo(env, &r, &["update", "status", "--json"]);
        expect(&o, 16, "recovery with a modified retained package")?;
        ensure!(
            installs_200(&r) == before,
            "msiexec ran on the modified package"
        );
        ensure!(
            thermo_service::update::txn::Journal::load(&r.layout.journal())
                .is_some_and(|j| j.pending()),
            "not pending"
        );
        drop(r);
        // (b) the retained package's metadata is gone.
        let r = new_root(env, "recovery reverifies missing metadata")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        interrupted(&r)?;
        std::fs::remove_file(r.layout.store().join("200").join("meta.json"))
            .map_err(|e| e.to_string())?;
        runner_gone(&r)?;
        expect(
            &thermo(env, &r, &["update", "status"]),
            16,
            "recovery without metadata",
        )?;
        drop(r);
        // (c) modified between the forward verification and the automatic undo.
        let r = new_root(env, "undo reverifies retained package")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, unhealthy()))?;
        expect(
            &thermo(
                env,
                &r,
                &[
                    "update",
                    "--no-wait",
                    "--timeout",
                    "5",
                    "--test-health-delay",
                    "8",
                ],
            ),
            0,
            "start",
        )?;
        wait_for("phase started", 60, || {
            thermo_service::update::txn::Journal::load(&r.layout.journal())
                .is_some_and(|j| j.phase.name() == "started")
        })?;
        corrupt(&r)?;
        runner_gone(&r)?;
        let j =
            thermo_service::update::txn::Journal::load(&r.layout.journal()).ok_or("no journal")?;
        ensure!(
            j.pending() && j.result.as_deref() == Some("rollback_incomplete"),
            "undo used the modified package: {:?}",
            j.result
        );
        Ok(())
    }

    /// Review phase 3 finding 4: an app that cannot be launched fails the health check; a signed-out
    /// session is skipped.
    fn c_app_launch_failure(env: &Env) -> R {
        let r = new_root(env, "app launch failure")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(
            env,
            &r,
            &pkg(
                env,
                201,
                Behaviour {
                    app_missing: true,
                    ..ok()
                },
            ),
        )?;
        start_app(&r, false)?;
        let o = thermo(env, &r, &["update", "--timeout", "8", "--json"]);
        expect(&o, 13, "a release whose app cannot start")?;
        consistent(&r, 200)?;
        ensure!(
            app_log(&r).matches("start pid=").count() >= 2,
            "the old app was not restarted"
        );
        drop(r);
        let r = new_root(env, "app launch signed out")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        start_app(&r, false)?;
        std::fs::write(r.root.join("User").join("signed-out"), b"").map_err(|e| e.to_string())?;
        expect(
            &thermo(env, &r, &["update"]),
            0,
            "update with the user signed out",
        )?;
        consistent(&r, 201)?;
        ensure!(
            log(&r).contains("signed out"),
            "the signed-out session was not reported"
        );
        Ok(())
    }

    /// Review phase 3 finding 5: a crash right after the apps were told to quit (before the wait
    /// returned) still restarts every recorded app exactly once.
    fn c_crash_after_quit(env: &Env) -> R {
        let r = new_root(env, "crash after the apps quit")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let app = start_app(&r, false)?;
        expect(
            &thermo(
                env,
                &r,
                &[
                    "update",
                    "--no-wait",
                    "--test-inject",
                    "crash-after:quit-apps",
                ],
            ),
            0,
            "start",
        )?;
        runner_gone(&r)?;
        let j =
            thermo_service::update::txn::Journal::load(&r.layout.journal()).ok_or("no journal")?;
        ensure!(
            j.apps.iter().any(|a| a.pid == app),
            "the session was not journaled: {:?}",
            j.apps
        );
        if j.pending() {
            expect(
                &thermo(env, &r, &["update", "status"]),
                0,
                "status (recovery)",
            )?;
        }
        consistent(&r, 200)?;
        wait_for("the app restart", 20, || {
            app_log(&r).matches("start pid=").count() >= 2
        })?;
        std::thread::sleep(Duration::from_secs(2));
        let starts = app_log(&r).matches("start pid=").count();
        ensure!(
            starts == 2,
            "the app was started {} times after the quit (expected once)",
            starts - 1
        );
        ensure!(
            app_log(&r).contains(&format!("quit pid={app}")),
            "the app was not told to quit"
        );
        Ok(())
    }

    /// Review phase 3 finding 6: the release the user confirmed is the one installed, or nothing.
    fn c_confirmed_release(env: &Env) -> R {
        let r = new_root(env, "confirmed release")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        let s = settings(&r, json!({}))?;
        let shown = client::check(&s, false).map_err(|e| e.message)?;
        ensure!(
            shown.info.manifest.build == 201,
            "offered {}",
            shown.info.manifest.build
        );
        // The entry point changes while the dialog is open.
        entry(env, &r, &pkg(env, 202, ok()))?;
        let confirmed = client::ApplyOptions {
            expect: Some((201, shown.info.manifest.sha256.clone())),
            ..Default::default()
        };
        let e = match client::apply(&s, &confirmed, &mut |_| {}) {
            Err(e) => e,
            Ok(_) => return Err("installed something although the offer changed".into()),
        };
        ensure!(
            e.code == 1 && e.message.contains("not the confirmed build 201"),
            "{e:?}"
        );
        consistent(&r, 200)?;
        let now = client::check(&s, false).map_err(|e| e.message)?;
        let o = client::ApplyOptions {
            expect: Some((202, now.info.manifest.sha256.clone())),
            ..Default::default()
        };
        match client::apply(&s, &o, &mut |_| {}).map_err(|e| e.message)? {
            client::ApplyOutcome::Started { run_id, .. } => {
                let res =
                    client::wait(&s, &run_id, Duration::from_secs(300)).map_err(|e| e.message)?;
                ensure!(res.result == "installed", "{res:?}");
            }
            other => return Err(format!("{other:?}")),
        }
        consistent(&r, 202)
    }

    /// Review phase 3 finding 7: `update rollback` recovers an interrupted transaction first.
    fn c_rollback_recovers_first(env: &Env) -> R {
        let r = new_root(env, "rollback recovers first")?;
        base(&r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 200, ok()))?;
        release(env, &r, &pkg(env, 201, ok()))?;
        entry(env, &r, &pkg(env, 201, ok()))?;
        expect(&thermo(env, &r, &["update"]), 0, "update to 201")?;
        entry(env, &r, &pkg(env, 202, ok()))?;
        expect(
            &thermo(
                env,
                &r,
                &[
                    "update",
                    "--no-wait",
                    "--test-inject",
                    "crash-after:stop-apps",
                ],
            ),
            0,
            "start 202",
        )?;
        runner_gone(&r)?;
        ensure!(status(&r)?.pending, "not pending");
        let o = thermo(env, &r, &["update", "rollback", "--yes", "--json"]);
        expect(&o, 0, "rollback right after the crash")?;
        ensure!(
            o.json()["result"] == "restored" && o.json()["to"] == 200,
            "{}",
            o.out
        );
        consistent(&r, 200)
    }

    fn c_prefix_safety(env: &Env) -> R {
        let r = new_root(env, "prefix safety")?;
        let unmarked = env.work.join("unmarked");
        let _ = std::fs::create_dir_all(&unmarked);
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let pf = std::env::var("ProgramFiles").unwrap_or_default();
        for p in [unmarked.display().to_string(), local, pf, r"C:\".into()] {
            let o = Command::new(env.bin.join("thermo.exe"))
                .args(["update", "status", "--simulate", "--prefix", &p])
                .output()
                .map_err(|e| e.to_string())?;
            ensure!(
                o.status.code() == Some(2),
                "{p}: exit {:?}",
                o.status.code()
            );
        }
        // The simulation service never serves the real pipe.
        let o = Command::new(r.layout.install_dir.join("thermo-service.exe"))
            .args(["--console", "--update-sim-root"])
            .arg(&r.root)
            .args(["--pipe", r"\\.\pipe\thermo-collector", "--run-seconds", "1"])
            .output()
            .map_err(|e| e.to_string())?;
        ensure!(
            o.status.code() == Some(2),
            "real pipe: {:?}",
            o.status.code()
        );
        Ok(())
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let value = |f: &str| {
            args.iter()
                .position(|a| a == f)
                .and_then(|i| args.get(i + 1))
                .cloned()
        };
        let bin = PathBuf::from(value("--bin").unwrap_or_else(|| "target\\debug".into()));
        let work = PathBuf::from(value("--work").unwrap_or_else(|| "target\\update-sim".into()));
        let _ = std::fs::create_dir_all(&work);
        let env = Env {
            work: std::fs::canonicalize(&work)
                .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\")))
                .unwrap_or(work),
            bin,
            key: signing_key(
                &thermo_core::accounts::random_bytes(32)
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            other: signing_key(
                &thermo_core::accounts::random_bytes(32)
                    .unwrap()
                    .try_into()
                    .unwrap(),
            ),
            filter: value("-k"),
        };
        let mut cases: Vec<Case> = vec![
            ("check: newer build available (exit 10)".into(), Box::new(c_check)),
            ("happy path: install, rollback package seeded, app quit, restarted and reopened".into(), Box::new(c_happy)),
            ("verification: bad signature, tampering, wrong product/platform, Mac manifest, caps (exit 12)".into(), Box::new(c_verification)),
            ("stale feed: a replayed older build is refused (exit 12)".into(), Box::new(c_stale)),
            ("size/hash mismatch, also from a hostile client (exit 12)".into(), Box::new(c_mismatch)),
            ("byte cap: oversized package and hostile overflow (exit 12)".into(), Box::new(c_byte_cap)),
            ("MSI failure (msiexec 1603): aborted, old build healthy (exit 1)".into(), Box::new(c_msi_failure)),
            ("health failure → automatic rollback (exit 13) + quarantine".into(), Box::new(c_health)),
            ("downgrade refused by the old package: uninstall + reinstall".into(), Box::new(c_downgrade_refused)),
        ];
        for p in thermo_service::update::txn::Faults::CRASH_POINTS {
            if matches!(*p, "uninstall" | "install-2") {
                continue; // forward downgrade fallback: covered by the rollback case
            }
            let point = p.to_string();
            cases.push((
                format!("crash after {p} → recovery by thermo update status"),
                Box::new(move |e: &Env| crash_case(e, &point)),
            ));
        }
        cases.extend::<Vec<Case>>(vec![
            (
                "recovery at service start".into(),
                Box::new(c_recover_at_start),
            ),
            (
                "runner killed during the health check → recovery".into(),
                Box::new(c_kill_runner),
            ),
            (
                "rollback command (both MSI downgrade paths), roll-forward rules".into(),
                Box::new(c_rollback),
            ),
            (
                "busy: second update/rollback while a runner holds the lock (exit 5)".into(),
                Box::new(c_busy),
            ),
            (
                "no rollback package: refused unless --allow-no-rollback".into(),
                Box::new(c_no_rollback_package),
            ),
            (
                "unattended install (autoUpdate), no loop on a quarantined build".into(),
                Box::new(c_unattended),
            ),
            (
                "remote update request: started, then throttled; disabled/refused".into(),
                Box::new(c_remote),
            ),
            (
                "review 1: planted junction at Updates / foreign-owned Updates are not written through".into(),
                Box::new(c_planted_root),
            ),
            (
                "review 2: crash after the downgrade uninstall is recovered as SYSTEM (status, entry point)".into(),
                Box::new(c_crash_after_uninstall),
            ),
            (
                "review 3: recovery and undo re-verify the retained package".into(),
                Box::new(c_recovery_reverifies),
            ),
            (
                "review 4: an unlaunchable app fails the health check; signed-out skipped".into(),
                Box::new(c_app_launch_failure),
            ),
            (
                "review 5: a crash after the apps quit restarts them exactly once".into(),
                Box::new(c_crash_after_quit),
            ),
            (
                "review 6: only the confirmed release is installed".into(),
                Box::new(c_confirmed_release),
            ),
            (
                "review 7: update rollback recovers a pending transaction first".into(),
                Box::new(c_rollback_recovers_first),
            ),
            (
                "round 2 review 11: administrator recovery without SYSTEM stays pending (16)".into(),
                Box::new(c_admin_recovery_without_system),
            ),
            (
                "round 2 review 12: no uninstall without the boot-time backstop; task as SYSTEM".into(),
                Box::new(c_backstop_required),
            ),
            (
                "round 3 review 14: a hand-off that finds the recovery finished still answers its caller".into(),
                Box::new(c_handoff_after_recovery),
            ),
            (
                "round 4 review 15: a handed run that dies is handed again; a live one is left alone".into(),
                Box::new(c_handed_runner_dies),
            ),
            (
                "planted junction / hard link in the store are removed, not followed".into(),
                Box::new(c_planted),
            ),
            (
                "simulation refuses production locations and the real pipe".into(),
                Box::new(c_prefix_safety),
            ),
        ]);
        let (mut passed, mut failed) = (vec![], vec![]);
        for (name, f) in &cases {
            if env
                .filter
                .as_ref()
                .is_some_and(|k| !name.contains(k.as_str()))
            {
                continue;
            }
            let t = Instant::now();
            match f(&env) {
                Ok(()) => {
                    println!("ok    {name} ({:.1} s)", t.elapsed().as_secs_f64());
                    passed.push(name.clone());
                }
                Err(e) => {
                    println!("FAIL  {name}: {e}");
                    failed.push(name.clone());
                }
            }
        }
        println!("\n{} passed, {} failed", passed.len(), failed.len());
        if failed.is_empty() {
            0
        } else {
            1
        }
    }
}

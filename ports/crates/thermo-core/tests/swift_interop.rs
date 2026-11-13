//! Rust → Swift: Rust writes every message type (re-encoded golden fixtures plus values built by the
//! Rust code paths), and the Swift tool (`Tools/gen-wire-fixtures.sh --build-only`) must decode and
//! validate all of them, verify Rust-made account records and open a Rust-sealed update envelope.
//!
//! The Swift binary is looked up in `$THERMO_SWIFT_FIXTURES`, else `<repo>/Build/wire-fixtures/`.
//! Where it does not exist (Windows, Linux, CI without Xcode) the test writes the files and skips
//! the Swift step with a message; `THERMO_REQUIRE_SWIFT=1` turns the skip into a failure.

use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use thermo_core::accounts;
use thermo_core::history::{fill_attribution, HistoryBins};
use thermo_core::readings::{ReadingsEngine, Sample};
use thermo_core::rolling::{CounterWindow, OwnerKey, RollingStore, Share, TraceFrame, FRAME_NS};
use thermo_core::update;
use thermo_wire::*;

fn fixtures() -> PathBuf {
    std::env::var_os("THERMO_WIRE_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../thermo-wire/tests/fixtures")
        })
}

fn swift_tool() -> Option<PathBuf> {
    let p = std::env::var_os("THERMO_SWIFT_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../../Build/wire-fixtures/thermo-wire-fixtures")
        });
    p.exists().then_some(p)
}

/// Re-encodes a golden fixture through the Rust type.
fn reencode<T: serde::de::DeserializeOwned + serde::Serialize>(name: &str) -> Vec<u8> {
    let v: T = serde_json::from_slice(&std::fs::read(fixtures().join(name)).unwrap()).unwrap();
    serde_json::to_vec(&v).unwrap()
}

fn built_snapshot() -> SharedSnapshot {
    let mut rolling = RollingStore::new();
    let mut counters = CounterWindow::default();
    let mut bins = HistoryBins::new(4);
    let key = |pid: i64| OwnerKey::new(pid, 1_762_600_000_000_000 + pid as u64, "application");
    for i in 0..60u64 {
        let cores = (0..4)
            .map(|c| {
                vec![
                    Share {
                        key: key(100 + c),
                        name: format!("app {c} — ěščř"),
                        time_ns: FRAME_NS / 5,
                    },
                    Share {
                        key: OwnerKey::new(4, 0, "system"),
                        name: "System".into(),
                        time_ns: FRAME_NS / 10,
                    },
                    Share {
                        key: OwnerKey::new(-1, 0, "idle"),
                        name: "Idle".into(),
                        time_ns: FRAME_NS - FRAME_NS / 5 - FRAME_NS / 10,
                    },
                ]
            })
            .collect();
        let f = TraceFrame {
            start_ns: 1_000 * 1_000_000_000 + i * FRAME_NS,
            end_ns: 1_000 * 1_000_000_000 + (i + 1) * FRAME_NS,
            cores,
        };
        counters.add(f.start_ns, f.end_ns, &[Some(30.0); 4]);
        bins.add_counters(f.start_ns, f.end_ns, &[Some(30.0); 4]);
        bins.add_sensor(f.start_ns + FRAME_NS / 2, Some(55.0), Some(12.0));
        bins.add_trace(&f, &mut rolling).unwrap();
        bins.tick(f.end_ns, true, &rolling);
    }
    let end = rolling.latest_end();
    let mut s = SharedSnapshot {
        host: HostInfo {
            id: "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into(),
            name: "DESKTOP-P9D6A8S".into(),
            model: "AMD Ryzen 9 5900X".into(),
            os: "Windows 11 Pro 26200".into(),
            cores: 4,
            gpu_cores: None,
            groups: vec![
                CoreGroupInfo {
                    name: "CCD 0".into(),
                    ids: vec![0, 1],
                },
                CoreGroupInfo {
                    name: "CCD 1".into(),
                    ids: vec![2, 3],
                },
            ],
            trace_capability: "schedulerEvents".into(),
            ..HostInfo::default()
        },
        ..Default::default()
    };
    s.session = accounts::new_uuid();
    s.sequence = 42;
    s.sample_continuous = end as f64 / 1e9;
    s.trace_end_continuous = Some(end as f64 / 1e9);
    s.sample_unix = thermo_core::clock::unix_now();
    s.sample_hz = Some(4);
    let ledger = rolling.ledger(5);
    let sel = [key(101).identity()];
    fill_attribution(
        &mut s,
        Some(&ledger),
        &rolling.live_totals(),
        &counters.query(end, 5),
        &[Some(30.0); 4],
        &sel,
    );
    s.history = bins.readings();
    s.gpu = Some(12.0);
    s.gpu_rolling = bins.gpu_window.average(end, 5);
    s.temperature_rolling = bins.temperature_window.average(end, 5);
    s.cpu_temperature = Some(55.0);
    s.sensor_coverage = 1.0;
    s.sensor_age = Some(0.1);
    s.memory = Some(MemoryReading {
        used_bytes: 20 << 30,
        total_bytes: 64 << 30,
    });
    s.disks = Some(vec![DiskSpace::new(
        "Samsung SSD 980 PRO 2TB",
        "C:\\",
        "NTFS",
        2_000_000_000_000,
        1_000_000_000_000,
    )]);
    s.validate(None).unwrap();
    s
}

#[test]
fn rust_written_files_are_accepted_by_swift() {
    let out = std::env::temp_dir().join(format!("thermo-rust-to-swift-{}", accounts::new_uuid()));
    std::fs::create_dir_all(&out).unwrap();
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    // 1. Every golden fixture through the Rust encoder.
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let ty = name.split('.').next().unwrap().to_string();
        let data = match ty.as_str() {
            "SharedSnapshot" => reencode::<SharedSnapshot>(&name),
            "Subscription" => reencode::<Subscription>(&name),
            "ServerMessage" => reencode::<ServerMessage>(&name),
            "CoreHistory" => reencode::<CoreHistory>(&name),
            "SamplesReply" => reencode::<SamplesReply>(&name),
            "MinutesReply" => reencode::<MinutesReply>(&name),
            "DisksReply" => reencode::<DisksReply>(&name),
            "Reading" => reencode::<Reading>(&name),
            "UpdateReply" => reencode::<UpdateReply>(&name),
            "SignalReply" => reencode::<thermo_wire::SignalReply>(&name),
            "SignalRequest" => reencode::<thermo_wire::SignalRequest>(&name),
            "UpdateManifest" => reencode::<update::UpdateManifest>(&name),
            "UpdatePolicy" => reencode::<update::UpdatePolicy>(&name),
            "PeerInvite" => reencode::<PeerInvite>(&name),
            "AccountFile" => reencode::<AccountFile>(&name),
            "ShareConfig" => reencode::<ShareConfig>(&name),
            "WidgetSnapshot" => reencode::<WidgetSnapshot>(&name),
            "WidgetSample" => reencode::<WidgetSample>(&name),
            "WidgetHostChoices" => reencode::<Vec<WidgetHostChoice>>(&name),
            _ => continue,
        };
        files.push((format!("{ty}.reencoded-{name}"), data));
    }
    // 2. Values produced by the Rust code paths.
    let snapshot = built_snapshot();
    files.push((
        "SharedSnapshot.rust-built.json".into(),
        serde_json::to_vec(&snapshot).unwrap(),
    ));
    let mut m = ServerMessage::new("snapshot");
    m.snapshot = Some(snapshot.clone());
    files.push((
        "ServerMessage.rust-snapshot.json".into(),
        serde_json::to_vec(&m).unwrap(),
    ));
    let mut ready = ServerMessage::new("ready");
    ready.server_continuous = Some(thermo_core::clock::continuous_now());
    ready.nonce = Some(accounts::new_uuid());
    ready.app_version = Some("0.15.0".into());
    ready.app_build = Some(114);
    files.push((
        "ServerMessage.rust-ready.json".into(),
        serde_json::to_vec(&ready).unwrap(),
    ));
    let mut bins = HistoryBins::new(2);
    let mut rolling = RollingStore::new();
    for i in 0..44u64 {
        let f = TraceFrame {
            start_ns: i * FRAME_NS,
            end_ns: (i + 1) * FRAME_NS,
            cores: (0..2)
                .map(|_| {
                    vec![Share {
                        key: OwnerKey::new(-1, 0, "idle"),
                        name: "Idle".into(),
                        time_ns: FRAME_NS,
                    }]
                })
                .collect(),
        };
        bins.add_counters(f.start_ns, f.end_ns, &[Some(0.0), Some(1.0)]);
        bins.add_trace(&f, &mut rolling).unwrap();
    }
    bins.tick(20_000_000_000, false, &rolling);
    let mut h = ServerMessage::new("history");
    h.history = Some(bins.core_history(1));
    h.history.as_ref().unwrap().validate(2).unwrap();
    files.push((
        "ServerMessage.rust-history.json".into(),
        serde_json::to_vec(&h).unwrap(),
    ));
    let hist_dir = out.join("history");
    let mut engine = ReadingsEngine::new(&hist_dir);
    for i in 0..400 {
        engine.ingest(&Sample {
            cpu: Some(5.5),
            gpu: Some(1.0),
            mem_used: Some(1 << 30),
            mem_total: Some(4 << 30),
            weight: Some(0.25),
            ..Sample::at(1_762_869_960.0 + i as f64 * 0.25)
        });
    }
    let session = accounts::new_uuid();
    let mut sm = ServerMessage::new("samples");
    sm.samples = Some(engine.samples(None, &session, 300, 1_762_870_100.0));
    files.push((
        "ServerMessage.rust-samples.json".into(),
        serde_json::to_vec(&sm).unwrap(),
    ));
    let mut mm = ServerMessage::new("minutes");
    mm.minutes = Some(engine.minutes(None, 720, 1_762_870_100.0));
    assert_eq!(mm.minutes.as_ref().unwrap().rows.len(), 1);
    files.push((
        "ServerMessage.rust-minutes.json".into(),
        serde_json::to_vec(&mm).unwrap(),
    ));
    let mut up = ServerMessage::new("update");
    up.update = Some(UpdateReply::new(
        UpdateState::Unconfigured,
        Some("0.15.0".into()),
        Some(114),
        None,
        Some("feed not set".into()),
    ));
    files.push((
        "ServerMessage.rust-update.json".into(),
        serde_json::to_vec(&up).unwrap(),
    ));
    // "signal" (Mac 0.17) as the Windows app sends and answers it.
    let mut signal = Subscription::of("signal");
    signal.cadence_ms = 0;
    signal.nonce = Some(accounts::new_uuid());
    signal.signal = Some(thermo_wire::SignalRequest::new(
        31337,
        1_763_000_000_654_321,
        thermo_wire::ProcessAction::Quit,
    ));
    signal.validate().unwrap();
    files.push((
        "Subscription.rust-signal.json".into(),
        serde_json::to_vec(&signal).unwrap(),
    ));
    for (i, reply) in [
        thermo_wire::SignalReply::new(
            thermo_wire::SignalState::Sent,
            Some("notepad.exe".into()),
            None,
        ),
        thermo_wire::SignalReply::new(
            thermo_wire::SignalState::NoWindow,
            Some("ping.exe".into()),
            Some("ping.exe (PID 31337) has no window to close; Force Quit ends it".into()),
        ),
        thermo_wire::SignalReply::of(thermo_wire::SignalState::Disabled),
    ]
    .into_iter()
    .enumerate()
    {
        let mut m = ServerMessage::new("signal");
        m.nonce = signal.nonce.clone();
        reply.validate().unwrap();
        m.signal = Some(reply);
        files.push((
            format!("ServerMessage.rust-signal-{i}.json"),
            serde_json::to_vec(&m).unwrap(),
        ));
    }
    let mut login = Subscription::of("login");
    login.username = Some("rust-interop".into());
    login.password = Some("pässwörd-123".into());
    login.label = Some("Thermo Windows".into());
    login.cadence_ms = 30000;
    login.nonce = Some(accounts::new_uuid());
    files.push((
        "Subscription.rust-login.json".into(),
        serde_json::to_vec(&login).unwrap(),
    ));
    let mut samples = Subscription::of("samples");
    samples.after = Some(ReadingCursor {
        session: session.clone(),
        seq: 7,
    });
    samples.max = Some(600);
    samples.cadence_ms = 0;
    files.push((
        "Subscription.rust-samples.json".into(),
        serde_json::to_vec(&samples).unwrap(),
    ));
    // 3. Accounts made by Rust, verified by CommonCrypto.
    let mut file = AccountFile::default();
    file.accounts.push(
        accounts::record(
            "rust-user",
            "correct horse battery",
            &[3; 16],
            100_000,
            1_762_870_000.25,
        )
        .unwrap(),
    );
    file.accounts.push(
        accounts::new_record(
            "rust-default",
            "Heslo s háčky ěščř 🔑",
            thermo_core::clock::unix_now(),
        )
        .unwrap(),
    );
    let case = |username: &str, password: &str, expect: bool| serde_json::json!({"file": file, "username": username, "password": password, "expect": expect});
    files.push((
        "AccountVerify.right.json".into(),
        serde_json::to_vec(&case("rust-user", "correct horse battery", true)).unwrap(),
    ));
    files.push((
        "AccountVerify.default-iterations.json".into(),
        serde_json::to_vec(&case("rust-default", "Heslo s háčky ěščř 🔑", true)).unwrap(),
    ));
    files.push((
        "AccountVerify.wrong.json".into(),
        serde_json::to_vec(&case("rust-user", "correct horse batterY", false)).unwrap(),
    ));
    files.push((
        "AccountFile.rust.json".into(),
        serde_json::to_vec(&file).unwrap(),
    ));
    // 4. ShareConfig with a Rust token.
    let (_, hash) = accounts::new_token().unwrap();
    let mut cfg = ShareConfig::new(accounts::new_uuid());
    cfg.enabled = true;
    cfg.clients.insert(
        hash.clone(),
        AccountRules::token_tag(&file.accounts[0], "Thermo Windows"),
    );
    cfg.token_seen = Some([(hash, 1_762_870_000.5)].into_iter().collect());
    cfg.validate().unwrap();
    files.push((
        "ShareConfig.rust.json".into(),
        serde_json::to_vec(&cfg).unwrap(),
    ));
    // 5. Envelope sealed by Rust.
    let key = update::signing_key(&[42; 32]);
    let mut manifest: Value = serde_json::from_slice(
        &std::fs::read(fixtures().join("UpdateManifest.full.json")).unwrap(),
    )
    .unwrap();
    manifest["keys"] = serde_json::json!([update::key_string(&key)]);
    manifest["build"] = serde_json::json!(114);
    manifest["version"] = serde_json::json!("0.15.0");
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let envelope = update::seal(&bytes, &[&key]);
    update::open(&envelope, &[update::key_string(&key)]).unwrap();
    let env_case = serde_json::json!({"envelope": thermo_wire::util::base64_encode(&envelope), "trustedKeys": [update::key_string(&key)], "expectBuild": 114});
    files.push((
        "EnvelopeOpen.rust-sealed.json".into(),
        serde_json::to_vec(&env_case).unwrap(),
    ));

    for (name, data) in &files {
        std::fs::write(out.join(name), data).unwrap();
    }
    let count: HashMap<bool, usize> = files.iter().fold(HashMap::new(), |mut m, (n, _)| {
        *m.entry(n.starts_with("AccountVerify") || n.starts_with("EnvelopeOpen"))
            .or_default() += 1;
        m
    });
    let Some(tool) = swift_tool() else {
        assert!(
            std::env::var("THERMO_REQUIRE_SWIFT").is_err(),
            "Swift fixture tool missing"
        );
        eprintln!("skipping the Swift step: no Swift fixture tool (run Tools/gen-wire-fixtures.sh --build-only on a Mac); {} files in {}", files.len(), out.display());
        return;
    };
    let result = Command::new(&tool)
        .arg("verify")
        .arg(&out)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "Swift rejected Rust output:\n{stdout}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        stdout.contains(&format!(
            "{0}/{0} Rust-written files accepted by Swift",
            files.len()
        )),
        "{stdout} ({count:?})"
    );
    let _ = std::fs::remove_dir_all(&out);
}

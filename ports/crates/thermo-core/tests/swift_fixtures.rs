//! thermo-core against the Swift golden fixtures (`ports/crates/thermo-wire/tests/fixtures`) and
//! ports of the Swift `ReadingTests` / `AccountTests` expectations.

use std::path::PathBuf;
use thermo_core::accounts::{self, AccountFile};
use thermo_core::readings::*;
use thermo_core::update;
use thermo_wire::util::{base64_decode, hex};
use thermo_wire::{DiskSpace, MinuteRow, Reading};

fn fixtures() -> PathBuf {
    std::env::var_os("THERMO_WIRE_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../thermo-wire/tests/fixtures")
        })
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

#[derive(serde::Deserialize)]
struct Probe {
    input: String,
    result: String,
}

#[test]
fn pbkdf2_and_fingerprint_match_commoncrypto() {
    let probes: std::collections::BTreeMap<String, Vec<Probe>> =
        serde_json::from_slice(&read("probes.json")).unwrap();
    for p in &probes["pbkdf2"] {
        let parts: Vec<&str> = p.input.split('|').collect();
        let salt = if parts[1] == "salt" {
            b"salt".to_vec()
        } else {
            base64_decode(parts[1]).unwrap()
        };
        let got = accounts::derive(parts[0], &salt, parts[2].parse().unwrap())
            .map(|k| hex(&k))
            .unwrap();
        assert_eq!(got, p.result, "{}", p.input);
    }
    for p in &probes["fingerprint"] {
        assert_eq!(accounts::fingerprint_display(&p.input), p.result);
    }
}

#[test]
fn swift_accounts_verify_in_rust() {
    let file: AccountFile = serde_json::from_slice(&read("AccountFile.full.json")).unwrap();
    file.validate().unwrap();
    assert!(accounts::verify(
        "correct horse battery",
        file.record("homehub")
    ));
    assert!(!accounts::verify(
        "correct horse batterY",
        file.record("homehub")
    ));
    assert!(accounts::verify(
        "Heslo s háčky ěščř 🔑",
        file.record("studio-2.lan")
    ));
    assert!(!accounts::verify(
        "Heslo s háčky ěščř 🔑",
        file.record("nobody")
    ));
    let r = file.record("homehub").unwrap();
    assert_eq!(r.iterations, 100_000);
    assert_eq!(r.stamp(), "1762870000123");
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EnvCase {
    name: String,
    envelope: String,
    trusted_keys: Vec<String>,
    verdict: String,
}

#[test]
fn envelope_cases_match_cryptokit() {
    let cases: Vec<EnvCase> = serde_json::from_slice(&read("envelope-cases.json")).unwrap();
    assert!(cases.len() >= 15);
    for c in &cases {
        let data = base64_decode(&c.envelope).unwrap();
        let got = match update::open(&data, &c.trusted_keys) {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("update:{e}"),
        };
        assert_eq!(got, c.verdict, "envelope case {}", c.name);
    }
}

#[test]
fn swift_envelope_and_seed_key() {
    // The fixture key is the CryptoKit key with raw seed 0…31; ring derives the same public key.
    let key = update::signing_key(&std::array::from_fn(|i| i as u8));
    let envelope = read("UpdateEnvelope.full.json");
    let m = update::open(&envelope, &[update::key_string(&key)]).unwrap();
    assert_eq!(m.keys, vec![update::key_string(&key)]);
    assert_eq!(m.version, "0.14.0");
    let (bytes, signers) = update::verify(&envelope, &[update::key_string(&key)]).unwrap();
    assert_eq!(bytes, read("UpdateManifest.full.json"));
    assert_eq!(signers.len(), 1);
    // Rust seals, Rust opens; tampering is caught.
    let sealed = update::seal(&bytes, &[&key]);
    assert_eq!(
        update::open(&sealed, &[update::key_string(&key)]).unwrap(),
        m
    );
    let other = update::signing_key(&[9; 32]);
    assert_eq!(
        update::open(&sealed, &[update::key_string(&other)]),
        Err(update::UpdateError::BadSignature)
    );
    assert_eq!(
        update::open(&sealed, &[]),
        Err(update::UpdateError::NoTrustedKey)
    );
}

#[test]
fn archive_hash_and_size() {
    let dir = std::env::temp_dir().join(format!("thermo-core-archive-{}", accounts::new_uuid()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.zip");
    std::fs::write(&path, b"thermo").unwrap();
    let mut m: update::UpdateManifest =
        serde_json::from_slice(&read("UpdateManifest.full.json")).unwrap();
    m.size = 6;
    m.sha256 = update::sha256_hex(b"thermo");
    update::verify_archive(&path, &m).unwrap();
    m.size = 7;
    assert!(matches!(
        update::verify_archive(&path, &m),
        Err(update::ArchiveError::Update(
            update::UpdateError::SizeMismatch
        ))
    ));
    m.size = 6;
    m.sha256 = "0".repeat(64);
    assert!(matches!(
        update::verify_archive(&path, &m),
        Err(update::ArchiveError::Update(
            update::UpdateError::HashMismatch
        ))
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn swift_minute_file_reads() {
    let data = read("minutes-2025-11-11.jsonl");
    let mut rows = vec![];
    assert!(!collect_minute_lines(&data, None, 10, &mut rows));
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].disks.as_ref().unwrap()[0]
            .physical_device
            .as_deref(),
        Some("disk0")
    );
}

// ---- Ports of Sources/../Tests/ThermoCoreTests/ReadingTests.swift ----

fn s(unix: f64) -> Sample {
    Sample::at(unix)
}

#[test]
fn second_aggregates_average_and_max_over_four_samples() {
    let mut a = SecondAggregator::new();
    assert!(a
        .add(&Sample {
            cpu: Some(10.0),
            gpu: Some(0.0),
            cpu_temp: Some(50.0),
            mem_used: Some(4),
            mem_total: Some(16),
            power: Some(5.0),
            ..s(100.0)
        })
        .is_none());
    assert!(a
        .add(&Sample {
            cpu: Some(100.0),
            gpu: Some(20.0),
            cpu_temp: Some(52.0),
            mem_used: Some(5),
            mem_total: Some(16),
            power: Some(15.0),
            ..s(100.25)
        })
        .is_none());
    assert!(a
        .add(&Sample {
            cpu: Some(10.0),
            cpu_temp: Some(51.0),
            ..s(100.5)
        })
        .is_none());
    assert!(a
        .add(&Sample {
            cpu: Some(40.0),
            gpu: Some(40.0),
            ..s(100.75)
        })
        .is_none());
    let r = a
        .add(&Sample {
            cpu: Some(0.0),
            ..s(101.0)
        })
        .unwrap();
    assert_eq!((r.t, r.n), (100.0, 4));
    assert!((r.cpu.unwrap() - 40.0).abs() < 1e-9 && r.cpu_max == Some(100.0));
    assert!((r.gpu.unwrap() - 20.0).abs() < 1e-9 && r.gpu_max == Some(40.0));
    assert!((r.cpu_temp.unwrap() - 51.0).abs() < 1e-9 && r.cpu_temp_max == Some(52.0));
    assert_eq!((r.mem_used, r.mem_total), (Some(5), Some(16)));
    assert!((r.power.unwrap() - 10.0).abs() < 1e-9 && r.power_max == Some(15.0));
    assert_eq!(r.gpu_temp, None);
    assert_eq!(r.covered, Some(1.0));
    r.validate().unwrap();
}

#[test]
fn second_weights_by_covered_time() {
    // One 1 Hz sample weighs as much as four 250 ms samples.
    let mut a = SecondAggregator::new();
    a.add(&Sample {
        weight: Some(1.0),
        cpu: Some(80.0),
        ..s(10.1)
    });
    let r = a
        .add(&Sample {
            weight: Some(1.0),
            cpu: Some(0.0),
            ..s(11.1)
        })
        .unwrap();
    assert_eq!((r.n, r.covered, r.cpu), (1, Some(1.0), Some(80.0)));
}

#[test]
fn clock_step_back_drops_open_second() {
    let mut a = SecondAggregator::new();
    a.add(&Sample {
        cpu: Some(50.0),
        ..s(200.1)
    });
    assert!(a
        .add(&Sample {
            cpu: Some(10.0),
            ..s(150.1)
        })
        .is_none());
    let r = a
        .add(&Sample {
            cpu: Some(0.0),
            ..s(151.0)
        })
        .unwrap();
    assert_eq!((r.t, r.cpu), (150.0, Some(10.0)));
}

#[test]
fn ring_cursor_and_gap() {
    let mut ring = ReadingRing::new(5);
    for i in 0..8 {
        ring.append(Reading::new(1000.0 + i as f64, 4));
    }
    let seqs = |v: &[Reading]| v.iter().map(|r| r.seq).collect::<Vec<_>>();
    assert_eq!(
        ring.items().map(|r| r.seq).collect::<Vec<_>>(),
        vec![4, 5, 6, 7, 8]
    );
    assert_eq!(seqs(&ring.since(None, 3).0), vec![6, 7, 8]);
    let ok = ring.since(Some(5), 10);
    assert_eq!((seqs(&ok.0), ok.1), (vec![6, 7, 8], false));
    let edge = ring.since(Some(3), 10);
    assert_eq!((seqs(&edge.0), edge.1), (vec![4, 5, 6, 7, 8], false));
    let lost = ring.since(Some(1), 10);
    assert!(lost.1 && lost.0[0].seq == 4);
    assert_eq!(seqs(&ring.since(Some(3), 2).0), vec![4, 5]);
    assert!(ring.since(Some(8), 10).0.is_empty() && !ring.since(Some(8), 10).1);
    assert!(ring.since(Some(99), 10).1);
}

#[test]
fn minute_row_weights_by_samples_and_keeps_max() {
    let mut m = MinuteAggregator::new();
    let mut a = Reading::new(120.0, 4);
    a.cpu = Some(10.0);
    a.cpu_max = Some(30.0);
    a.mem_used = Some(4);
    a.mem_total = Some(16);
    let mut b = Reading::new(121.0, 2);
    b.cpu = Some(40.0);
    b.cpu_max = Some(90.0);
    b.mem_used = Some(8);
    b.mem_total = Some(16);
    assert!(m.add(&a).is_none() && m.add(&b).is_none());
    let row = m.add(&Reading::new(180.0, 4)).unwrap();
    assert_eq!((row.t, row.seconds), (120.0, 2));
    assert!((row.cpu.unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(
        (row.cpu_max, row.mem_used, row.mem_used_max, row.mem_total),
        (Some(90.0), Some(6), Some(8), Some(16))
    );
    row.validate().unwrap();
}

#[test]
fn minute_lines_tail_read_matches_forward_read() {
    let line = |t: f64| {
        let mut row = MinuteRow::new(t, 60);
        row.cpu = Some(12.5);
        row.disks = Some(vec![DiskSpace::new("SSD", "/", "apfs", 1000, 400)]);
        serde_json::to_vec(&row).unwrap()
    };
    let mut file = vec![];
    for i in 1..=10 {
        file.extend(line(i as f64 * 60.0));
        file.push(b'\n');
    }
    file.extend(b"{\"t\":660,\"seconds\":999}\n");
    file.extend(b"not json\n\n");
    file.extend(line(720.0));
    file.push(b'\n');
    file.extend(b"{\"t\":780,\"seco");
    let forward = |after: Option<f64>, limit: usize, start: &[MinuteRow]| {
        let mut result: Vec<MinuteRow> = start.to_vec();
        let mut more = false;
        for l in file.split(|b| *b == b'\n') {
            let Ok(row) = serde_json::from_slice::<MinuteRow>(l) else {
                continue;
            };
            if row.validate().is_err() || after.is_some_and(|a| row.t <= a) {
                continue;
            }
            if result.len() == limit {
                more = true;
                break;
            }
            result.push(row);
        }
        (result.iter().map(|r| r.t).collect::<Vec<_>>(), more)
    };
    let earlier = vec![MinuteRow::new(1.0, 60), MinuteRow::new(2.0, 60)];
    for after in [
        None,
        Some(0.0),
        Some(59.0),
        Some(60.0),
        Some(61.0),
        Some(300.0),
        Some(599.0),
        Some(600.0),
        Some(660.0),
        Some(719.0),
        Some(720.0),
        Some(721.0),
        Some(10_000.0),
    ] {
        for limit in [1, 2, 3, 5, 11, 12, 720] {
            for start in [vec![], earlier.clone()] {
                if start.len() > limit {
                    continue;
                }
                let mut result = start.clone();
                let more = collect_minute_lines(&file, after, limit, &mut result);
                let expected = forward(after, limit, &start);
                assert_eq!(
                    result.iter().map(|r| r.t).collect::<Vec<_>>(),
                    expected.0,
                    "after {after:?} limit {limit}"
                );
                assert_eq!(
                    more,
                    expected.1,
                    "more: after {after:?} limit {limit} start {}",
                    start.len()
                );
            }
        }
    }
    let mut none = vec![];
    assert!(!collect_minute_lines(&[], None, 10, &mut none) && none.is_empty());
    let mut rows = vec![];
    assert!(!collect_minute_lines(&file, Some(600.0), 720, &mut rows));
    assert_eq!(rows.iter().map(|r| r.t).collect::<Vec<_>>(), vec![720.0]);
    assert_eq!(rows[0].disks.as_ref().unwrap()[0].free, 400);
}

#[test]
fn gpu_memory_pressure_swap_aggregate() {
    let mut a = SecondAggregator::new();
    a.add(&Sample {
        gpu_mem: Some(10),
        gpu_mem_alloc: Some(30),
        mem_total: Some(100),
        mem_used: Some(50),
        mem_pressure: Some(1),
        swap_used: Some(7),
        ..s(6005.0)
    });
    a.add(&Sample {
        gpu_mem: Some(20),
        gpu_mem_alloc: Some(25),
        mem_total: Some(100),
        mem_used: Some(50),
        mem_pressure: Some(0),
        swap_used: Some(9),
        ..s(6005.5)
    });
    a.add(&Sample {
        gpu_mem: Some(200),
        mem_pressure: Some(7),
        ..s(6005.75)
    }); // over total of that sample? none known: kept
    let r = a.add(&s(6006.0)).unwrap();
    // memTotal 100 known for the second, GPU max 200 exceeds it → both dropped.
    assert_eq!((r.gpu_mem, r.gpu_mem_max), (None, None));
    assert_eq!((r.gpu_mem_alloc, r.gpu_mem_alloc_max), (Some(25), Some(30)));
    assert_eq!((r.mem_pressure, r.swap_used), (Some(1), Some(9)));
    r.validate().unwrap();
    let mut m = MinuteAggregator::new();
    m.add(&r);
    let mut r2 = Reading::new(6007.0, 4);
    r2.gpu_mem_alloc = Some(15);
    r2.gpu_mem_alloc_max = Some(40);
    r2.mem_pressure = Some(2);
    r2.swap_used = Some(3);
    m.add(&r2);
    let row = m.add(&Reading::new(6060.0, 4)).unwrap();
    assert_eq!(
        (
            row.gpu_mem_alloc,
            row.gpu_mem_alloc_max,
            row.mem_pressure_max,
            row.swap_used
        ),
        (Some(20), Some(40), Some(2), Some(9))
    );
    row.validate().unwrap();
}

#[test]
fn engine_store_and_pull_replies() {
    let dir = std::env::temp_dir().join(format!("thermo-core-history-{}", accounts::new_uuid()));
    let mut e = ReadingsEngine::new(&dir);
    e.set_disks(vec![DiskSpace::new("SSD", "C:\\", "NTFS", 1000, 300)], 5.0);
    let session = accounts::new_uuid();
    let base = 1_762_869_960.0; // a whole minute
    let mut rows = 0;
    for i in 0..(4 * 130) {
        let t = base + i as f64 * 0.25;
        if e.ingest(&Sample {
            cpu: Some((i % 100) as f64),
            mem_used: Some(1),
            mem_total: Some(2),
            ..s(t)
        })
        .is_some()
        {
            rows += 1;
        }
    }
    assert_eq!(rows, 2);
    let reply = e.samples(None, &session, 10, 1.0);
    reply.validate().unwrap();
    assert_eq!(reply.readings.len(), 10);
    assert_eq!(reply.newest_seq, Some(129));
    let next = e.samples(
        Some(&thermo_wire::ReadingCursor {
            session: session.clone(),
            seq: 125,
        }),
        &session,
        300,
        1.0,
    );
    assert_eq!(
        next.readings.iter().map(|r| r.seq).collect::<Vec<_>>(),
        vec![126, 127, 128, 129]
    );
    let other = e.samples(
        Some(&thermo_wire::ReadingCursor {
            session: accounts::new_uuid(),
            seq: 125,
        }),
        &session,
        300,
        1.0,
    );
    assert!(other.gap && other.readings.len() == 129);
    let minutes = e.minutes(None, 720, 1.0);
    minutes.validate().unwrap();
    assert_eq!(minutes.rows.len(), 2);
    assert_eq!(minutes.rows[0].t, base);
    assert_eq!(minutes.rows[0].seconds, 60);
    assert_eq!(minutes.rows[0].disks.as_ref().unwrap()[0].fs, "NTFS");
    let after = e.minutes(Some(base), 720, 1.0);
    assert_eq!(after.rows.len(), 1);
    let paged = e.minutes(None, 1, 1.0);
    assert!(paged.more && paged.rows.len() == 1);
    assert!(dir
        .join(format!("minutes-{}.jsonl", utc_day(base)))
        .exists());
    e.disks(2.0).validate().unwrap();
    assert!(e.trends().len() >= 13);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn utc_days() {
    assert_eq!(utc_day(0.0), "1970-01-01");
    assert_eq!(utc_day(1_762_869_960.0), "2025-11-11");
    assert_eq!(utc_day(951_782_400.0), "2000-02-29");
    assert_eq!(utc_day(4_102_444_799.0), "2099-12-31");
}

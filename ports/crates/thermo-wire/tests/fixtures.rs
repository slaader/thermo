//! Golden fixtures produced by the Swift encoder (`Tools/gen-wire-fixtures.sh`).
//!
//! * every `<Type>.<variant>.json` decodes, validates and re-encodes to semantically equal JSON;
//! * `validation-cases.json`: Swift's verdict (ok / invalid / version / decode / update error text)
//!   for mutated values, which the Rust validators must reproduce exactly;
//! * `probes.json`: Foundation behaviour the validators depend on (regex, base64, UUID, semver, …).

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use thermo_wire::accounts::AccountRules;
use thermo_wire::updates::{
    os_version, public_key_bytes, valid_url, SemVer, UpdateManifest, UpdatePolicy,
};
use thermo_wire::util::{base64_decode, canonical_uuid, hex, is_control};
use thermo_wire::widget::validate_host_choices;
use thermo_wire::*;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// JSON equality where numbers compare by value (Swift writes `5` and `1e-05`, Rust `5.0` and `1e-5`).
pub fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            match (x.as_u64(), y.as_u64(), x.as_i64(), y.as_i64()) {
                (Some(p), Some(q), _, _) => p == q,
                (_, _, Some(p), Some(q)) => p == q,
                _ => x.as_f64() == y.as_f64(),
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same_json(v, w))
        }
        _ => a == b,
    }
}

fn roundtrip<T: DeserializeOwned + Serialize>(
    name: &str,
    check: impl Fn(&T) -> Result<(), String>,
) -> T {
    let bytes = read(name);
    let value: T =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{name} does not decode: {e}"));
    check(&value).unwrap_or_else(|e| panic!("{name} does not validate: {e}"));
    let original: Value = serde_json::from_slice(&bytes).unwrap();
    let again = serde_json::to_value(&value).unwrap();
    assert!(
        same_json(&original, &again),
        "{name} re-encodes differently:\nswift {original}\nrust  {again}"
    );
    value
}

fn ok(r: Result<(), WireError>) -> Result<(), String> {
    r.map_err(|e| e.to_string())
}

#[test]
fn golden_fixtures_roundtrip() {
    let mut seen = 0;
    for entry in std::fs::read_dir(dir()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if !name.ends_with(".json") || !name.chars().next().unwrap().is_ascii_uppercase() {
            continue;
        }
        seen += 1;
        let ty = name.split('.').next().unwrap();
        match ty {
            "SharedSnapshot" => {
                roundtrip::<SharedSnapshot>(&name, |s| {
                    ok(s.validate(Some("0F8E6C3A-5B1D-4C2E-9A7F-112233445566")))
                });
            }
            "Subscription" => {
                roundtrip::<Subscription>(&name, |s| ok(s.validate()));
            }
            "ServerMessage" => {
                let m = roundtrip::<ServerMessage>(&name, |m| {
                    if let Some(s) = &m.snapshot {
                        ok(s.validate(None))?;
                    }
                    if let Some(h) = &m.history {
                        ok(h.validate(4))?;
                    }
                    m.samples.as_ref().map_or(Ok(()), |x| ok(x.validate()))?;
                    m.minutes.as_ref().map_or(Ok(()), |x| ok(x.validate()))?;
                    m.disks.as_ref().map_or(Ok(()), |x| ok(x.validate()))?;
                    m.update.as_ref().map_or(Ok(()), |x| ok(x.validate()))?;
                    m.signal.as_ref().map_or(Ok(()), |x| ok(x.validate()))
                });
                assert_eq!(m.major, 1);
                assert_eq!(
                    format!("ServerMessage.{}.json", m.kind),
                    name.replace("-minimal", "")
                        .replace("-empty", "")
                        .replace("update-busy", "update")
                        .replace("signal-busy", "signal")
                );
            }
            "CoreHistory" => {
                roundtrip::<CoreHistory>(&name, |h| ok(h.validate(4)));
            }
            "SamplesReply" => {
                roundtrip::<SamplesReply>(&name, |x| ok(x.validate()));
            }
            "MinutesReply" => {
                roundtrip::<MinutesReply>(&name, |x| ok(x.validate()));
            }
            "DisksReply" => {
                roundtrip::<DisksReply>(&name, |x| ok(x.validate()));
            }
            "Reading" => {
                roundtrip::<Reading>(&name, |x| ok(x.validate()));
            }
            "UpdateReply" => {
                roundtrip::<UpdateReply>(&name, |x| ok(x.validate()));
            }
            "SignalReply" => {
                roundtrip::<SignalReply>(&name, |x| ok(x.validate()));
            }
            "SignalRequest" => {
                roundtrip::<SignalRequest>(&name, |x| ok(x.validate()));
            }
            "UpdateManifest" => {
                let m =
                    roundtrip::<UpdateManifest>(&name, |m| m.validate().map_err(|e| e.to_string()));
                UpdateManifest::decode(&read(&name)).unwrap();
                assert_eq!(m.build, 113);
            }
            "UpdateEnvelope" => {
                roundtrip::<thermo_wire::updates::UpdateEnvelope>(&name, |e| {
                    (e.format == "cz.sgdovin.Thermo.update-envelope" && e.signatures.len() == 2)
                        .then_some(())
                        .ok_or_else(|| "envelope".into())
                });
            }
            "UpdatePolicy" => {
                let p = roundtrip::<UpdatePolicy>(&name, |_| Ok(()));
                assert!(p.is_quarantined(112));
            }
            "AccountFile" => {
                roundtrip::<AccountFile>(&name, |x| ok(x.validate()));
            }
            "PeerInvite" => {
                roundtrip::<PeerInvite>(&name, |x| ok(x.validate()));
            }
            "ShareConfig" => {
                roundtrip::<ShareConfig>(&name, |x| ok(x.validate()));
            }
            "WidgetSnapshot" => {
                let w = roundtrip::<WidgetSnapshot>(&name, |x| ok(x.validate()));
                assert!(
                    (w.base.updated_unix() - (784_563_200.25 - 1.5 + 978_307_200.0)).abs() < 1e-6
                );
            }
            "WidgetSample" => {
                roundtrip::<WidgetSample>(&name, |x| ok(x.validate()));
            }
            "WidgetHostChoices" => {
                roundtrip::<Vec<WidgetHostChoice>>(&name, |x| ok(validate_host_choices(x)));
            }
            other => panic!("fixture {name}: no Rust type mapped for {other}"),
        }
    }
    assert!(seen >= 45, "only {seen} fixtures");
}

#[test]
fn minimal_snapshot_omits_optionals_like_swift() {
    let v: Value = serde_json::from_slice(&read("SharedSnapshot.minimal.json")).unwrap();
    let s: SharedSnapshot = serde_json::from_value(v.clone()).unwrap();
    let mine = serde_json::to_value(&s).unwrap();
    let keys = |v: &Value| {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(keys(&v), keys(&mine));
    // Same with Rust's own default.
    let d = SharedSnapshot {
        host: s.host.clone(),
        session: s.session.clone(),
        sample_unix: 1.0,
        cores: s.cores.clone(),
        ..Default::default()
    };
    assert!(same_json(&serde_json::to_value(&d).unwrap(), &v));
}

#[derive(serde::Deserialize)]
struct Case {
    #[serde(rename = "type")]
    ty: String,
    name: String,
    json: String,
    verdict: String,
}

fn verdict<T: DeserializeOwned>(json: &str, check: impl Fn(T) -> Result<(), String>) -> String {
    match serde_json::from_str::<T>(json) {
        Err(_) => "decode".into(),
        Ok(v) => match check(v) {
            Ok(()) => "ok".into(),
            Err(e) => e,
        },
    }
}

#[test]
fn validation_cases_match_swift() {
    let cases: Vec<Case> = serde_json::from_slice(&read("validation-cases.json")).unwrap();
    let host = "0F8E6C3A-5B1D-4C2E-9A7F-112233445566";
    let mut failures = vec![];
    for c in &cases {
        let got = match c.ty.as_str() {
            "SharedSnapshot" => verdict::<SharedSnapshot>(&c.json, |s| {
                let expected = if c.name == "wrong-host" {
                    "11111111-2222-3333-4444-555555555555"
                } else {
                    host
                };
                let expected = if c.name.starts_with("missing-") {
                    None
                } else {
                    Some(expected)
                };
                ok(s.validate(expected))
            }),
            "Subscription" => verdict::<Subscription>(&c.json, |s| ok(s.validate())),
            "Reading" => verdict::<Reading>(&c.json, |s| ok(s.validate())),
            "MinuteRow" => verdict::<MinuteRow>(&c.json, |s| ok(s.validate())),
            "CoreHistory" => verdict::<CoreHistory>(&c.json, |s| ok(s.validate(4))),
            "PeerInvite" => verdict::<PeerInvite>(&c.json, |s| ok(s.validate())),
            "AccountFile" => verdict::<AccountFile>(&c.json, |s| ok(s.validate())),
            "ShareConfig" => verdict::<ShareConfig>(&c.json, |s| ok(s.validate())),
            "UpdateReply" => verdict::<UpdateReply>(&c.json, |s| ok(s.validate())),
            "SignalReply" => verdict::<SignalReply>(&c.json, |s| ok(s.validate())),
            "UpdateManifest" => verdict::<UpdateManifest>(&c.json, |m| {
                m.validate().map_err(|e| format!("update:{e}"))
            }),
            other => panic!("unknown case type {other}"),
        };
        if got != c.verdict {
            failures.push(format!(
                "{}/{}: swift {} rust {}",
                c.ty, c.name, c.verdict, got
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
    assert!(cases.len() > 150, "{}", cases.len());
}

#[derive(serde::Deserialize)]
struct Probe {
    input: String,
    result: String,
}

#[test]
fn foundation_probes_match() {
    let probes: std::collections::BTreeMap<String, Vec<Probe>> =
        serde_json::from_slice(&read("probes.json")).unwrap();
    let b = |x: bool| {
        if x {
            "true".to_string()
        } else {
            "false".to_string()
        }
    };
    let mut failures = vec![];
    for (kind, list) in &probes {
        for p in list {
            let s = p.input.as_str();
            let got = match kind.as_str() {
                "username" => b(AccountRules::valid_username(s)),
                "password" => b(AccountRules::valid_password(s)),
                "label" => b(AccountRules::valid_label(s)),
                "base64" => base64_decode(s).map(|d| hex(&d)).unwrap_or("nil".into()),
                "uuid" => canonical_uuid(s).unwrap_or("nil".into()),
                "semver" => SemVer::parse(s)
                    .map(|v| v.to_string())
                    .unwrap_or("nil".into()),
                "semver-order" => {
                    let (x, y) = s.split_once('<').unwrap();
                    b(SemVer::parse(x).unwrap() < SemVer::parse(y).unwrap())
                }
                "url" => b(valid_url(s)),
                "os" => os_version(s)
                    .map(|(a, b, c)| format!("{a}.{b}.{c}"))
                    .unwrap_or("nil".into()),
                "publickey" => b(public_key_bytes(s).is_some()),
                "stamp" => AccountRecord {
                    username: "a".into(),
                    salt: "".into(),
                    iterations: 1,
                    hash: "".into(),
                    created: s.parse().unwrap(),
                }
                .stamp(),
                "controlCharacters" => {
                    let (lo, hi) = s.split_once('-').unwrap();
                    let (lo, hi) = (
                        u32::from_str_radix(lo, 16).unwrap(),
                        u32::from_str_radix(hi, 16).unwrap(),
                    );
                    b((lo..=hi).filter_map(char::from_u32).all(is_control))
                }
                // Checked in thermo-core (crypto) and thermo-core::accounts (fingerprint).
                "pbkdf2" | "fingerprint" => continue,
                other => panic!("unknown probe {other}"),
            };
            if got != p.result {
                failures.push(format!(
                    "{kind} {:?}: swift {} rust {}",
                    p.input, p.result, got
                ));
            }
        }
    }
    // No control character outside the listed ranges.
    let ranges: Vec<(u32, u32)> = probes["controlCharacters"]
        .iter()
        .map(|p| {
            let (lo, hi) = p.input.split_once('-').unwrap();
            (
                u32::from_str_radix(lo, 16).unwrap(),
                u32::from_str_radix(hi, 16).unwrap(),
            )
        })
        .collect();
    let extra: Vec<u32> = (0..=0x10FFFFu32)
        .filter_map(char::from_u32)
        .filter(|c| is_control(*c))
        .map(|c| c as u32)
        .filter(|v| !ranges.iter().any(|(lo, hi)| (lo..=hi).contains(&v)))
        .collect();
    assert!(
        extra.is_empty(),
        "Rust treats {extra:X?} as control, Foundation does not"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn decode_tolerates_unknown_keys_and_any_number_form() {
    let mut v: Value = serde_json::from_slice(&read("ServerMessage.ready.json")).unwrap();
    v["futureField"] = serde_json::json!({"x": [1, 2]});
    v["serverContinuous"] = serde_json::json!(1.5e3);
    let m: ServerMessage = serde_json::from_value(v).unwrap();
    assert_eq!(m.server_continuous, Some(1500.0));
    // An integer where Swift has a Double.
    let r: Reading = serde_json::from_str(r#"{"seq":1,"t":1762870000,"n":4,"cpu":5}"#).unwrap();
    assert_eq!(r.cpu, Some(5.0));
    // But a float where Swift has an Int is a decode error on both sides.
    assert!(serde_json::from_str::<Reading>(r#"{"seq":1,"t":1,"n":4.5}"#).is_err());
}

/// "signal" (Mac 0.17): the Swift request and replies decode into the Rust types with every field,
/// and a target is only valid on that request type.
#[test]
fn signal_fixtures_decode() {
    let r: Subscription = serde_json::from_slice(&read("Subscription.signal.json")).unwrap();
    r.validate().unwrap();
    assert_eq!(r.kind, "signal");
    assert_eq!(r.cadence_ms, 0);
    let target = r.signal.clone().unwrap();
    assert_eq!(
        (target.pid, target.birth, target.known_action()),
        (4242, 1_763_000_000_123_456, Some(ProcessAction::ForceQuit))
    );
    let mut on_ping = Subscription::of("ping");
    on_ping.signal = Some(target);
    assert_eq!(on_ping.validate(), Err(WireError::Invalid));
    let m: ServerMessage = serde_json::from_slice(&read("ServerMessage.signal.json")).unwrap();
    let reply = m.signal.unwrap();
    assert_eq!(reply.known(), Some(SignalState::Sent));
    assert_eq!(reply.name.as_deref(), Some("ChatGPT"));
    assert_eq!(m.nonce.as_deref(), Some("s1"));
    let busy: ServerMessage =
        serde_json::from_slice(&read("ServerMessage.signal-busy.json")).unwrap();
    assert_eq!(busy.signal.unwrap().known(), Some(SignalState::Busy));
    // An old message without the field still decodes.
    let pong: ServerMessage = serde_json::from_slice(&read("ServerMessage.pong.json")).unwrap();
    assert!(pong.signal.is_none());
}

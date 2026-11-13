//! `AccountCrypto`, tokens and `LoginThrottle` from `Sources/ThermoCore/Accounts.swift` and
//! `Sources/ThermoApp/Sharing.swift`. The record types and rules are `thermo_wire::accounts`.

use ring::rand::{SecureRandom, SystemRandom};
use std::collections::HashMap;
use std::num::NonZeroU32;
pub use thermo_wire::accounts::{AccountFile, AccountRecord, AccountRules, TokenUse};
use thermo_wire::util::{base64_decode, base64_encode, hex};

/// Salt used for the timing-equaliser derivation when the username is unknown.
pub const DUMMY_SALT: [u8; 16] = [0x5a; 16];

/// PBKDF2-HMAC-SHA256, 32-byte key (CommonCrypto `CCKeyDerivationPBKDF`). None for 0 iterations or
/// an empty salt, as in Swift.
pub fn derive(password: &str, salt: &[u8], iterations: i64) -> Option<[u8; 32]> {
    if iterations <= 0 || salt.is_empty() || iterations > u32::MAX as i64 {
        return None;
    }
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(iterations as u32)?,
        salt,
        password.as_bytes(),
        &mut out,
    );
    Some(out)
}

/// Swift `AccountCrypto.record`: None unless the salt has 16 bytes and the username is valid.
pub fn record(
    username: &str,
    password: &str,
    salt: &[u8],
    iterations: i64,
    created: f64,
) -> Option<AccountRecord> {
    if salt.len() != 16 || !AccountRules::valid_username(username) {
        return None;
    }
    let key = derive(password, salt, iterations)?;
    Some(AccountRecord {
        username: username.into(),
        salt: base64_encode(salt),
        iterations,
        hash: hex(&key),
        created,
    })
}

/// Swift `AccountCrypto.verify`. Unknown usernames still pay one full derivation.
pub fn verify(password: &str, record: Option<&AccountRecord>) -> bool {
    let key = record.and_then(|r| {
        base64_decode(&r.salt).and_then(|salt| derive(password, &salt, r.iterations))
    });
    match (record, key) {
        (Some(r), Some(key)) => equal(hex(&key).as_bytes(), r.hash.as_bytes()),
        _ => {
            let _ = derive(password, &DUMMY_SALT, AccountRules::ITERATIONS);
            false
        }
    }
}

/// Constant-time comparison over the longer length.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8 | ((a.len() ^ b.len()) >> 8) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

/// Cryptographically secure random bytes (`SecRandomCopyBytes`).
pub fn random_bytes(n: usize) -> Result<Vec<u8>, ring::error::Unspecified> {
    let mut v = vec![0u8; n];
    SystemRandom::new().fill(&mut v)?;
    Ok(v)
}

/// A random version-4 UUID in Swift's uppercase form.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    SystemRandom::new().fill(&mut b).expect("system random");
    thermo_wire::util::uuid_v4_from_bytes(b)
}

/// Lowercase hex SHA-256 (`PrivateFiles.hash`).
pub fn sha256_hex(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

/// A new sign-in token: (base64 of 32 random bytes for the client, SHA-256 hex stored by the server).
pub fn new_token() -> Result<(String, String), ring::error::Unspecified> {
    let secret = random_bytes(32)?;
    Ok((base64_encode(&secret), sha256_hex(&secret)))
}

/// Hash of a presented token, None unless it is base64 of exactly 32 bytes.
pub fn token_hash(token: &str) -> Option<String> {
    base64_decode(token)
        .filter(|d| d.len() == 32)
        .map(|d| sha256_hex(&d))
}

/// A fresh account record with a random salt and the default 600 000 iterations (`setAccount`).
pub fn new_record(username: &str, password: &str, created: f64) -> Option<AccountRecord> {
    if !AccountRules::valid_username(username) || !AccountRules::valid_password(password) {
        return None;
    }
    record(
        username,
        password,
        &random_bytes(16).ok()?,
        AccountRules::ITERATIONS,
        created,
    )
}

/// Swift `LoginThrottle`: exponential backoff per key (username or address), 1 s … 5 min.
#[derive(Debug, Default, Clone)]
pub struct LoginThrottle {
    entries: HashMap<String, (u32, f64)>,
}

impl LoginThrottle {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn blocked(&self, key: &str, now: f64) -> bool {
        self.entries.get(key).map_or(0.0, |e| e.1) > now
    }
    pub fn retry_after(&self, key: &str, now: f64) -> f64 {
        (self.entries.get(key).map_or(0.0, |e| e.1) - now).max(0.0)
    }
    pub fn failed(&mut self, key: &str, now: f64) {
        let e = self.entries.entry(key.to_string()).or_insert((0, 0.0));
        e.0 += 1;
        e.1 = now + 300f64.min(2f64.powi(e.0.min(10) as i32 - 1));
        if self.entries.len() > 512 {
            self.entries.retain(|_, v| v.1 > now);
        }
    }
    pub fn succeeded(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

/// Swift `Fingerprint.display`: 16 groups of 4 uppercase hex digits.
pub fn fingerprint_display(pin: &str) -> String {
    let chars: Vec<char> = pin.to_uppercase().chars().collect();
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pbkdf2_vectors() {
        assert_eq!(
            hex(&derive("password", b"salt", 1).unwrap()),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        assert_eq!(
            hex(&derive("password", b"salt", 2).unwrap()),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );
        assert!(derive("p", b"", 1).is_none());
        assert!(derive("p", b"s", 0).is_none());
    }
    #[test]
    fn verify_only_right_password() {
        let r = record(
            "homehub",
            "correct horse",
            &[7; 16],
            AccountRules::MINIMUM_ITERATIONS,
            1_800_000_000.123,
        )
        .unwrap();
        assert!(verify("correct horse", Some(&r)));
        assert!(!verify("correct horsE", Some(&r)));
        assert!(!verify("", Some(&r)));
        assert!(!verify("correct horse", None));
        assert!(
            equal(&[1, 2, 3], &[1, 2, 3])
                && !equal(&[1, 2, 3], &[1, 2])
                && !equal(&[1, 2, 3], &[1, 2, 4])
        );
        assert!(record("Bad", "x", &[7; 16], 100_000, 1.0).is_none());
        assert!(record("ok", "x", &[7; 15], 100_000, 1.0).is_none());
    }
    #[test]
    fn throttle_backs_off() {
        let mut t = LoginThrottle::new();
        t.failed("u:x", 100.0);
        assert!(t.blocked("u:x", 100.5) && !t.blocked("u:x", 101.0));
        t.failed("u:x", 101.0);
        assert!((t.retry_after("u:x", 101.0) - 2.0).abs() < 1e-9);
        for _ in 0..20 {
            t.failed("u:x", 200.0);
        }
        assert!((t.retry_after("u:x", 200.0) - 300.0).abs() < 1e-9);
        t.succeeded("u:x");
        assert!(!t.blocked("u:x", 200.0));
    }
    #[test]
    fn tokens() {
        let (token, hash) = new_token().unwrap();
        assert_eq!(token_hash(&token).unwrap(), hash);
        assert_eq!(hash.len(), 64);
        assert!(token_hash("AAAA").is_none());
        assert_eq!(fingerprint_display("abcd1234"), "ABCD 1234");
        assert!(thermo_wire::util::is_uuid(&new_uuid()));
    }
}

//! Mirror of the pure parts of `Sources/ThermoCore/Accounts.swift`: the `accounts.json` records and
//! `AccountRules`. Key derivation, verification, tokens and the login throttle are in
//! `thermo-core::accounts`.

use crate::util::{base64_decode, has_control};
use crate::WireError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Swift `AccountRecord`: PBKDF2-HMAC-SHA256 of the password, 32-byte key as lowercase hex.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub username: String,
    /// Base64 of 16 random bytes.
    pub salt: String,
    pub iterations: i64,
    pub hash: String,
    /// Unix seconds.
    pub created: f64,
}

impl AccountRecord {
    /// Tokens carry this stamp, so a password change or re-created account invalidates older tokens.
    pub fn stamp(&self) -> String {
        ((self.created * 1000.0).round() as i64).to_string()
    }
}

/// Swift `AccountFile` (`Sharing/accounts.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountFile {
    pub major: i64,
    pub accounts: Vec<AccountRecord>,
}

impl Default for AccountFile {
    fn default() -> Self {
        AccountFile {
            major: 1,
            accounts: vec![],
        }
    }
}

impl AccountFile {
    pub const LIMIT: usize = 32;
    pub fn validate(&self) -> Result<(), WireError> {
        let names: HashSet<&str> = self.accounts.iter().map(|a| a.username.as_str()).collect();
        if self.major != 1
            || self.accounts.len() > Self::LIMIT
            || names.len() != self.accounts.len()
        {
            return Err(WireError::Invalid);
        }
        for a in &self.accounts {
            let ok = AccountRules::valid_username(&a.username)
                && (AccountRules::MINIMUM_ITERATIONS..=10_000_000).contains(&a.iterations)
                && base64_decode(&a.salt).is_some_and(|s| s.len() == 16)
                && a.hash.len() == 64
                && a.hash
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                && a.created.is_finite()
                && a.created > 0.0;
            if !ok {
                return Err(WireError::Invalid);
            }
        }
        Ok(())
    }
    pub fn record(&self, username: &str) -> Option<&AccountRecord> {
        self.accounts.iter().find(|a| a.username == username)
    }
}

/// One token of an account + label (Swift `AccountRules.TokenUse`).
#[derive(Debug, Clone, PartialEq)]
pub struct TokenUse {
    pub hash: String,
    /// Where it was last used from since the app started; None = not seen since start.
    pub address: Option<String>,
    /// Unix seconds, 0 = never recorded.
    pub last_seen: f64,
}

/// Swift `AccountRules`.
pub struct AccountRules;

impl AccountRules {
    pub const ITERATIONS: i64 = 600_000;
    pub const MINIMUM_ITERATIONS: i64 = 100_000;
    pub const TOKENS_PER_LABEL: usize = 4;

    /// `^[a-z0-9][a-z0-9_.-]{0,31}$` (as `String.range(of:options:.regularExpression)` applies it:
    /// a trailing newline is not accepted, see the probe fixture).
    pub fn valid_username(s: &str) -> bool {
        let b = s.as_bytes();
        !b.is_empty()
            && b.len() <= 32
            && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
            && b[1..].iter().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-')
            })
    }
    pub fn valid_password(p: &str) -> bool {
        (8..=256).contains(&p.len()) && !p.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
    }
    pub fn valid_label(s: &str) -> bool {
        !s.is_empty() && s.len() <= 64 && !s.contains(':') && !has_control(s)
    }
    /// Label stored next to a token hash in `ShareConfig.clients`.
    pub fn token_tag(record: &AccountRecord, label: &str) -> String {
        format!("acct:{}:{}:{}", record.username, record.stamp(), label)
    }
    /// `(username, stamp, label)` of an account token tag; None for legacy pairing labels.
    pub fn parse_tag(tag: &str) -> Option<(String, String, String)> {
        let rest = tag.strip_prefix("acct:")?;
        let parts: Vec<&str> = rest.splitn(3, ':').collect();
        (parts.len() == 3).then(|| (parts[0].into(), parts[1].into(), parts[2].into()))
    }
    /// The tokens of one account + label that a new sign-in from `address` replaces: its own older
    /// tokens (same address, or not seen since start) and, of the tokens in use from other addresses,
    /// all but the `keep - 1` most recently seen.
    pub fn replaced_tokens(same_label: &[TokenUse], address: &str, keep: usize) -> HashSet<String> {
        let mut replaced: HashSet<String> = same_label
            .iter()
            .filter(|t| t.address.as_deref().is_none_or(|a| a == address))
            .map(|t| t.hash.clone())
            .collect();
        let mut others: Vec<&TokenUse> = same_label
            .iter()
            .filter(|t| !replaced.contains(&t.hash))
            .collect();
        others.sort_by(|a, b| {
            if a.last_seen == b.last_seen {
                a.hash.cmp(&b.hash)
            } else {
                b.last_seen
                    .partial_cmp(&a.last_seen)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }
        });
        for t in others.into_iter().skip(keep.saturating_sub(1)) {
            replaced.insert(t.hash.clone());
        }
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rec(created: f64) -> AccountRecord {
        AccountRecord {
            username: "homehub".into(),
            salt: "AAAAAAAAAAAAAAAAAAAAAA==".into(),
            iterations: 600_000,
            hash: "0".repeat(64),
            created,
        }
    }
    #[test]
    fn rules() {
        assert!(AccountRules::valid_username("homehub"));
        assert!(AccountRules::valid_username("a"));
        assert!(!AccountRules::valid_username("-a"));
        assert!(!AccountRules::valid_username("Home"));
        assert!(!AccountRules::valid_username(&"a".repeat(33)));
        assert!(AccountRules::valid_username(&"a".repeat(32)));
        assert!(AccountRules::valid_password("12345678"));
        assert!(!AccountRules::valid_password("1234567"));
        assert!(!AccountRules::valid_password("1234567\t8"));
        assert!(AccountRules::valid_label("Thermo studio"));
        assert!(!AccountRules::valid_label("a:b"));
        assert!(!AccountRules::valid_label(""));
    }
    #[test]
    fn tags() {
        let r = rec(1762600000.1234);
        assert_eq!(r.stamp(), "1762600000123");
        let tag = AccountRules::token_tag(&r, "Mac: mini");
        assert_eq!(tag, "acct:homehub:1762600000123:Mac: mini");
        assert_eq!(
            AccountRules::parse_tag(&tag),
            Some(("homehub".into(), "1762600000123".into(), "Mac: mini".into()))
        );
        assert_eq!(AccountRules::parse_tag("Párování"), None);
        assert_eq!(AccountRules::parse_tag("acct:a:b"), None);
    }
    #[test]
    fn replaced() {
        let t = |h: &str, a: Option<&str>, s: f64| TokenUse {
            hash: h.into(),
            address: a.map(Into::into),
            last_seen: s,
        };
        let list = [
            t("a", Some("10.0.0.1"), 5.0),
            t("b", None, 9.0),
            t("c", Some("10.0.0.2"), 8.0),
            t("d", Some("10.0.0.3"), 7.0),
            t("e", Some("10.0.0.4"), 6.0),
            t("f", Some("10.0.0.5"), 6.0),
        ];
        let r = AccountRules::replaced_tokens(&list, "10.0.0.1", 4);
        // a (same address) and b (unseen) always; of c,d,e,f keep the 3 most recent (c,d,e by hash tie-break).
        let mut v: Vec<_> = r.into_iter().collect();
        v.sort();
        assert_eq!(v, vec!["a", "b", "f"]);
    }
}

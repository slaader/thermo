//! Settings → Users & devices (Swift `AccountOverview` and `ShareHub.accountsOverview` in
//! `Sources/ThermoApp/Sharing.swift`): accounts with the devices (tokens) signed in with them, each
//! device's last-seen time and live connections, and tokens that belong to no account.
//!
//! Pure function of the files plus the running server's activity, so the CLI can print the same
//! table (`thermo accounts list --devices` or similar) from `accounts.json` + `config.json` alone
//! (pass empty `seen`/`live` maps; `config.tokenSeen` still gives last-seen times).

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use thermo_wire::{AccountFile, AccountRules, ShareConfig};

/// One device = one token in `config.clients`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceOverview {
    pub token_hash: String,
    /// The label the device signed in with (e.g. `thermo-studio`, `homehub`).
    pub label: String,
    /// Unix seconds; None = never seen.
    pub last_seen: Option<f64>,
    /// Remote addresses of its live connections; empty = not connected now.
    pub addresses: Vec<String>,
    /// Why an orphan has no account: `pairing` (a 0.7 pairing file) or `removed:<username>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl DeviceOverview {
    pub fn connected(&self) -> bool {
        !self.addresses.is_empty()
    }
}

/// One account, or (`orphan`) the group of tokens without an account (username empty).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOverview {
    pub username: String,
    /// Unix seconds (0 for the orphan group).
    pub created: f64,
    pub devices: Vec<DeviceOverview>,
    pub orphan: bool,
}

/// Swift `accountsOverview`: accounts sorted by name, each with the tokens whose tag names it with the
/// current stamp (sorted by label); remaining tokens grouped last as orphans.
pub fn account_overview(
    file: &AccountFile,
    config: &ShareConfig,
    seen: &HashMap<String, f64>,
    live: &HashMap<String, Vec<String>>,
) -> Vec<AccountOverview> {
    let device = |key: &str, label: &str, note: Option<String>| {
        let mut addresses: Vec<String> = live.get(key).cloned().unwrap_or_default();
        addresses.sort();
        addresses.dedup();
        DeviceOverview {
            token_hash: key.to_string(),
            label: label.to_string(),
            last_seen: seen
                .get(key)
                .copied()
                .or_else(|| config.token_seen.as_ref().and_then(|t| t.get(key).copied())),
            addresses,
            note,
        }
    };
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut accounts: Vec<_> = file.accounts.iter().collect();
    accounts.sort_by(|a, b| a.username.cmp(&b.username));
    let mut list: Vec<AccountOverview> = accounts
        .into_iter()
        .map(|a| {
            let mut devices: Vec<DeviceOverview> = config
                .clients
                .iter()
                .filter_map(|(key, tag)| {
                    let (user, stamp, label) = AccountRules::parse_tag(tag)?;
                    (user == a.username && stamp == a.stamp()).then(|| {
                        claimed.insert(key.as_str());
                        device(key, &label, None)
                    })
                })
                .collect();
            devices.sort_by(|x, y| x.label.cmp(&y.label));
            AccountOverview {
                username: a.username.clone(),
                created: a.created,
                devices,
                orphan: false,
            }
        })
        .collect();
    let mut orphans: Vec<DeviceOverview> = config
        .clients
        .iter()
        .filter(|(k, _)| !claimed.contains(k.as_str()))
        .map(|(key, tag)| match AccountRules::parse_tag(tag) {
            Some((user, _, label)) => device(key, &label, Some(format!("removed:{user}"))),
            None => device(key, tag, Some("pairing".into())),
        })
        .collect();
    orphans.sort_by(|x, y| x.label.cmp(&y.label));
    if !orphans.is_empty() {
        list.push(AccountOverview {
            username: String::new(),
            created: 0.0,
            devices: orphans,
            orphan: true,
        });
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_grouped_by_account_and_stamp() {
        let a = crate::accounts::new_record("homehub", "password1", 1_700_000_000.0).unwrap();
        let b = crate::accounts::new_record("studio", "password2", 1_700_000_100.0).unwrap();
        let file = AccountFile {
            major: 1,
            accounts: vec![b.clone(), a.clone()],
        };
        let mut config = ShareConfig::new("0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into());
        let h = |c: char| c.to_string().repeat(64);
        config
            .clients
            .insert(h('a'), AccountRules::token_tag(&a, "hub"));
        config
            .clients
            .insert(h('b'), AccountRules::token_tag(&b, "thermo-studio"));
        config
            .clients
            .insert(h('c'), "acct:studio:1:old-stamp".into());
        config.clients.insert(h('d'), "Párování 1. 1. 2026".into());
        let mut seen_saved = std::collections::BTreeMap::new();
        seen_saved.insert(h('a'), 10.0);
        config.token_seen = Some(seen_saved);
        let live = HashMap::from([(h('b'), vec!["192.168.50.151".to_string()])]);
        let seen = HashMap::from([(h('b'), 20.0)]);
        let o = account_overview(&file, &config, &seen, &live);
        assert_eq!(o.len(), 3);
        assert_eq!(o[0].username, "homehub");
        assert_eq!(o[0].devices[0].label, "hub");
        assert_eq!(o[0].devices[0].last_seen, Some(10.0));
        assert!(o[1].devices[0].connected() && o[1].devices[0].last_seen == Some(20.0));
        assert!(o[2].orphan);
        let notes: Vec<_> = o[2]
            .devices
            .iter()
            .map(|d| d.note.clone().unwrap())
            .collect();
        assert!(
            notes.contains(&"removed:studio".to_string()) && notes.contains(&"pairing".to_string())
        );
    }
}

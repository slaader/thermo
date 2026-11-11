//! Mirror of `ShareConfig` in `Sources/ThermoApp/Sharing.swift` (`Sharing/config.json`).

use crate::models::{is_lower_hex64, PeerInvite};
use crate::util::is_uuid;
use crate::WireError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Swift `ShareConfig`. All keys but `tokenSeen` are required on decode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareConfig {
    #[serde(rename = "hostID")]
    pub host_id: String,
    pub enabled: bool,
    /// SHA-256(token) hex → label (`acct:<user>:<stamp>:<label>` or a legacy pairing label).
    pub clients: BTreeMap<String, String>,
    pub peers: Vec<PeerInvite>,
    /// Last sign-in or reconnect per token hash (Unix seconds), since 0.8.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_seen: Option<BTreeMap<String, f64>>,
}

impl ShareConfig {
    /// A fresh configuration with the given host UUID (Swift: `UUID().uuidString`).
    pub fn new(host_id: String) -> Self {
        ShareConfig {
            host_id,
            enabled: false,
            clients: BTreeMap::new(),
            peers: vec![],
            token_seen: None,
        }
    }

    /// The checks `PrivateFiles.load` applies after decoding.
    pub fn validate(&self) -> Result<(), WireError> {
        let seen = self.token_seen.as_ref();
        let ok = is_uuid(&self.host_id)
            && self.clients.len() <= 32
            && seen.map_or(0, |s| s.len()) <= 64
            && seen.is_none_or(|s| s.values().all(|v| v.is_finite() && *v >= 0.0))
            && self.peers.len() <= 15
            && self
                .peers
                .iter()
                .map(|p| &p.host_id)
                .collect::<HashSet<_>>()
                .len()
                == self.peers.len()
            && self
                .clients
                .iter()
                .all(|(k, v)| is_lower_hex64(k) && v.len() <= 256);
        if !ok {
            return Err(WireError::Invalid);
        }
        for p in &self.peers {
            p.validate()?;
            if p.host_id == self.host_id {
                return Err(WireError::Invalid);
            }
        }
        Ok(())
    }

    /// `PrivateFiles.save` normalisation: seen times live and die with their tokens.
    pub fn normalized_for_save(&self) -> ShareConfig {
        let mut c = self.clone();
        if let Some(seen) = &mut c.token_seen {
            seen.retain(|k, _| self.clients.contains_key(k));
            if seen.is_empty() {
                c.token_seen = None;
            }
        }
        c
    }
}

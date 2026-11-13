//! Other Thermo hosts this PC watches (`ShareConfig.peers`), port of `setupPeers` / `subscribePeer` /
//! `refreshAge` in `Sources/ThermoApp/HostsUI.swift`: one reconnecting [`RemotePeer`] per saved host,
//! subscribed live (250 ms) while a visible window shows that host and at the widget cadence (30 s)
//! otherwise; the newest validated snapshot, its age and the connection state per host.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thermo_core::clock::continuous_now;
use thermo_share::{PeerEvent, PeerRequester, RemoteEvent, RemotePeer};
use thermo_wire::{CoreHistory, OwnerIdentity, PeerInvite, SharedSnapshot};

#[derive(Default)]
pub struct HostState {
    pub snapshot: Option<SharedSnapshot>,
    /// Continuous time it arrived and its age then (remote clock mapped by ping).
    pub received: f64,
    pub age: f64,
    pub snapshots: u64,
    pub state_cs: String,
    pub state_en: String,
    pub connected: bool,
    pub signed_out: bool,
    pub app_version: Option<String>,
    pub app_build: Option<i64>,
    pub history: HashMap<i64, CoreHistory>,
}

/// [`Remotes::facts`].
#[derive(Debug, Clone, PartialEq)]
pub struct HostFacts {
    pub name: String,
    /// `HostInfo.os` of its newest snapshot (None before the first one).
    pub os: Option<String>,
    /// From the connection's `ready` reply.
    pub version: Option<String>,
    pub build: Option<i64>,
    /// Connected, with a snapshot in the last 80 s (the Mac's rule in the update center).
    pub online: bool,
}

struct Slot {
    invite: PeerInvite,
    peer: RemotePeer,
    state: Arc<Mutex<HostState>>,
    /// Last subscription sent (selection, active, core).
    sent: Option<(Option<OwnerIdentity>, bool, Option<i64>)>,
}

pub struct Remotes {
    rt: tokio::runtime::Handle,
    slots: Mutex<HashMap<String, Slot>>,
}

impl Remotes {
    pub fn new(rt: tokio::runtime::Handle) -> Arc<Remotes> {
        Arc::new(Remotes {
            rt,
            slots: Mutex::new(HashMap::new()),
        })
    }

    /// Starts peers for new or changed invites and stops removed ones (Swift `setupPeers`).
    pub fn sync(&self, peers: &[PeerInvite]) {
        let mut slots = self.slots.lock().unwrap();
        slots.retain(|id, slot| {
            let keep = peers.iter().any(|p| p == &slot.invite && &p.host_id == id);
            if !keep {
                slot.peer.stop();
            }
            keep
        });
        for invite in peers {
            if slots.contains_key(&invite.host_id) {
                continue;
            }
            let _guard = self.rt.enter();
            let (peer, mut events) = RemotePeer::start(invite.clone());
            let state = Arc::new(Mutex::new(HostState {
                state_cs: "Připojování…".into(),
                state_en: "Connecting…".into(),
                ..Default::default()
            }));
            let st = state.clone();
            let name = invite.name.clone();
            self.rt.spawn(async move {
                while let Some(e) = events.recv().await {
                    let mut s = st.lock().unwrap();
                    match e {
                        PeerEvent::Connected { app_version, app_build } => {
                            crate::log(&format!("remote host {name}: connected (Thermo {app_version:?} build {app_build:?})"));
                            s.connected = true;
                            s.app_version = app_version;
                            s.app_build = app_build;
                            s.state_cs = "Připojeno".into();
                            s.state_en = "Connected".into();
                        }
                        PeerEvent::Offline { reason, retry } => {
                            if s.connected || s.snapshots == 0 {
                                crate::log(&format!("remote host {name}: offline ({reason}), retry in {retry:.0} s"));
                            }
                            s.connected = false;
                            s.state_cs = format!("Nedostupný ({reason}); další pokus za {retry:.0} s");
                            s.state_en = format!("Unreachable ({reason}); retrying in {retry:.0} s");
                        }
                        PeerEvent::SignedOut => {
                            crate::log(&format!("remote host {name}: signed out by the host"));
                            s.connected = false;
                            s.signed_out = true;
                            s.state_cs = "Odhlášeno hostitelem – přidej ho znovu s heslem".into();
                            s.state_en = "Signed out by the host – add it again with a password".into();
                        }
                        PeerEvent::Event(RemoteEvent::Snapshot { snapshot, age }) => {
                            s.snapshot = Some(*snapshot);
                            s.received = continuous_now();
                            s.age = age;
                            s.snapshots += 1;
                            if s.snapshots == 1 {
                                crate::log(&format!("remote host {name}: first snapshot"));
                            }
                        }
                        PeerEvent::Event(RemoteEvent::History(h)) => {
                            s.history.insert(h.core, h);
                        }
                        PeerEvent::Event(_) => {}
                    }
                }
                crate::log(&format!("remote host {name}: peer stopped"));
            });
            slots.insert(
                invite.host_id.clone(),
                Slot {
                    invite: invite.clone(),
                    peer,
                    state,
                    sent: None,
                },
            );
        }
    }

    /// Live (250 ms) while shown, widget cadence otherwise; the selected process and core.
    pub fn subscribe(
        &self,
        host: &str,
        selection: Option<OwnerIdentity>,
        active: bool,
        core: Option<i64>,
    ) {
        let mut slots = self.slots.lock().unwrap();
        for (id, slot) in slots.iter_mut() {
            let want = if id == host {
                (selection.clone(), active, core)
            } else {
                (None, false, None)
            };
            if slot.sent.as_ref() != Some(&want) {
                if slot.sent.as_ref().map(|w| w.1) != Some(want.1) {
                    crate::log(&format!(
                        "remote host {}: {}",
                        slot.invite.name,
                        if want.1 {
                            "live (250 ms)"
                        } else {
                            "widget cadence (30 s)"
                        }
                    ));
                }
                slot.peer.subscribe(want.0.clone(), want.1, want.2);
                slot.sent = Some(want);
            }
        }
    }

    fn state(&self, host: &str) -> Option<Arc<Mutex<HostState>>> {
        self.slots
            .lock()
            .unwrap()
            .get(host)
            .map(|s| s.state.clone())
    }

    /// The host's newest snapshot as UI JSON, with its age now and the connection state
    /// (`portStatus`, like the Mac's "<state> · stáří n s").
    pub fn snapshot_json(&self, host: &str) -> Option<Value> {
        let st = self.state(host)?;
        let s = st.lock().unwrap();
        let snap = s.snapshot.as_ref()?;
        let mut v = serde_json::to_value(snap).ok()?;
        let age = s.age + (continuous_now() - s.received).max(0.0);
        v["portStatus"] = json!({
            "source": "remote", "remoteAge": age, "connected": s.connected,
            "state": s.state_cs, "stateEn": s.state_en,
            "appVersion": s.app_version, "appBuild": s.app_build,
        });
        Some(v)
    }

    /// What a window shows for a selected host that has not delivered a snapshot (yet): its name
    /// and connection state, no measurements (Mac `selectHost`: `remoteSnapshots[id] ?? Snapshot()`;
    /// review finding 7). The UI replaces the previous host's dashboard with this.
    pub fn pending_json(&self, host: &str) -> Value {
        let name = self
            .slots
            .lock()
            .unwrap()
            .get(host)
            .map(|s| s.invite.name.clone())
            .unwrap_or_default();
        let (cs, en) = match self.state(host) {
            Some(st) => {
                let s = st.lock().unwrap();
                (s.state_cs.clone(), s.state_en.clone())
            }
            None => ("Připojování…".to_string(), "Connecting…".to_string()),
        };
        json!({
            "pending": true,
            "host": {"id": host, "name": name},
            "portStatus": {"source": "remote", "state": cs, "stateEn": en},
        })
    }

    /// The selected host's snapshot, or its pending state: never another host's data.
    pub fn shown_json(&self, host: &str) -> Value {
        self.snapshot_json(host)
            .unwrap_or_else(|| self.pending_json(host))
    }

    /// A request handle for a saved host (the "update" and "signal" requests).
    pub fn requester(&self, host: &str) -> Option<PeerRequester> {
        self.slots
            .lock()
            .unwrap()
            .get(host)
            .map(|s| s.peer.requester())
    }

    /// What the process menu and the update center need to know about a saved host now.
    pub fn facts(&self, host: &str) -> Option<HostFacts> {
        let slots = self.slots.lock().unwrap();
        let slot = slots.get(host)?;
        let s = slot.state.lock().unwrap();
        let recent = s.snapshot.is_some() && continuous_now() - s.received < 80.0;
        Some(HostFacts {
            name: slot.invite.name.clone(),
            os: s.snapshot.as_ref().map(|x| x.host.os.clone()),
            version: s.app_version.clone(),
            build: s.app_build,
            online: s.connected && recent,
        })
    }

    pub fn core_history(&self, host: &str, core: i64) -> Option<CoreHistory> {
        let st = self.state(host)?;
        let s = st.lock().unwrap();
        s.history.get(&core).cloned()
    }

    /// One line per host for Settings → Hosts.
    pub fn list(&self, peers: &[PeerInvite], en: bool) -> Vec<Value> {
        peers
            .iter()
            .map(|p| {
                let st = self.state(&p.host_id);
                let (state, connected, version, build, age) = match &st {
                    Some(st) => {
                        let s = st.lock().unwrap();
                        let age = s
                            .snapshot
                            .as_ref()
                            .map(|_| s.age + (continuous_now() - s.received).max(0.0));
                        (
                            if en {
                                s.state_en.clone()
                            } else {
                                s.state_cs.clone()
                            },
                            s.connected,
                            s.app_version.clone(),
                            s.app_build,
                            age,
                        )
                    }
                    None => (String::new(), false, None, None, None),
                };
                json!({
                    "hostID": p.host_id, "name": p.name, "hostname": p.hostname, "port": p.port,
                    "pin": p.pin, "state": state, "connected": connected,
                    "appVersion": version, "appBuild": build, "age": age,
                })
            })
            .collect()
    }

    /// Statistics for the headless stream test (`--host-live`).
    pub fn stats(&self, host: &str) -> Option<(u64, Option<SharedSnapshot>, f64, bool)> {
        let st = self.state(host)?;
        let s = st.lock().unwrap();
        Some((s.snapshots, s.snapshot.clone(), s.age, s.connected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding 7: a saved host that never delivered a snapshot shows its own pending state —
    /// never the previous host's measurements — and so does every newly opened window.
    #[test]
    fn selected_host_without_data_is_pending() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let r = Remotes::new(rt.handle().clone());
        let unreachable = PeerInvite {
            major: 1,
            host_id: "FD4E8D33-F145-4F22-B390-29F0FBBDA878".into(),
            name: "studio".into(),
            hostname: "127.0.0.1".into(),
            pin: "a".repeat(64),
            token: thermo_core::accounts::new_token().unwrap().0,
            port: 1,
        };
        r.sync(std::slice::from_ref(&unreachable));
        // Before the fix the sampler sent only this, i.e. nothing, and the old dashboard stayed.
        assert!(r.snapshot_json(&unreachable.host_id).is_none());
        let v = r.shown_json(&unreachable.host_id);
        assert_eq!(v["pending"], json!(true));
        assert_eq!(v["host"]["name"], json!("studio"));
        assert_eq!(v["host"]["id"], json!(unreachable.host_id));
        assert!(
            v.get("cores").is_none() && v.get("processes").is_none(),
            "no measurements"
        );
        assert_eq!(v["portStatus"]["source"], json!("remote"));
        // A host not started yet (just added) is pending too.
        let other = r.shown_json("0F8E6C3A-5B1D-4C2E-9A7F-112233445566");
        assert_eq!(other["pending"], json!(true));
        // Once the peer gave up connecting the state says so.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let v = r.shown_json(&unreachable.host_id);
            if v["portStatus"]["stateEn"]
                .as_str()
                .is_some_and(|s| s.starts_with("Unreachable"))
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("no unreachable state");
    }
}

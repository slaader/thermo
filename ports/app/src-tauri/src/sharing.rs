//! This PC's sharing (Swift `ShareHub` as used by `AppDelegate`): the TLS share server on 49286 fed
//! from the local [`HostModel`], connection accounts and their devices (Settings → Users & devices),
//! and the hosts this PC watches (Settings → Hosts: add with the fingerprint confirmation, remove).
//!
//! Files: `%APPDATA%\Thermo\Sharing` (`config.json`, `accounts.json` + lock, `identity-v4`) through
//! [`PrivateDir`], whose protected-DACL rules (review rounds 1–3) apply to every read and write.
//! While the server runs it owns `config.json` ([`ShareServer::modify_config`]); otherwise this
//! module writes it directly.

use crate::adapter::HostModel;
use crate::local::Control;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thermo_core::clock::continuous_now;
use thermo_core::private_files::PrivateDir;
use thermo_share::{ServerOptions, ShareServer, ShareSource};
use thermo_wire::{
    AccountRules, CoreHistory, DisksReply, MinutesReply, OwnerIdentity, PeerInvite, ReadingCursor,
    SamplesReply, ShareConfig, UpdateReply, UpdateState,
};

/// Sent in `ready` and update replies. The Windows app has no build number on the Mac's scale yet
/// (phase 3 decides it), so none is sent: a Mac then asks this PC in "Update all Macs" and is told
/// updates are not set up here.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Data for the server (called on tokio's blocking pool).
struct Source {
    model: Arc<Mutex<HostModel>>,
    control: Arc<Control>,
    selections: Arc<Mutex<Vec<OwnerIdentity>>>,
    live: Arc<AtomicBool>,
}

impl ShareSource for Source {
    fn history(&self, core: usize) -> Option<CoreHistory> {
        let m = self.model.lock().ok()?;
        (core < m.cores()).then(|| m.core_history(core))
    }
    fn supports_pull(&self) -> bool {
        true
    }
    fn samples(&self, after: Option<&ReadingCursor>, max: usize) -> Option<SamplesReply> {
        Some(self.model.lock().ok()?.samples(after, max))
    }
    fn minutes(&self, after: Option<f64>, max: usize) -> Option<MinutesReply> {
        Some(self.model.lock().ok()?.minutes(after, max))
    }
    fn disks(&self) -> Option<DisksReply> {
        Some(self.model.lock().ok()?.disks_reply())
    }
    /// "Update all Macs" from a Mac: the Windows updater is phase 3, so this answers exactly what a
    /// Mac without a feed or trusted key answers (`unconfigured`), with a reason.
    fn update(&self) -> Option<UpdateReply> {
        Some(UpdateReply::new(
            UpdateState::Unconfigured,
            Some(APP_VERSION.into()),
            None,
            None,
            Some("Thermo for Windows cannot update itself yet (not supported yet).".into()),
        ))
    }
    fn selection_changed(&self, owners: Vec<OwnerIdentity>) {
        if let Ok(mut s) = self.selections.lock() {
            *s = owners;
        }
    }
    fn demand_changed(&self, live: bool) {
        self.live.store(live, Ordering::SeqCst);
        self.control.set_remote(live);
    }
}

pub struct Sharing {
    rt: tokio::runtime::Handle,
    pub private: PrivateDir,
    model: Arc<Mutex<HostModel>>,
    control: Arc<Control>,
    server: Mutex<Option<ShareServer>>,
    /// Wanted state (config.enabled); the server starts once the local model has its topology.
    enabled: AtomicBool,
    starting: AtomicBool,
    selections: Arc<Mutex<Vec<OwnerIdentity>>>,
    live: Arc<AtomicBool>,
    pub extended_sources: AtomicBool,
    last_shared: Mutex<f64>,
    pub published: AtomicU64,
    pub last_error: Mutex<Option<String>>,
    /// Listening address (default `[::]:49286`); tests bind a free loopback port.
    pub bind: Mutex<Option<std::net::SocketAddr>>,
}

impl Sharing {
    pub fn new(
        rt: tokio::runtime::Handle,
        private: PrivateDir,
        model: Arc<Mutex<HostModel>>,
        control: Arc<Control>,
        enabled: bool,
        extended: bool,
    ) -> Arc<Sharing> {
        Arc::new(Sharing {
            rt,
            private,
            model,
            control,
            server: Mutex::new(None),
            enabled: AtomicBool::new(enabled),
            starting: AtomicBool::new(false),
            selections: Arc::new(Mutex::new(vec![])),
            live: Arc::new(AtomicBool::new(false)),
            extended_sources: AtomicBool::new(extended),
            last_shared: Mutex::new(0.0),
            published: AtomicU64::new(0),
            last_error: Mutex::new(None),
            bind: Mutex::new(None),
        })
    }

    pub fn running(&self) -> bool {
        self.server.lock().map(|s| s.is_some()).unwrap_or(false)
    }
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// The configuration as the server holds it, or from disk.
    pub fn config(&self) -> Result<ShareConfig, String> {
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            return Ok(s.config());
        }
        self.private.load_config().map_err(|e| e.to_string())
    }

    fn change_config(
        &self,
        change: impl FnOnce(&mut ShareConfig) -> bool,
    ) -> Result<ShareConfig, String> {
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            return s.modify_config(change);
        }
        self.private.prepare().map_err(|e| e.to_string())?;
        let mut c = self.private.load_config().map_err(|e| e.to_string())?;
        if !change(&mut c) {
            return Err("change refused".into());
        }
        c.validate().map_err(|e| e.to_string())?;
        self.private.save_config(&c).map_err(|e| e.to_string())?;
        Ok(c)
    }

    /// Called after every local sample (feed thread): starts the server when wanted and possible,
    /// and publishes like the Mac (`publishShared` + the `onShared` gate): every sample while a
    /// live viewer watches, otherwise once a second, and only the first 24 or one per 30 s.
    pub fn after_sample(self: &Arc<Self>) {
        if self.enabled() && !self.running() && !self.starting.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            self.rt.spawn(async move {
                if let Err(e) = me.start_server().await {
                    crate::log(&format!("sharing: server start failed: {e}"));
                    if let Ok(mut l) = me.last_error.lock() {
                        *l = Some(e);
                    }
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
                me.starting.store(false, Ordering::SeqCst);
            });
        }
        let fast = self.live.load(Ordering::SeqCst);
        let selections = self
            .selections
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let extended = self.extended_sources.load(Ordering::SeqCst);
        let shared = {
            let Ok(mut m) = self.model.lock() else { return };
            let hz = m.hz.max(1) as u64;
            let seq = m.snapshot_sequence();
            if !fast && seq % hz != 0 {
                return;
            }
            let now = continuous_now();
            let last = *self.last_shared.lock().unwrap();
            if !(fast || seq <= 24 || now - last >= 30.0) {
                return;
            }
            let invalid_before = m.invalid;
            let s = m.shared(&selections, extended);
            if m.invalid != invalid_before && (m.invalid == 1 || m.invalid % 240 == 0) {
                crate::log(&format!(
                    "sharing: snapshot failed validation ({} so far): {}",
                    m.invalid,
                    m.last_invalid
                        .as_deref()
                        .unwrap_or("")
                        .chars()
                        .take(400)
                        .collect::<String>()
                ));
            }
            *self.last_shared.lock().unwrap() = now;
            s
        };
        if let Some(s) = shared {
            if let Some(server) = self.server.lock().unwrap().as_ref() {
                server.publish(s);
                self.published.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    async fn start_server(self: &Arc<Self>) -> Result<(), String> {
        let name = {
            let m = self.model.lock().map_err(|e| e.to_string())?;
            if !m.has_host() {
                return Err("no local data yet".into());
            }
            m.host_name()
        };
        let mut options = ServerOptions::new(self.private.clone(), name);
        if let Some(bind) = *self.bind.lock().unwrap() {
            options.bind = bind;
        }
        options.app_version = Some(APP_VERSION.into());
        options.app_build = None;
        let source = Arc::new(Source {
            model: self.model.clone(),
            control: self.control.clone(),
            selections: self.selections.clone(),
            live: self.live.clone(),
        });
        let server = ShareServer::start(options, source)
            .await
            .map_err(|e| e.to_string())?;
        crate::log(&format!(
            "sharing: listening on {} (pin {})",
            server.local_addr(),
            server.pin()
        ));
        if !self.enabled() {
            let _ = server.disable();
            return Ok(());
        }
        *self.server.lock().unwrap() = Some(server);
        *self.last_shared.lock().unwrap() = 0.0;
        Ok(())
    }

    /// Settings: sharing on/off (Swift `toggleSharing` / `setEnabled`).
    pub fn set_enabled(self: &Arc<Self>, on: bool) -> Result<(), String> {
        self.enabled.store(on, Ordering::SeqCst);
        if on {
            // The server saves enabled=true when it starts (next sample).
            if !self.running() {
                self.change_config(|c| {
                    c.enabled = true;
                    true
                })?;
            }
            return Ok(());
        }
        let server = self.server.lock().unwrap().take();
        match server {
            Some(s) => s.disable(),
            None => self
                .change_config(|c| {
                    c.enabled = false;
                    true
                })
                .map(|_| ()),
        }?;
        self.live.store(false, Ordering::SeqCst);
        self.control.set_remote(false);
        crate::log("sharing: off");
        Ok(())
    }

    /// This host's certificate pin (creates the identity if needed, like `localPin`).
    pub fn pin(&self) -> Option<String> {
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            return Some(s.pin().to_string());
        }
        thermo_share::identity::TlsIdentity::load_or_create(&self.private)
            .ok()
            .map(|i| i.pin)
    }

    /// Settings → Users & devices.
    pub fn overview(&self) -> Value {
        let file = self.private.load_accounts().unwrap_or_default();
        let (config, seen, live, connections) = match self.server.lock().unwrap().as_ref() {
            Some(s) => {
                let (c, seen, live) = s.token_activity();
                (Ok(c), seen, live, s.connections())
            }
            None => (
                self.private.load_config(),
                Default::default(),
                Default::default(),
                0,
            ),
        };
        let config = match config {
            Ok(c) => c,
            Err(e) => return json!({"error": e.to_string()}),
        };
        let accounts = thermo_core::overview::account_overview(&file, &config, &seen, &live);
        json!({
            "enabled": self.enabled(),
            "running": self.running(),
            "connections": connections,
            "pin": self.pin(),
            "fingerprint": self.pin().map(|p| thermo_core::accounts::fingerprint_display(&p)),
            "hostID": config.host_id,
            "accounts": accounts,
            "extendedSources": self.extended_sources.load(Ordering::SeqCst),
            "published": self.published.load(Ordering::SeqCst),
        })
    }

    /// Add or change a password (Swift `setAccount`); the first account turns sharing on.
    pub fn set_account(self: &Arc<Self>, username: &str, password: &str) -> Result<bool, String> {
        if !AccountRules::valid_username(username) || !AccountRules::valid_password(password) {
            return Err("invalid".into());
        }
        let existed = self
            .private
            .load_accounts()
            .map(|f| f.record(username).is_some())
            .unwrap_or(false);
        self.private
            .set_account(username, password)
            .map_err(|e| e.to_string())?;
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            s.sweep_accounts();
        }
        if !self.enabled() {
            self.set_enabled(true)?;
        }
        Ok(existed)
    }

    pub fn remove_account(&self, username: &str) -> Result<bool, String> {
        let found = self
            .private
            .remove_account(username)
            .map_err(|e| e.to_string())?;
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            s.sweep_accounts();
        }
        Ok(found)
    }

    /// Signs out one device (its token).
    pub fn revoke_device(&self, hash: &str) -> Result<bool, String> {
        if let Some(s) = self.server.lock().unwrap().as_ref() {
            return Ok(s.revoke_token(hash));
        }
        let mut found = false;
        self.change_config(|c| {
            found = c.clients.remove(hash).is_some();
            true
        })?;
        Ok(found)
    }

    // MARK: hosts this PC watches

    pub fn peers(&self) -> Vec<PeerInvite> {
        self.config().map(|c| c.peers).unwrap_or_default()
    }

    /// Step 1 of adding a host: its pin, and whether this PC already knows another pin for it.
    pub async fn fetch_pin(&self, address: &str) -> Result<(String, Option<String>), String> {
        let host = address.trim().to_string();
        let pin = thermo_share::fetch_pin(&host, thermo_wire::SHARE_PORT)
            .await
            .map_err(|e| e.message(false).to_string())?;
        let known = self
            .peers()
            .into_iter()
            .find(|p| p.hostname.eq_ignore_ascii_case(&host))
            .map(|p| p.pin);
        Ok((pin, known))
    }

    /// Step 2: sign in with the confirmed pin; the password is sent only over a connection to that
    /// pin (`thermo_share::login`). Saves the host and returns its invite (without the token).
    pub async fn add_host(
        &self,
        address: &str,
        pin: &str,
        username: &str,
        password: &str,
        en: bool,
    ) -> Result<PeerInvite, String> {
        let host = address.trim();
        let user = username.trim().to_lowercase();
        if !thermo_share::client::valid_host(host)
            || !AccountRules::valid_username(&user)
            || password.is_empty()
        {
            return Err(thermo_share::LoginError::Input.message(en).into());
        }
        if let Some(known) = self
            .peers()
            .iter()
            .find(|p| p.hostname.eq_ignore_ascii_case(host))
        {
            if known.pin != pin {
                return Err(thermo_share::LoginError::PinChanged.message(en).into());
            }
        }
        let invite = thermo_share::login(
            host,
            thermo_wire::SHARE_PORT,
            pin,
            &user,
            password,
            &device_label(),
        )
        .await
        .map_err(|e| e.message(en).to_string())?;
        let own = self.config().map(|c| c.host_id).unwrap_or_default();
        if invite.host_id == own {
            return Err(if en {
                "That is this PC."
            } else {
                "To je toto PC."
            }
            .into());
        }
        let saved = invite.clone();
        self.change_config(move |c| {
            if !c.peers.iter().any(|p| p.host_id == saved.host_id) && c.peers.len() >= 15 {
                return false;
            }
            c.peers.retain(|p| p.host_id != saved.host_id);
            c.peers.push(saved);
            true
        })
        .map_err(|e| {
            if en {
                format!("Could not save the host ({e}).")
            } else {
                format!("Hostitele nelze uložit ({e}).")
            }
        })?;
        Ok(invite)
    }

    /// Remove a host: revoke this PC's token there if reachable, then forget it.
    pub async fn remove_host(&self, host_id: &str) -> Result<bool, String> {
        let Some(invite) = self.peers().into_iter().find(|p| p.host_id == host_id) else {
            return Ok(false);
        };
        let revoked = thermo_share::revoke_invite(&invite, Duration::from_secs(6)).await;
        crate::log(&format!(
            "hosts: removing {} ({}); token revoked there: {revoked}",
            invite.name, invite.hostname
        ));
        let id = host_id.to_string();
        self.change_config(move |c| {
            c.peers.retain(|p| p.host_id != id);
            true
        })?;
        Ok(revoked)
    }
}

/// `thermo-<computer name>` (Swift `HostFormController.label`): the device label on the other host.
pub fn device_label() -> String {
    let name: String = computer_name()
        .replace(':', "-")
        .chars()
        .filter(|c| !thermo_wire::util::is_control(*c))
        .take(48)
        .collect();
    format!(
        "thermo-{}",
        if name.is_empty() { "pc".into() } else { name }
    )
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_default()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::tests::{sample, topology, trace_frame};
    use std::time::Instant;
    use thermo_share::{RemoteConnection, RemoteEvent};
    use thermo_wire::Subscription;

    /// The share server fed by the local model, end to end over TLS on loopback: login, live
    /// snapshots (validated by the client exactly as a Mac validates them), per-core history, the
    /// Home Hub pull API, the remote update answer, the accounts overview and signing a device out.
    #[test]
    fn local_model_served_over_tls() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let root = std::env::temp_dir().join(format!("thermo-sharing-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let private = PrivateDir::new(root.join("Sharing"));
        private.prepare().unwrap();
        let mut config = private.load_config().unwrap();
        config.enabled = true;
        private.save_config(&config).unwrap();
        let host_id = config.host_id.clone();
        let mut model = HostModel::new(host_id.clone(), "TEST-PC".into(), root.join("History"));
        model.set_topology(&topology(8));
        model.trace_running = true;
        let model = Arc::new(Mutex::new(model));
        let control = Control::new(4, false);
        let sharing = Sharing::new(
            rt.handle().clone(),
            private.clone(),
            model.clone(),
            control.clone(),
            true,
            false,
        );
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        *sharing.bind.lock().unwrap() = Some(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
        assert!(
            !sharing.set_account("tester", "short").is_ok(),
            "password rules"
        );
        assert!(
            !sharing.set_account("tester", "password1").unwrap(),
            "new account"
        );
        // Feed: 4 Hz samples, trace frames off the grid, publish after each sample.
        let stop = Arc::new(AtomicBool::new(false));
        let feeder = {
            let (model, sharing, stop) = (model.clone(), sharing.clone(), stop.clone());
            std::thread::spawn(move || {
                let t0 = 9_000_000_000_037u64;
                let mut i = 0u64;
                while !stop.load(Ordering::SeqCst) {
                    let t = t0 + i * 250_000_000;
                    {
                        let mut m = model.lock().unwrap();
                        m.ingest_sample(&sample(i, t, 8), 1000.0 + i as f64 * 0.25);
                        if i >= 2 {
                            m.ingest_trace(&trace_frame(
                                i,
                                t0 + 1_000_123 + (i - 2) * 250_000_000,
                                8,
                            ));
                        }
                    }
                    sharing.after_sample();
                    i += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
            })
        };
        let started = Instant::now();
        while !sharing.running() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            sharing.running(),
            "server started: {:?}",
            sharing.last_error.lock().unwrap()
        );
        let pin = sharing.pin().unwrap();
        rt.block_on(async {
            assert_eq!(
                thermo_share::fetch_pin("127.0.0.1", port).await.unwrap(),
                pin
            );
            let invite = thermo_share::login(
                "127.0.0.1",
                port,
                &pin,
                "tester",
                "password1",
                "thermo-test",
            )
            .await
            .unwrap();
            assert_eq!(invite.host_id, host_id);
            let mut conn = RemoteConnection::connect(&invite, 250, None).await.unwrap();
            assert_eq!(conn.app_version.as_deref(), Some(APP_VERSION));
            let mut snapshots = 0;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while snapshots < 5 && tokio::time::Instant::now() < deadline {
                if let Ok(Some(RemoteEvent::Snapshot { snapshot, .. })) =
                    tokio::time::timeout(Duration::from_secs(2), conn.next_event()).await
                {
                    assert_eq!(snapshot.host.cores, 8);
                    snapshots += 1;
                }
            }
            assert_eq!(snapshots, 5, "live snapshots arrive and validate");
            // Remote live demand reached the trace rule.
            assert!(control.trace_wanted());
            assert!(conn.history(3));
            let mut r = Subscription::of("samples");
            r.max = Some(600);
            let m = conn.request(r, Duration::from_secs(5)).await.unwrap();
            assert!(!m.samples.unwrap().readings.is_empty());
            let m = conn
                .request(Subscription::of("disks"), Duration::from_secs(5))
                .await;
            // At most 5 pull requests a second: a busy reply is the server's documented answer.
            assert!(m.is_some());
            tokio::time::sleep(Duration::from_millis(300)).await;
            let m = conn
                .request(Subscription::of("update"), Duration::from_secs(5))
                .await
                .unwrap();
            let u = m.update.unwrap();
            assert_eq!(u.state, "unconfigured");
            assert_eq!(u.installed_version.as_deref(), Some(APP_VERSION));
            // The accounts overview sees the device and its live connection.
            let o = sharing.overview();
            let devices = &o["accounts"][0]["devices"];
            assert_eq!(o["accounts"][0]["username"], "tester");
            assert_eq!(devices[0]["label"], "thermo-test");
            assert_eq!(devices[0]["addresses"][0], "127.0.0.1");
            let hash = devices[0]["tokenHash"].as_str().unwrap().to_string();
            assert!(sharing.revoke_device(&hash).unwrap());
            let mut closed = false;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(Duration::from_secs(1), conn.next_event()).await {
                    Ok(None) | Ok(Some(RemoteEvent::Closed(_))) | Ok(Some(RemoteEvent::Denied)) => {
                        closed = true;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(closed, "a signed-out device's connection ends");
        });
        sharing.set_enabled(false).unwrap();
        assert!(!sharing.running() && !private.load_config().unwrap().enabled);
        stop.store(true, Ordering::SeqCst);
        feeder.join().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}

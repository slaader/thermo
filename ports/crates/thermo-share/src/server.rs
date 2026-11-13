//! The share server: `ShareHub` + `ServerPeer` from `Sources/ThermoApp/Sharing.swift`.
//!
//! Limits and timings are the Mac's: private/local addresses only; at most 12 sessions, 4 of them
//! unauthenticated, 8 authenticated; an address with 5 failed sessions in 60 s is refused; a peer must
//! send its first message within 2 s and be authenticated within 15 s; 90 s of silence closes it;
//! requests are framed with a 16 KiB cap and at most 64 per second; at most 2 PBKDF2 logins at once,
//! with the [`LoginThrottle`] per username and per address; pull requests at most 5 per second, a
//! `history` per second, an `update` per 20 s and 5 `signal` per 10 s. Every peer has one in-flight packet, up to 4 queued
//! control replies and **one replaceable snapshot**, so a slow peer never buffers the stream; a send
//! that takes over 5 s closes it. Tokens of removed or re-created accounts are dropped within 15 s.

use crate::address::{address_text, is_local};
use crate::identity::TlsIdentity;
use crate::ShareSource;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thermo_core::accounts::{self, AccountRecord, AccountRules, LoginThrottle, TokenUse};
use thermo_core::clock::{continuous_now, unix_now};
use thermo_core::private_files::PrivateDir;
use thermo_core::process_control;
use thermo_core::remote_update::Throttle;
use thermo_wire::{
    FrameCodec, OwnerIdentity, ServerMessage, ShareConfig, SharedSnapshot, SignalReply,
    SignalState, Subscription, UpdateReply, UpdateState, WireError,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

/// The `signal` reply's message from a host whose source has no handler ([`ShareSource::signal`]
/// returns None, e.g. Thermo for Linux): state `failed`, so a Mac shows "… did not work (…)".
pub const NO_SIGNAL_HANDLER: &str = "Thermo on this host cannot quit processes";

/// Largest request frame the server accepts (`codec.append(data,maxLength:16384)`).
pub const MAX_REQUEST: usize = 16_384;

/// Server settings.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Default `[::]:49286`, dual stack.
    pub bind: SocketAddr,
    /// Private sharing directory (config.json, accounts.json, identity-v4).
    pub private: PrivateDir,
    /// Sent in `ready` (`appVersion`, `appBuild`) and in busy `update` replies.
    pub app_version: Option<String>,
    pub app_build: Option<i64>,
    /// Sent as `name` in the `token` reply (the Mac's computer name).
    pub computer_name: String,
}

impl ServerOptions {
    pub fn new(private: PrivateDir, computer_name: impl Into<String>) -> Self {
        ServerOptions {
            bind: SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, thermo_wire::SHARE_PORT)),
            private,
            app_version: None,
            app_build: None,
            computer_name: computer_name.into(),
        }
    }
}

#[derive(Default)]
struct OutState {
    inflight: Option<Arc<Vec<u8>>>,
    controls: VecDeque<Arc<Vec<u8>>>,
    pending: Option<Arc<Vec<u8>>>,
}

/// Per-peer control block shared by the hub, the reader and the writer.
struct PeerCtl {
    authenticated: AtomicBool,
    login_pending: AtomicBool,
    closed: AtomicBool,
    out: Mutex<OutState>,
    wake: Notify,
    shutdown: watch::Sender<bool>,
}

impl PeerCtl {
    fn new() -> Arc<Self> {
        Arc::new(PeerCtl {
            authenticated: AtomicBool::new(false),
            login_pending: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            out: Mutex::new(OutState::default()),
            wake: Notify::new(),
            shutdown: watch::channel(false).0,
        })
    }
    /// Swift `reply`: queue a control packet; false = more than 4 queued, the peer must close.
    fn reply(&self, packet: Arc<Vec<u8>>) -> bool {
        let mut o = self.out.lock().unwrap();
        if o.inflight.is_some() {
            if o.controls.len() >= 4 {
                return false;
            }
            o.controls.push_back(packet);
        } else {
            o.inflight = Some(packet);
            self.wake.notify_one();
        }
        true
    }
    /// Swift `offer`: the newest snapshot replaces an unsent one.
    fn offer(&self, packet: Arc<Vec<u8>>) {
        let mut o = self.out.lock().unwrap();
        if o.inflight.is_some() {
            o.pending = Some(packet);
        } else {
            o.inflight = Some(packet);
            self.wake.notify_one();
        }
    }
}

struct Session {
    ctl: Arc<PeerCtl>,
    address: String,
    token_hash: String,
    subscription: Subscription,
    last_send: f64,
}

impl Session {
    fn authenticated(&self) -> bool {
        self.ctl.authenticated.load(Ordering::SeqCst)
    }
    fn due(&mut self, now: f64) -> bool {
        match self.subscription.cadence_ms {
            0 => false,
            250 => true,
            c => {
                if now - self.last_send >= c as f64 / 1000.0 - 1.0 {
                    self.last_send = now;
                    true
                } else {
                    false
                }
            }
        }
    }
}

struct HubState {
    config: ShareConfig,
    sessions: HashMap<u64, Session>,
    failures: HashMap<String, (u32, f64)>,
    throttle: LoginThrottle,
    logins_in_flight: usize,
    seen: HashMap<String, f64>,
    token_address: HashMap<String, String>,
    last_snapshot: Option<SharedSnapshot>,
    update_throttle: Throttle,
    signal_throttle: process_control::Throttle,
}

impl HubState {
    fn authenticated_count(&self) -> usize {
        self.sessions.values().filter(|s| s.authenticated()).count()
    }
}

struct Hub {
    state: Mutex<HubState>,
    options: ServerOptions,
    source: Arc<dyn ShareSource>,
    pin: String,
    next_id: AtomicU64,
}

enum TokenCheck {
    Accepted(String),
    Unknown,
    Busy,
}

fn encode(m: &ServerMessage) -> Option<Arc<Vec<u8>>> {
    let data = serde_json::to_vec(m).ok()?;
    FrameCodec::packet(&data).ok().map(Arc::new)
}

impl Hub {
    fn save(&self, c: &ShareConfig) -> bool {
        self.options.private.save_config(c).is_ok()
    }

    /// Swift `updateSelections`: demand = an authenticated live (250 ms) viewer; selections of all.
    fn update_selections(&self) {
        let (live, owners) = {
            let st = self.state.lock().unwrap();
            let auth = st.sessions.values().filter(|s| s.authenticated());
            let live = st
                .sessions
                .values()
                .any(|s| s.authenticated() && s.subscription.cadence_ms == 250);
            let set: HashSet<OwnerIdentity> = auth
                .filter_map(|s| s.subscription.selection.clone())
                .collect();
            let mut owners: Vec<OwnerIdentity> = set.into_iter().collect();
            owners.sort();
            (live, owners)
        };
        self.source.demand_changed(live);
        self.source.selection_changed(owners);
    }

    fn reply(&self, id: u64, m: &ServerMessage) {
        let Some(packet) = encode(m) else { return };
        let ctl = self
            .state
            .lock()
            .unwrap()
            .sessions
            .get(&id)
            .map(|s| s.ctl.clone());
        if let Some(ctl) = ctl {
            if !ctl.reply(packet) {
                self.close(id, false);
            }
        }
    }

    /// Swift `ServerPeer.close` + `ShareHub.removed`.
    fn close(&self, id: u64, failed: bool) {
        let removed = {
            let mut st = self.state.lock().unwrap();
            let Some(s) = st.sessions.remove(&id) else {
                return;
            };
            if failed {
                let now = continuous_now();
                st.failures.retain(|_, v| now - v.1 < 60.0);
                if st.failures.contains_key(&s.address) || st.failures.len() < 256 {
                    let n = st.failures.get(&s.address).map_or(0, |v| v.0) + 1;
                    st.failures.insert(s.address.clone(), (n, now));
                }
            }
            s
        };
        removed.ctl.closed.store(true, Ordering::SeqCst);
        let _ = removed.ctl.shutdown.send(true);
        removed.ctl.wake.notify_one();
        self.update_selections();
    }

    fn close_later(self: &Arc<Self>, id: u64, after: Duration, failed: bool) {
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            hub.close(id, failed);
        });
    }

    /// Same reply for unknown user, wrong password and lockout.
    fn deny(self: &Arc<Self>, id: u64) {
        if let Some(ctl) = self.ctl(id) {
            ctl.login_pending.store(false, Ordering::SeqCst);
        }
        self.reply(id, &ServerMessage::new("denied"));
        self.close_later(id, Duration::from_millis(300), true);
    }

    fn ctl(&self, id: u64) -> Option<Arc<PeerCtl>> {
        self.state
            .lock()
            .unwrap()
            .sessions
            .get(&id)
            .map(|s| s.ctl.clone())
    }

    /// Login: PBKDF2 runs on the blocking pool; at most two derivations at once.
    fn login(self: &Arc<Self>, id: u64, username: String, password: String, label: String) {
        let address = {
            let mut st = self.state.lock().unwrap();
            let now = continuous_now();
            let Some(address) = st.sessions.get(&id).map(|s| s.address.clone()) else {
                return;
            };
            let ok = st.config.enabled
                && st.logins_in_flight < 2
                && !st.throttle.blocked(&format!("u:{username}"), now)
                && !st.throttle.blocked(&format!("a:{address}"), now)
                && st.authenticated_count() < 8;
            if !ok {
                drop(st);
                self.deny(id);
                return;
            }
            st.logins_in_flight += 1;
            address
        };
        let hub = self.clone();
        tokio::spawn(async move {
            let private = hub.options.private.clone();
            let user = username.clone();
            let record = tokio::task::spawn_blocking(move || {
                let record = private
                    .load_accounts()
                    .ok()
                    .and_then(|f| f.record(&user).cloned());
                accounts::verify(&password, record.as_ref())
                    .then_some(record)
                    .flatten()
            })
            .await
            .ok()
            .flatten();
            hub.state.lock().unwrap().logins_in_flight -= 1;
            match hub.ctl(id) {
                Some(ctl) if !ctl.closed.load(Ordering::SeqCst) => {
                    hub.finish_login(id, record, &username, &label, &address)
                }
                _ => {}
            }
        });
    }

    fn finish_login(
        self: &Arc<Self>,
        id: u64,
        record: Option<AccountRecord>,
        username: &str,
        label: &str,
        address: &str,
    ) {
        let now = continuous_now();
        let Some(record) = record else {
            {
                let mut st = self.state.lock().unwrap();
                st.throttle.failed(&format!("u:{username}"), now);
                st.throttle.failed(&format!("a:{address}"), now);
            }
            self.deny(id);
            return;
        };
        let result = (|| -> Option<(String, String, String, HashSet<String>)> {
            let mut st = self.state.lock().unwrap();
            st.throttle.succeeded(&format!("u:{username}"));
            st.throttle.succeeded(&format!("a:{address}"));
            // Signing in again replaces this consumer's older tokens of the same account and label.
            let tag = AccountRules::token_tag(&record, label);
            let (token, key) = accounts::new_token().ok()?;
            let same_label: Vec<TokenUse> = st
                .config
                .clients
                .iter()
                .filter(|(_, v)| **v == tag)
                .map(|(k, _)| TokenUse {
                    hash: k.clone(),
                    address: st.token_address.get(k).cloned(),
                    last_seen: st
                        .seen
                        .get(k)
                        .copied()
                        .or_else(|| {
                            st.config
                                .token_seen
                                .as_ref()
                                .and_then(|t| t.get(k).copied())
                        })
                        .unwrap_or(0.0),
                })
                .collect();
            let replaced =
                AccountRules::replaced_tokens(&same_label, address, AccountRules::TOKENS_PER_LABEL);
            let mut next = st.config.clone();
            for k in &replaced {
                next.clients.remove(k);
            }
            if next.clients.len() >= 32 {
                return None;
            }
            next.clients.insert(key.clone(), tag);
            let unix = unix_now();
            next.token_seen
                .get_or_insert_with(Default::default)
                .insert(key.clone(), unix);
            if !self.save(&next) {
                return None;
            }
            st.config = next;
            st.seen.insert(key.clone(), unix);
            st.token_address.insert(key.clone(), address.to_string());
            let clients = st.config.clients.clone();
            st.seen.retain(|k, _| clients.contains_key(k));
            st.token_address.retain(|k, _| clients.contains_key(k));
            let host_id = st.config.host_id.clone();
            let s = st.sessions.get_mut(&id)?;
            s.token_hash = key;
            s.ctl.login_pending.store(false, Ordering::SeqCst);
            s.ctl.authenticated.store(true, Ordering::SeqCst);
            Some((
                token,
                host_id,
                s.subscription.nonce.clone().unwrap_or_default(),
                replaced,
            ))
        })();
        let Some((token, host_id, nonce, replaced)) = result else {
            self.deny(id);
            return;
        };
        let others: Vec<u64> = {
            let st = self.state.lock().unwrap();
            st.sessions
                .iter()
                .filter(|(k, s)| **k != id && replaced.contains(&s.token_hash))
                .map(|(k, _)| *k)
                .collect()
        };
        for o in others {
            self.close(o, false);
        }
        let mut m = ServerMessage::new("token");
        m.server_continuous = Some(continuous_now());
        m.nonce = (!nonce.is_empty()).then_some(nonce);
        m.token = Some(token);
        m.host_id = Some(host_id);
        m.name = Some(self.options.computer_name.clone());
        self.reply(id, &m);
        self.update_selections();
    }

    /// Drops tokens whose account was removed or re-created (password change), including via CLI.
    fn sweep_accounts(&self) {
        let Ok(file) = self.options.private.load_accounts() else {
            return;
        };
        let stale_sessions = {
            let mut st = self.state.lock().unwrap();
            let stale: HashSet<String> = st
                .config
                .clients
                .iter()
                .filter_map(|(k, tag)| {
                    let (user, stamp, _) = AccountRules::parse_tag(tag)?;
                    (file.record(&user).map(|r| r.stamp()) != Some(stamp)).then(|| k.clone())
                })
                .collect();
            if stale.is_empty() {
                return;
            }
            let mut next = st.config.clone();
            next.clients.retain(|k, _| !stale.contains(k));
            if !self.save(&next) {
                return;
            }
            st.config = next;
            st.sessions
                .iter()
                .filter(|(_, s)| stale.contains(&s.token_hash))
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
        };
        for id in stale_sessions {
            self.close(id, false);
        }
        self.update_selections();
    }

    fn authenticate(&self, token: &str, address: &str) -> TokenCheck {
        self.sweep_accounts();
        let Some(hash) = accounts::token_hash(token) else {
            return TokenCheck::Unknown;
        };
        let mut st = self.state.lock().unwrap();
        // Compare all configured hashes without an early exit.
        let mut matched = false;
        for candidate in st.config.clients.keys() {
            matched |= accounts::equal(candidate.as_bytes(), hash.as_bytes());
        }
        if !matched {
            return TokenCheck::Unknown;
        }
        // A valid token over the session limit is not a revoked one: the client retries.
        if st.authenticated_count() >= 8 {
            return TokenCheck::Busy;
        }
        let now = unix_now();
        st.seen.insert(hash.clone(), now);
        if now
            - st.config
                .token_seen
                .as_ref()
                .and_then(|t| t.get(&hash).copied())
                .unwrap_or(0.0)
            >= 60.0
        {
            let mut next = st.config.clone();
            next.token_seen
                .get_or_insert_with(Default::default)
                .insert(hash.clone(), now);
            if self.save(&next) {
                st.config = next;
            }
        }
        st.token_address.insert(hash.clone(), address.to_string());
        TokenCheck::Accepted(hash)
    }

    fn revoke_own(self: &Arc<Self>, id: u64) {
        let outcome = {
            let mut st = self.state.lock().unwrap();
            let Some(hash) = st.sessions.get(&id).map(|s| s.token_hash.clone()) else {
                return;
            };
            let mut next = st.config.clone();
            next.clients.remove(&hash);
            if self.save(&next) {
                st.config = next;
                Some(
                    st.sessions
                        .iter()
                        .filter(|(k, s)| **k != id && s.token_hash == hash)
                        .map(|(k, _)| *k)
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            }
        };
        match outcome {
            Some(others) => {
                self.reply(id, &ServerMessage::new("revoked"));
                for o in others {
                    self.close(o, false);
                }
                self.close_later(id, Duration::from_millis(500), false);
            }
            None => self.reply(id, &ServerMessage::new("revoke-failed")),
        }
    }

    fn busy_update(&self, nonce: Option<String>) -> ServerMessage {
        let mut m = ServerMessage::new("update");
        m.nonce = nonce;
        m.update = Some(UpdateReply::new(
            UpdateState::Busy,
            self.options.app_version.clone(),
            self.options.app_build,
            None,
            None,
        ));
        m
    }

    fn accept(self: &Arc<Self>, stream: TcpStream, peer: SocketAddr, acceptor: TlsAcceptor) {
        let address = address_text(peer.ip());
        let now = continuous_now();
        let ctl = {
            let mut st = self.state.lock().unwrap();
            st.failures.retain(|_, v| now - v.1 < 60.0);
            let unauth = st.sessions.values().filter(|s| !s.authenticated()).count();
            if !is_local(peer.ip())
                || unauth >= 4
                || st.sessions.len() >= 12
                || st.failures.get(&address).map_or(0, |f| f.0) >= 5
            {
                return; // dropping the stream closes it
            }
            let ctl = PeerCtl::new();
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            st.sessions.insert(
                id,
                Session {
                    ctl: ctl.clone(),
                    address: address.clone(),
                    token_hash: String::new(),
                    subscription: Subscription::default(),
                    last_send: 0.0,
                },
            );
            (id, ctl)
        };
        keepalive(&stream);
        let hub = self.clone();
        tokio::spawn(async move {
            let (id, ctl) = ctl;
            let mut shutdown = ctl.shutdown.subscribe();
            // A failed handshake closes without counting (Swift: `.failed` → close()); a peer that
            // does not get through within 2 s is a failed session (the 2 s timer).
            let tls = tokio::select! {
                r = acceptor.accept(stream) => r.map_err(|_| false),
                _ = tokio::time::sleep(Duration::from_secs(2)) => Err(true),
                _ = shutdown.wait_for(|c| *c) => Err(false),
            };
            let tls = match tls {
                Ok(tls) => tls,
                Err(failed) => {
                    hub.close(id, failed);
                    return;
                }
            };
            Peer::run(hub, id, ctl, tls, address).await;
        });
    }
}

fn keepalive(stream: &TcpStream) {
    let k = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(20))
        .with_interval(Duration::from_secs(5));
    #[cfg(not(windows))]
    let k = k.with_retries(3);
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&k);
}

/// The reader side of one connection (Swift `ServerPeer`).
struct Peer {
    hub: Arc<Hub>,
    id: u64,
    ctl: Arc<PeerCtl>,
    address: String,
    codec: FrameCodec,
    last_received: f64,
    message_window: f64,
    message_count: u32,
    last_history: f64,
    last_pull: f64,
}

impl Peer {
    async fn run<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        hub: Arc<Hub>,
        id: u64,
        ctl: Arc<PeerCtl>,
        stream: S,
        address: String,
    ) {
        let (mut rd, wr) = tokio::io::split(stream);
        tokio::spawn(writer(hub.clone(), id, ctl.clone(), wr));
        let started = continuous_now();
        let mut p = Peer {
            hub,
            id,
            ctl,
            address,
            codec: FrameCodec::new(),
            last_received: started,
            message_window: started,
            message_count: 0,
            last_history: 0.0,
            last_pull: 0.0,
        };
        let mut shutdown = p.ctl.shutdown.subscribe();
        let mut buf = vec![0u8; FrameCodec::MAX_CHUNK];
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut ticks = 0u64;
        loop {
            if p.ctl.closed.load(Ordering::SeqCst) {
                break;
            }
            tokio::select! {
                _ = shutdown.wait_for(|c| *c) => break,
                r = rd.read(&mut buf) => match r {
                    Ok(0) | Err(_) => { p.hub.close(p.id, false); break }
                    Ok(n) => {
                        if let Err(_e) = p.receive(&buf[..n]) {
                            let failed = !p.ctl.authenticated.load(Ordering::SeqCst);
                            p.hub.close(p.id, failed);
                            break;
                        }
                    }
                },
                _ = tick.tick() => {
                    ticks += 1;
                    let elapsed = continuous_now() - started;
                    let auth = p.ctl.authenticated.load(Ordering::SeqCst);
                    if (elapsed >= 2.0 && !auth && !p.ctl.login_pending.load(Ordering::SeqCst)) || (elapsed >= 15.0 && !auth) {
                        p.hub.close(p.id, true);
                        break;
                    }
                    if ticks.is_multiple_of(30) && continuous_now() - p.last_received > 90.0 {
                        p.hub.close(p.id, false);
                        break;
                    }
                }
            }
        }
    }

    fn receive(&mut self, data: &[u8]) -> Result<(), WireError> {
        for packet in self.codec.append(data, MAX_REQUEST)? {
            if self.ctl.closed.load(Ordering::SeqCst) {
                break;
            }
            let request: Subscription =
                serde_json::from_slice(&packet).map_err(|_| WireError::Invalid)?;
            request.validate()?;
            self.process(request)?;
        }
        Ok(())
    }

    fn process(&mut self, r: Subscription) -> Result<(), WireError> {
        let hub = self.hub.clone();
        let now = continuous_now();
        self.last_received = now;
        if now - self.message_window >= 1.0 {
            self.message_window = now;
            self.message_count = 0;
        }
        self.message_count += 1;
        if self.message_count > 64 {
            return Err(WireError::Oversized);
        }
        let authenticated = self.ctl.authenticated.load(Ordering::SeqCst);
        let login_pending = self.ctl.login_pending.load(Ordering::SeqCst);
        if !authenticated && r.kind == "login" && !login_pending {
            if let (Some(username), Some(password), Some(label)) =
                (r.username.clone(), r.password.clone(), r.label.clone())
            {
                self.ctl.login_pending.store(true, Ordering::SeqCst);
                let mut sub = r;
                sub.username = None;
                sub.password = None;
                sub.label = None;
                if let Some(s) = hub.state.lock().unwrap().sessions.get_mut(&self.id) {
                    s.subscription = sub;
                }
                hub.login(self.id, username, password, label);
                return Ok(());
            }
        }
        if !authenticated {
            let token = r
                .token
                .clone()
                .filter(|_| !login_pending && r.kind == "hello")
                .ok_or(WireError::Invalid)?;
            if thermo_wire::util::base64_decode(&token).is_none_or(|t| t.len() != 32) {
                return Err(WireError::Invalid);
            }
            match hub.authenticate(&token, &self.address) {
                TokenCheck::Accepted(hash) => {
                    let mut sub = r.clone();
                    sub.token = None;
                    if let Some(s) = hub.state.lock().unwrap().sessions.get_mut(&self.id) {
                        s.token_hash = hash;
                        s.subscription = sub;
                        s.ctl.authenticated.store(true, Ordering::SeqCst);
                    }
                    let mut ready = ServerMessage::new("ready");
                    ready.server_continuous = Some(continuous_now());
                    ready.nonce = r.nonce.clone();
                    ready.app_version = hub.options.app_version.clone();
                    ready.app_build = hub.options.app_build;
                    hub.reply(self.id, &ready);
                    hub.update_selections();
                }
                TokenCheck::Unknown => {
                    // A revoked token is not an attack on this address: tell the client to stop.
                    let mut m = ServerMessage::new("denied");
                    m.nonce = r.nonce.clone();
                    hub.reply(self.id, &m);
                    hub.close_later(self.id, Duration::from_millis(300), false);
                }
                TokenCheck::Busy => hub.close(self.id, false),
            }
            return Ok(());
        }
        if r.token.is_some() {
            return Err(WireError::Invalid);
        }
        let id = self.id;
        match r.kind.as_str() {
            "subscribe" => {
                if let Some(s) = hub.state.lock().unwrap().sessions.get_mut(&id) {
                    s.subscription = r;
                }
                hub.update_selections();
            }
            "ping" => {
                let mut m = ServerMessage::new("pong");
                m.server_continuous = Some(continuous_now());
                m.nonce = r.nonce;
                hub.reply(id, &m);
            }
            "history" => {
                let Some(core) = r.core else { return Ok(()) };
                if continuous_now() - self.last_history < 1.0 {
                    return Ok(());
                }
                self.last_history = continuous_now();
                tokio::spawn(async move {
                    let source = hub.source.clone();
                    let Ok(Some(history)) =
                        tokio::task::spawn_blocking(move || source.history(core as usize)).await
                    else {
                        return;
                    };
                    let cores = hub
                        .state
                        .lock()
                        .unwrap()
                        .last_snapshot
                        .as_ref()
                        .map_or(64, |s| s.host.cores);
                    if history.validate(cores).is_ok() {
                        let mut m = ServerMessage::new("history");
                        m.history = Some(history);
                        hub.reply(id, &m);
                    }
                });
            }
            "samples" | "minutes" | "disks" => {
                // Pull API, at most five requests per second per connection.
                let now = continuous_now();
                if now - self.last_pull < 0.2 {
                    let mut m = ServerMessage::new("busy");
                    m.nonce = r.nonce;
                    hub.reply(id, &m);
                    return Ok(());
                }
                self.last_pull = now;
                if !hub.source.supports_pull() {
                    return Err(WireError::Invalid);
                }
                let kind = r.kind.clone();
                tokio::spawn(async move {
                    let source = hub.source.clone();
                    let nonce = r.nonce.clone();
                    let reply = tokio::task::spawn_blocking(move || {
                        let mut m = ServerMessage::new(&kind);
                        match kind.as_str() {
                            "samples" => {
                                m.samples = source.samples(
                                    r.after.as_ref(),
                                    r.max.unwrap_or(300).min(600) as usize,
                                )
                            }
                            "minutes" => {
                                m.minutes = source
                                    .minutes(r.after_minute, r.max.unwrap_or(720).min(720) as usize)
                            }
                            _ => m.disks = source.disks(),
                        }
                        m
                    })
                    .await;
                    match reply {
                        Ok(mut m)
                            if m.samples.is_some() || m.minutes.is_some() || m.disks.is_some() =>
                        {
                            m.nonce = nonce;
                            hub.reply(id, &m);
                        }
                        _ => hub.close(id, false),
                    }
                });
            }
            "update" => {
                // Another host asks this one to update itself; the request names nothing.
                let nonce = r.nonce;
                let allowed = hub
                    .state
                    .lock()
                    .unwrap()
                    .update_throttle
                    .allow(continuous_now());
                if !allowed {
                    let m = hub.busy_update(nonce);
                    hub.reply(id, &m);
                    return Ok(());
                }
                tokio::spawn(async move {
                    let source = hub.source.clone();
                    let result = tokio::task::spawn_blocking(move || source.update())
                        .await
                        .ok()
                        .flatten();
                    let m = match result {
                        Some(u) => {
                            let mut m = ServerMessage::new("update");
                            m.nonce = nonce;
                            m.update = Some(u);
                            m
                        }
                        None => hub.busy_update(nonce),
                    };
                    hub.reply(id, &m);
                });
            }
            "signal" => {
                // Another of the user's computers asks to quit one process here (since Mac 0.17).
                // Off unless allowed in Settings; the source re-checks the PID, start time, owner and
                // protected names itself. `validate` already guaranteed the target is present.
                let nonce = r.nonce;
                let busy = |nonce: Option<String>| {
                    let mut m = ServerMessage::new("signal");
                    m.nonce = nonce;
                    m.signal = Some(SignalReply::of(SignalState::Busy));
                    m
                };
                let allowed = hub
                    .state
                    .lock()
                    .unwrap()
                    .signal_throttle
                    .allow(continuous_now());
                let Some(request) = r.signal.filter(|_| allowed) else {
                    hub.reply(id, &busy(nonce));
                    return Ok(());
                };
                tokio::spawn(async move {
                    let source = hub.source.clone();
                    let result = tokio::task::spawn_blocking(move || source.signal(&request)).await;
                    let reply = match result {
                        Ok(Some(reply)) => reply,
                        // A host without a handler (Thermo for Linux) still answers: the request is
                        // valid, this host just cannot do it. Never a dropped connection.
                        Ok(None) => SignalReply::new(
                            SignalState::Failed,
                            None,
                            Some(NO_SIGNAL_HANDLER.into()),
                        ),
                        Err(_) => SignalReply::of(SignalState::Busy),
                    };
                    let mut m = ServerMessage::new("signal");
                    m.nonce = nonce;
                    m.signal = Some(reply);
                    hub.reply(id, &m);
                });
            }
            "revoke" => hub.revoke_own(id),
            "bye" => hub.close(id, false),
            _ => return Err(WireError::Invalid),
        }
        Ok(())
    }
}

async fn writer<W: AsyncWrite + Unpin + Send + 'static>(
    hub: Arc<Hub>,
    id: u64,
    ctl: Arc<PeerCtl>,
    mut wr: W,
) {
    loop {
        let next = { ctl.out.lock().unwrap().inflight.clone() };
        let Some(packet) = next else {
            if ctl.closed.load(Ordering::SeqCst) {
                break;
            }
            ctl.wake.notified().await;
            continue;
        };
        if ctl.closed.load(Ordering::SeqCst) {
            break;
        }
        let sent = tokio::time::timeout(Duration::from_secs(5), async {
            wr.write_all(&packet).await?;
            wr.flush().await
        })
        .await;
        if !matches!(sent, Ok(Ok(()))) {
            hub.close(id, false);
            break;
        }
        let mut o = ctl.out.lock().unwrap();
        o.inflight = o.controls.pop_front().or_else(|| o.pending.take());
    }
    let _ = tokio::time::timeout(Duration::from_millis(500), wr.shutdown()).await;
}

fn listener(bind: SocketAddr) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(bind), Type::STREAM, Some(Protocol::TCP))?;
    if bind.is_ipv6() && bind.ip().is_unspecified() {
        socket.set_only_v6(false)?;
    }
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.bind(&bind.into())?;
    socket.listen(128)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
}

/// A server whose identity is ready but which does not listen yet ([`ShareServer::prepare`]).
pub struct PreparedServer {
    options: ServerOptions,
    acceptor: TlsAcceptor,
    pin: String,
}

impl PreparedServer {
    /// Certificate pin of the identity this server will use.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// Takes ownership of `config.json` and starts sharing: reads the configuration **now** (so
    /// whatever changed while the identity was prepared — peers, revoked devices — is what the
    /// server enforces, review round 2 finding 10), saves `enabled = true`, binds and accepts.
    /// Synchronous apart from spawning its tasks: call it inside a tokio runtime, under whatever
    /// lock serialises the caller's on/off decisions.
    pub fn activate(self, source: Arc<dyn ShareSource>) -> io::Result<ShareServer> {
        let PreparedServer {
            options,
            acceptor,
            pin,
        } = self;
        let private = options.private.clone();
        let mut config = private
            .load_config()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if !config.enabled || !private.config_path().exists() {
            config.enabled = true;
            private
                .save_config(&config)
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        let listener = listener(options.bind)?;
        let local_addr = listener.local_addr()?;
        let hub = Arc::new(Hub {
            state: Mutex::new(HubState {
                config,
                sessions: HashMap::new(),
                failures: HashMap::new(),
                throttle: LoginThrottle::new(),
                logins_in_flight: 0,
                seen: HashMap::new(),
                token_address: HashMap::new(),
                last_snapshot: None,
                update_throttle: Throttle::default(),
                signal_throttle: process_control::Throttle::default(),
            }),
            options,
            source,
            pin,
            next_id: AtomicU64::new(1),
        });
        let accept_hub = hub.clone();
        let accept = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, peer)) => accept_hub.accept(stream, peer, acceptor.clone()),
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        let sweep_hub = hub.clone();
        let sweep = tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(15));
            t.tick().await;
            loop {
                t.tick().await;
                let h = sweep_hub.clone();
                let _ = tokio::task::spawn_blocking(move || h.sweep_accounts()).await;
            }
        });
        Ok(ShareServer {
            hub,
            local_addr,
            tasks: vec![accept, sweep],
        })
    }
}

/// A running share server.
pub struct ShareServer {
    hub: Arc<Hub>,
    local_addr: SocketAddr,
    tasks: Vec<JoinHandle<()>>,
}

impl ShareServer {
    /// Loads (or creates) the identity and config, marks sharing enabled (Swift `setEnabled(true)`),
    /// binds and starts accepting. Must be called inside a tokio runtime.
    /// Equivalent to [`prepare`](Self::prepare) followed at once by [`PreparedServer::activate`].
    pub async fn start(
        options: ServerOptions,
        source: Arc<dyn ShareSource>,
    ) -> io::Result<ShareServer> {
        Self::prepare(options).await?.activate(source)
    }

    /// The slow, side-effect-free half of a start: loads or creates the TLS identity and builds the
    /// TLS configuration. Nothing listens, nothing is authenticated and `config.json` is neither read
    /// nor written yet, so a caller can still decide not to share (phase 2 review round 2, finding
    /// 9) without any client having been accepted meanwhile.
    pub async fn prepare(options: ServerOptions) -> io::Result<PreparedServer> {
        let private = options.private.clone();
        let identity = tokio::task::spawn_blocking(move || TlsIdentity::load_or_create(&private))
            .await
            .map_err(io::Error::other)??;
        let tls = crate::tls::server_config(identity.cert.clone(), identity.key.clone_key())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(PreparedServer {
            options,
            acceptor: TlsAcceptor::from(tls),
            pin: identity.pin,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
    /// Certificate pin (lowercase hex SHA-256 of cert.der).
    pub fn pin(&self) -> &str {
        &self.hub.pin
    }
    pub fn host_id(&self) -> String {
        self.hub.state.lock().unwrap().config.host_id.clone()
    }
    pub fn config(&self) -> ShareConfig {
        self.hub.state.lock().unwrap().config.clone()
    }
    /// Authenticated connections.
    pub fn connections(&self) -> usize {
        self.hub.state.lock().unwrap().authenticated_count()
    }
    /// All connections, including those still signing in.
    pub fn sessions(&self) -> usize {
        self.hub.state.lock().unwrap().sessions.len()
    }

    /// Packets waiting in all peers' send slots (in flight + control replies + replaceable snapshot).
    #[doc(hidden)]
    pub fn queued_packets(&self) -> usize {
        let st = self.hub.state.lock().unwrap();
        st.sessions
            .values()
            .map(|s| {
                let o = s.ctl.out.lock().unwrap();
                o.inflight.is_some() as usize + o.controls.len() + o.pending.is_some() as usize
            })
            .sum()
    }

    /// Swift `ShareHub.publish`: offers the snapshot to every authenticated peer whose cadence is due.
    pub fn publish(&self, snapshot: SharedSnapshot) {
        let mut m = ServerMessage::new("snapshot");
        m.snapshot = Some(snapshot);
        let packet = encode(&m);
        let mut st = self.hub.state.lock().unwrap();
        st.last_snapshot = m.snapshot.take();
        let Some(packet) = packet else { return };
        let now = continuous_now();
        for s in st.sessions.values_mut() {
            if s.authenticated() && s.due(now) {
                s.ctl.offer(packet.clone());
            }
        }
    }

    /// Changes the running server's configuration (`peers`, …) and saves it: the server keeps its
    /// own copy of `config.json` and rewrites it (token sign-ins, revocations), so while it runs every
    /// other change must go through here or it would be overwritten (Swift: `importPeer`,
    /// `removePeer` on the hub queue). `change` returns false to abort. The result must still pass
    /// `ShareConfig::validate`. The server's `enabled` and `hostID` cannot be changed this way.
    pub fn modify_config(
        &self,
        change: impl FnOnce(&mut ShareConfig) -> bool,
    ) -> Result<ShareConfig, String> {
        let mut st = self.hub.state.lock().unwrap();
        let mut next = st.config.clone();
        if !change(&mut next) {
            return Err("change refused".into());
        }
        next.host_id = st.config.host_id.clone();
        next.enabled = st.config.enabled;
        next.validate().map_err(|e| e.to_string())?;
        if !self.hub.save(&next) {
            return Err("config.json could not be saved".into());
        }
        st.config = next.clone();
        Ok(next)
    }

    /// For Settings → Users & devices (Swift `accountsOverview`): the configuration, the last-seen
    /// time of each token (Unix seconds, newest of this run and the saved `tokenSeen`) and the remote
    /// addresses of each token's live authenticated connections.
    pub fn token_activity(
        &self,
    ) -> (
        ShareConfig,
        HashMap<String, f64>,
        HashMap<String, Vec<String>>,
    ) {
        let st = self.hub.state.lock().unwrap();
        let mut seen: HashMap<String, f64> = st
            .config
            .token_seen
            .clone()
            .unwrap_or_default()
            .into_iter()
            .collect();
        for (k, v) in &st.seen {
            let e = seen.entry(k.clone()).or_insert(*v);
            *e = e.max(*v);
        }
        let mut live: HashMap<String, Vec<String>> = HashMap::new();
        for s in st.sessions.values().filter(|s| s.authenticated()) {
            let list = live.entry(s.token_hash.clone()).or_default();
            if !list.contains(&s.address) {
                list.push(s.address.clone());
            }
        }
        for list in live.values_mut() {
            list.sort();
        }
        (st.config.clone(), seen, live)
    }

    /// Stops sharing (Swift `setEnabled(false)`): saves `enabled = false`, closes every connection
    /// and stops listening. The identity, accounts and tokens stay.
    pub fn disable(&self) -> Result<(), String> {
        {
            let mut st = self.hub.state.lock().unwrap();
            let mut next = st.config.clone();
            next.enabled = false;
            if !self.hub.save(&next) {
                return Err("config.json could not be saved".into());
            }
            st.config = next;
        }
        self.shutdown();
        Ok(())
    }

    /// Re-checks accounts.json now (after an account was added, changed or removed).
    pub fn sweep_accounts(&self) {
        self.hub.sweep_accounts();
    }

    /// Signs out one device: drops its token and ends its connections.
    pub fn revoke_token(&self, hash: &str) -> bool {
        let ids = {
            let mut st = self.hub.state.lock().unwrap();
            if !st.config.clients.contains_key(hash) {
                return false;
            }
            let mut next = st.config.clone();
            next.clients.remove(hash);
            if !self.hub.save(&next) {
                return false;
            }
            st.config = next;
            st.seen.remove(hash);
            st.sessions
                .iter()
                .filter(|(_, s)| s.token_hash == hash)
                .map(|(k, _)| *k)
                .collect::<Vec<_>>()
        };
        for id in ids {
            self.hub.close(id, false);
        }
        true
    }

    /// Stops accepting and closes every connection.
    pub fn shutdown(&self) {
        for t in &self.tasks {
            t.abort();
        }
        let ids: Vec<u64> = self
            .hub
            .state
            .lock()
            .unwrap()
            .sessions
            .keys()
            .copied()
            .collect();
        for id in ids {
            self.hub.close(id, false);
        }
    }
}

impl Drop for ShareServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

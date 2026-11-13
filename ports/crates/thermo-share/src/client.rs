//! The share client: `AccountLogin` (`Sources/ThermoApp/AccountLogin.swift`) and `RemotePeer`
//! (`Sources/ThermoApp/Sharing.swift`).
//!
//! Sign-in is two steps, so a password is only ever sent to an already confirmed certificate:
//! [`fetch_pin`] reads the certificate fingerprint and sends nothing; [`login`] connects only if the
//! certificate matches that pin and returns a [`PeerInvite`] with the new token. With the invite,
//! [`RemoteConnection`] is one authenticated connection and [`RemotePeer`] keeps one alive
//! (reconnect 1 → 30 s, ping every 30 s, stale-stream detection, stop on `denied`).
//!
//! Bounded like the Mac (`RemotePeer.pendingDelivery`): events wait in a bounded buffer that holds **one replaceable latest snapshot** (a newer one replaces it; the one the
//! consumer is handling is the one in flight), at most one replaceable peer state, and at most
//! [`EVENT_QUEUE_LIMIT`] other events. A consumer that falls further behind closes the connection
//! (or stops the peer) instead of growing memory. A token connection must reach `ready` within
//! [`CONNECT_DEADLINE`] (TCP, TLS, hello and ready together, the Mac's 5 s) and every write is
//! bounded by [`WRITE_TIMEOUT`], so a host that stalls anywhere ends in a normal retry.

use crate::tls::{client_config, server_name};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thermo_core::accounts::new_uuid;
use thermo_core::clock::continuous_now;
use thermo_wire::{
    AccountRules, ClockReference, CoreHistory, FrameCodec, OwnerIdentity, PeerInvite,
    SequenceGuard, ServerMessage, SharedSnapshot, Subscription, WireError,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

type Stream = TlsStream<TcpStream>;

/// Whole token-connection setup (TCP + TLS + hello + ready), as the Mac's 5 s `ready` deadline.
pub const CONNECT_DEADLINE: Duration = Duration::from_secs(5);
/// One request write to the host (the server's own send timeout is the same 5 s).
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Queued events other than the latest snapshot / peer state (history, pong, revoke replies).
pub const EVENT_QUEUE_LIMIT: usize = 16;

/// How an event is buffered for a slow consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// Only the newest one is kept (0 = snapshot, 1 = peer state).
    Latest(u8),
    /// Counted against [`EVENT_QUEUE_LIMIT`].
    Control,
    /// The last word (denied, closed, signed out): always accepted.
    Final,
}

trait Queued {
    fn slot(&self) -> Slot;
    /// Called on delivery with the seconds the event waited (a snapshot's age grows).
    fn waited(&mut self, _seconds: f64) {}
}

impl Queued for RemoteEvent {
    fn slot(&self) -> Slot {
        match self {
            RemoteEvent::Snapshot { .. } => Slot::Latest(0),
            RemoteEvent::Denied | RemoteEvent::Closed(_) => Slot::Final,
            _ => Slot::Control,
        }
    }
    fn waited(&mut self, seconds: f64) {
        if let RemoteEvent::Snapshot { age, .. } = self {
            *age += seconds.max(0.0);
        }
    }
}

impl Queued for PeerEvent {
    fn slot(&self) -> Slot {
        match self {
            PeerEvent::Event(e @ RemoteEvent::Snapshot { .. }) => e.slot(),
            PeerEvent::Connected { .. } | PeerEvent::Offline { .. } => Slot::Latest(1),
            PeerEvent::SignedOut | PeerEvent::Event(RemoteEvent::Revoked(true)) => Slot::Final,
            PeerEvent::Event(_) => Slot::Control,
        }
    }
    fn waited(&mut self, seconds: f64) {
        if let PeerEvent::Event(e) = self {
            e.waited(seconds);
        }
    }
}

/// The bounded event buffer between a network task and one consumer.
struct EventQueue<T> {
    state: Mutex<(VecDeque<(T, f64)>, bool)>,
    ready: Notify,
    receiver_dropped: AtomicBool,
    gone: Notify,
}

impl<T: Queued> EventQueue<T> {
    fn new() -> Arc<Self> {
        Arc::new(EventQueue {
            state: Mutex::new((VecDeque::new(), false)),
            ready: Notify::new(),
            receiver_dropped: AtomicBool::new(false),
            gone: Notify::new(),
        })
    }

    /// False when the event was not taken: the queue ended or [`EVENT_QUEUE_LIMIT`] is reached.
    fn push(&self, event: T) -> bool {
        let mut guard = self.state.lock().unwrap();
        let (items, ended) = &mut *guard;
        if *ended {
            return false;
        }
        match event.slot() {
            Slot::Latest(n) => items.retain(|(e, _)| e.slot() != Slot::Latest(n)),
            Slot::Control => {
                if items
                    .iter()
                    .filter(|(e, _)| e.slot() == Slot::Control)
                    .count()
                    >= EVENT_QUEUE_LIMIT
                {
                    return false;
                }
            }
            Slot::Final => {}
        }
        items.push_back((event, continuous_now()));
        drop(guard);
        self.ready.notify_one();
        true
    }

    /// No more events; the consumer gets None after the queued ones.
    fn end(&self) {
        self.state.lock().unwrap().1 = true;
        self.ready.notify_one();
    }

    fn len(&self) -> usize {
        self.state.lock().unwrap().0.len()
    }

    async fn next(&self) -> Option<T> {
        loop {
            {
                let mut guard = self.state.lock().unwrap();
                if let Some((mut e, at)) = guard.0.pop_front() {
                    e.waited(continuous_now() - at);
                    return Some(e);
                }
                if guard.1 {
                    return None;
                }
            }
            self.ready.notified().await;
        }
    }

    fn drop_receiver(&self) {
        self.receiver_dropped.store(true, Ordering::SeqCst);
        self.gone.notify_waiters();
    }

    /// Resolves once the consumer dropped its receiver.
    async fn receiver_gone(&self) {
        loop {
            let notified = self.gone.notified();
            if self.receiver_dropped.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }
}

/// Swift `AccountLoginError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginError {
    Input,
    Connection,
    Denied,
    Unsupported,
    PinChanged,
    Invalid,
    Timeout,
}

impl LoginError {
    /// The Mac's message (English or Czech).
    pub fn message(&self, en: bool) -> &'static str {
        let (cs, e) = match self {
            LoginError::Input => (
                "Zkontroluj adresu, uživatelské jméno a heslo.",
                "Check the address, username and password.",
            ),
            LoginError::Connection => (
                "Thermo na tomto Macu není dostupné. Zkontroluj adresu a zapnuté sdílení.",
                "Thermo on this Mac is unavailable. Check the address and that sharing is on.",
            ),
            LoginError::Denied => (
                "Přihlášení odmítnuto. Zkontroluj účet a heslo, nebo chvíli počkej.",
                "Sign-in refused. Check the account and password, or wait a moment.",
            ),
            LoginError::Unsupported => (
                "Thermo na druhém Macu je starší a účty nepodporuje.",
                "Thermo on the other Mac is older and does not support accounts.",
            ),
            LoginError::PinChanged => (
                "Otisk Macu se změnil. Připojení bylo zastaveno, heslo nebylo odesláno.",
                "The Mac's fingerprint changed. Connection stopped; the password was not sent.",
            ),
            LoginError::Invalid => (
                "Druhý Mac vrátil neplatnou odpověď.",
                "The other Mac returned an invalid reply.",
            ),
            LoginError::Timeout => ("Připojení trvalo příliš dlouho.", "Connection timed out."),
        };
        if en {
            e
        } else {
            cs
        }
    }
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message(true))
    }
}
impl std::error::Error for LoginError {}

/// Error of a token connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// TCP or TLS failure (including a pin mismatch), with a description.
    Connection(String),
    /// The host no longer accepts the token (password changed or account removed). Do not retry.
    Denied,
    /// The host sent something invalid.
    Invalid(WireError),
    Timeout,
    Closed,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Connection(s) => write!(f, "connection failed: {s}"),
            ClientError::Denied => f.write_str("token denied"),
            ClientError::Invalid(e) => write!(f, "invalid reply: {e}"),
            ClientError::Timeout => f.write_str("timed out"),
            ClientError::Closed => f.write_str("connection closed"),
        }
    }
}
impl std::error::Error for ClientError {}

/// Swift `AccountLogin.validHost`.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('-')
        && thermo_wire::models::valid_host_chars(host)
}

async fn tcp(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    let s = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect((h, port)))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// TLS 1.3 to `host:port` trusting only `pin` (None = read the pin, then fail). Returns the stream
/// and the pin seen.
async fn connect(
    host: &str,
    port: u16,
    pin: Option<String>,
) -> (Result<Stream, String>, Option<String>) {
    let (config, seen) = client_config(pin);
    let stream = match tcp(host, port).await {
        Ok(s) => s,
        Err(e) => return (Err(e.to_string()), None),
    };
    let result = TlsConnector::from(config)
        .connect(server_name(host), stream)
        .await
        .map_err(|e| e.to_string());
    let seen = seen.lock().unwrap().clone();
    (result, seen)
}

async fn send(w: &mut (impl AsyncWriteExt + Unpin), r: &Subscription) -> std::io::Result<()> {
    let data = serde_json::to_vec(r).map_err(std::io::Error::other)?;
    let packet = FrameCodec::packet(&data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    tokio::time::timeout(WRITE_TIMEOUT, async {
        w.write_all(&packet).await?;
        w.flush().await
    })
    .await
    .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

/// Reads the next server message (1 MiB frames).
async fn next_message(
    r: &mut (impl AsyncReadExt + Unpin),
    codec: &mut FrameCodec,
    queue: &mut std::collections::VecDeque<Vec<u8>>,
) -> Result<ServerMessage, ClientError> {
    loop {
        if let Some(packet) = queue.pop_front() {
            let m: ServerMessage = serde_json::from_slice(&packet)
                .map_err(|_| ClientError::Invalid(WireError::Invalid))?;
            if m.major != 1 {
                return Err(ClientError::Invalid(WireError::Version));
            }
            return Ok(m);
        }
        let mut buf = vec![0u8; FrameCodec::MAX_CHUNK];
        let n = r
            .read(&mut buf)
            .await
            .map_err(|e| ClientError::Connection(e.to_string()))?;
        if n == 0 {
            return Err(ClientError::Closed);
        }
        queue.extend(
            codec
                .append(&buf[..n], FrameCodec::MAX_FRAME)
                .map_err(ClientError::Invalid)?,
        );
    }
}

/// Step 1: the host's certificate pin, without sending anything (10 s timeout).
pub async fn fetch_pin(host: &str, port: u16) -> Result<String, LoginError> {
    if !valid_host(host) || port == 0 {
        return Err(LoginError::Input);
    }
    match tokio::time::timeout(Duration::from_secs(10), connect(host, port, None)).await {
        Err(_) => Err(LoginError::Timeout),
        Ok((_, Some(pin))) => Ok(pin),
        Ok((_, None)) => Err(LoginError::Connection),
    }
}

/// Step 2: sign in with an account over a connection to the confirmed `pin`; returns the invite
/// (host id, name, hostname, pin, token, port) to store in `ShareConfig.peers` (20 s timeout).
pub async fn login(
    host: &str,
    port: u16,
    pin: &str,
    username: &str,
    password: &str,
    label: &str,
) -> Result<PeerInvite, LoginError> {
    if !valid_host(host)
        || pin.len() != 64
        || username.is_empty()
        || password.is_empty()
        || !AccountRules::valid_label(label)
        || port == 0
    {
        return Err(LoginError::Input);
    }
    match tokio::time::timeout(
        Duration::from_secs(20),
        login_inner(host, port, pin, username, password, label),
    )
    .await
    {
        Ok(r) => r,
        Err(_) => Err(LoginError::Timeout),
    }
}

async fn login_inner(
    host: &str,
    port: u16,
    pin: &str,
    username: &str,
    password: &str,
    label: &str,
) -> Result<PeerInvite, LoginError> {
    let (stream, seen) = connect(host, port, Some(pin.to_string())).await;
    let mut stream = match stream {
        Ok(s) => s,
        Err(_) => {
            return Err(if seen.is_some_and(|s| s != pin) {
                LoginError::PinChanged
            } else {
                LoginError::Connection
            })
        }
    };
    let nonce = new_uuid();
    let mut r = Subscription::of("login");
    r.username = Some(username.into());
    r.password = Some(password.into());
    r.label = Some(label.into());
    r.cadence_ms = 30000;
    r.nonce = Some(nonce.clone());
    send(&mut stream, &r)
        .await
        .map_err(|_| LoginError::Connection)?;
    let (mut codec, mut queue) = (FrameCodec::new(), Default::default());
    loop {
        let m = match next_message(&mut stream, &mut codec, &mut queue).await {
            Ok(m) => m,
            // An older host closes the connection without a reply to an unknown "login".
            Err(ClientError::Closed) | Err(ClientError::Connection(_)) => {
                return Err(LoginError::Unsupported)
            }
            Err(_) => return Err(LoginError::Invalid),
        };
        match m.kind.as_str() {
            "token" => {
                let (Some(token), Some(host_id)) = (m.token.clone(), m.host_id.clone()) else {
                    return Err(LoginError::Invalid);
                };
                if m.nonce.as_deref() != Some(nonce.as_str()) {
                    return Err(LoginError::Invalid);
                }
                let name: String = m
                    .name
                    .clone()
                    .unwrap_or_else(|| host.to_string())
                    .chars()
                    .take(256)
                    .collect();
                let invite = PeerInvite {
                    major: 1,
                    host_id,
                    name,
                    hostname: host.into(),
                    pin: pin.into(),
                    token,
                    port: port as i64,
                };
                invite.validate().map_err(|_| LoginError::Invalid)?;
                let _ = send(&mut stream, &Subscription::of("bye")).await;
                let _ = tokio::time::timeout(Duration::from_millis(200), stream.shutdown()).await;
                return Ok(invite);
            }
            "denied" => return Err(LoginError::Denied),
            "snapshot" | "pong" | "history" => continue,
            _ => return Err(LoginError::Invalid),
        }
    }
}

/// Settings → Hosts → Remove: asks the host to forget this device's token (Swift `RemotePeer.revoke`
/// before `removePeer`). Connects with the invite (pull-only), sends `revoke` and waits up to
/// `timeout` for the answer. true = the host confirmed; false = unreachable, refused or no answer
/// (the caller removes the host locally either way, as the Mac does).
pub async fn revoke_invite(invite: &PeerInvite, timeout: Duration) -> bool {
    let attempt = async {
        let mut conn = RemoteConnection::connect(invite, 0, None).await.ok()?;
        if !conn.revoke() {
            return None;
        }
        loop {
            match conn.next_event().await? {
                RemoteEvent::Revoked(ok) => return Some(ok),
                RemoteEvent::Denied => return Some(true),
                RemoteEvent::Closed(_) => return None,
                _ => continue,
            }
        }
    };
    tokio::time::timeout(timeout, attempt)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Something the host sent on a token connection.
#[derive(Debug, Clone)]
pub enum RemoteEvent {
    /// A validated, in-order snapshot and its age in seconds (remote clock mapped by ping).
    Snapshot {
        snapshot: Box<SharedSnapshot>,
        age: f64,
    },
    History(CoreHistory),
    /// `ready` or `pong` round trip in seconds.
    Pong {
        rtt: f64,
    },
    /// Token no longer accepted. The connection is over; do not retry.
    Denied,
    /// Reply to [`RemoteConnection::revoke`].
    Revoked(bool),
    /// The connection ended (reason).
    Closed(String),
}

#[derive(Default)]
struct Shared {
    ping_sent: Option<(String, f64)>,
    clock: Option<ClockReference>,
    best_rtt: f64,
    last_clock_update: f64,
    latest_cores: Option<i64>,
    last_arrival: f64,
    closed: Option<String>,
}

/// One authenticated connection (hello with token → ready).
pub struct RemoteConnection {
    pub invite: PeerInvite,
    /// `appVersion` / `appBuild` from `ready` (None for hosts before 0.7).
    pub app_version: Option<String>,
    pub app_build: Option<i64>,
    out: mpsc::UnboundedSender<Subscription>,
    events: Arc<EventQueue<RemoteEvent>>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>>,
    shared: Arc<Mutex<Shared>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl RemoteConnection {
    /// Connects, sends `hello` with the invite's token and waits for `ready`; the whole sequence
    /// (TCP, TLS handshake, hello, ready) must finish within [`CONNECT_DEADLINE`], otherwise
    /// [`ClientError::Timeout`] (a host that accepts TCP and never finishes TLS cannot wedge it).
    pub async fn connect(
        invite: &PeerInvite,
        cadence_ms: i64,
        selection: Option<OwnerIdentity>,
    ) -> Result<Self, ClientError> {
        Self::connect_within(invite, cadence_ms, selection, CONNECT_DEADLINE).await
    }

    /// [`connect`](Self::connect) with another deadline.
    pub async fn connect_within(
        invite: &PeerInvite,
        cadence_ms: i64,
        selection: Option<OwnerIdentity>,
        deadline: Duration,
    ) -> Result<Self, ClientError> {
        invite.validate().map_err(ClientError::Invalid)?;
        tokio::time::timeout(deadline, Self::connect_inner(invite, cadence_ms, selection))
            .await
            .map_err(|_| ClientError::Timeout)?
    }

    async fn connect_inner(
        invite: &PeerInvite,
        cadence_ms: i64,
        selection: Option<OwnerIdentity>,
    ) -> Result<Self, ClientError> {
        let (stream, _) = connect(
            &invite.hostname,
            invite.port as u16,
            Some(invite.pin.clone()),
        )
        .await;
        let mut stream = stream.map_err(ClientError::Connection)?;
        let nonce = new_uuid();
        let mut hello = Subscription::of("hello");
        hello.token = Some(invite.token.clone());
        hello.cadence_ms = cadence_ms;
        hello.selection = selection;
        hello.nonce = Some(nonce.clone());
        let sent = continuous_now();
        send(&mut stream, &hello)
            .await
            .map_err(|e| ClientError::Connection(e.to_string()))?;
        let mut codec = FrameCodec::new();
        let mut queue = std::collections::VecDeque::new();
        let ready = {
            let m = next_message(&mut stream, &mut codec, &mut queue).await?;
            match m.kind.as_str() {
                "ready" => m,
                "denied" => return Err(ClientError::Denied),
                _ => return Err(ClientError::Invalid(WireError::Invalid)),
            }
        };
        let remote = ready
            .server_continuous
            .filter(|r| r.is_finite() && *r >= 0.0);
        if ready.nonce.as_deref() != Some(nonce.as_str()) || remote.is_none() {
            return Err(ClientError::Invalid(WireError::Invalid));
        }
        let now = continuous_now();
        let shared = Arc::new(Mutex::new(Shared {
            clock: Some(ClockReference::new(sent, now, remote.unwrap())),
            best_rtt: now - sent,
            last_clock_update: now,
            ..Default::default()
        }));
        let (rd, wr) = tokio::io::split(stream);
        // Requests are produced only by this object's own calls (no network input), so the
        // outgoing channel needs no bound beyond its caller's pace.
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let events = EventQueue::new();
        let pending: Arc<Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>> =
            Default::default();
        let writer = tokio::spawn(write_loop(wr, out_rx, shared.clone(), events.clone()));
        let reader = tokio::spawn(read_loop(
            rd,
            codec,
            queue,
            invite.host_id.clone(),
            shared.clone(),
            pending.clone(),
            events.clone(),
        ));
        Ok(RemoteConnection {
            invite: invite.clone(),
            app_version: ready.app_version,
            app_build: ready.app_build,
            out: out_tx,
            events,
            pending,
            shared,
            tasks: vec![writer, reader],
        })
    }

    fn send(&self, r: Subscription) -> bool {
        self.out.send(r).is_ok()
    }

    /// Changes cadence (250 live, 30000 widget, 0 pull-only) and the selected process.
    pub fn subscribe(&self, selection: Option<OwnerIdentity>, cadence_ms: i64) -> bool {
        let mut r = Subscription::of("subscribe");
        r.selection = selection;
        r.cadence_ms = cadence_ms;
        self.send(r)
    }

    /// Asks for one core's 10 s history (answered as [`RemoteEvent::History`]).
    pub fn history(&self, core: i64) -> bool {
        let mut r = Subscription::of("history");
        r.core = Some(core);
        self.send(r)
    }

    /// Sends a ping (answered as [`RemoteEvent::Pong`]); false while one is outstanding.
    pub fn ping(&self) -> bool {
        let nonce = new_uuid();
        {
            let mut s = self.shared.lock().unwrap();
            if s.ping_sent.is_some() {
                return false;
            }
            s.ping_sent = Some((nonce.clone(), continuous_now()));
        }
        let mut r = Subscription::of("ping");
        r.nonce = Some(nonce);
        self.send(r)
    }

    /// Seconds since the last ping was sent and not answered.
    pub fn ping_outstanding(&self) -> Option<f64> {
        self.shared
            .lock()
            .unwrap()
            .ping_sent
            .as_ref()
            .map(|p| continuous_now() - p.1)
    }

    /// Continuous time of the last snapshot (0 = none yet).
    pub fn last_arrival(&self) -> f64 {
        self.shared.lock().unwrap().last_arrival
    }

    /// One `samples` / `minutes` / `disks` / `update` / `signal` request; None on timeout or disconnect.
    pub async fn request(&self, mut r: Subscription, timeout: Duration) -> Option<ServerMessage> {
        let nonce = new_uuid();
        r.nonce = Some(nonce.clone());
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(nonce.clone(), tx);
        if !self.send(r) {
            self.pending.lock().unwrap().remove(&nonce);
            return None;
        }
        let result = tokio::time::timeout(timeout, rx)
            .await
            .ok()
            .and_then(Result::ok);
        self.pending.lock().unwrap().remove(&nonce);
        result
    }

    /// Asks the host to forget this token (answered as [`RemoteEvent::Revoked`]).
    pub fn revoke(&self) -> bool {
        self.send(Subscription::of("revoke"))
    }

    /// The next event; None once the connection is gone and every event was read. Snapshots
    /// are not queued up: an unread one is replaced by the next (its `age` is as of delivery).
    pub async fn next_event(&mut self) -> Option<RemoteEvent> {
        self.events.next().await
    }

    /// Events waiting to be read (at most one snapshot + [`EVENT_QUEUE_LIMIT`] + the final ones).
    pub fn queued_events(&self) -> usize {
        self.events.len()
    }

    /// Why the connection ended, if it did.
    pub fn closed(&self) -> Option<String> {
        self.shared.lock().unwrap().closed.clone()
    }

    /// Sends `bye` and closes.
    pub async fn bye(self) {
        let _ = self.out.send(Subscription::of("bye"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(self);
    }
}

impl Drop for RemoteConnection {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

fn finish(shared: &Mutex<Shared>, events: &EventQueue<RemoteEvent>, reason: String) {
    let mut s = shared.lock().unwrap();
    if s.closed.is_none() {
        s.closed = Some(reason.clone());
        events.push(RemoteEvent::Closed(reason));
        events.end();
    }
}

/// Queues a non-final event; a consumer that lets [`EVENT_QUEUE_LIMIT`] of them pile up ends the
/// connection (never unbounded memory).
fn deliver(events: &EventQueue<RemoteEvent>, e: RemoteEvent) -> Result<(), ClientError> {
    if events.push(e) {
        Ok(())
    } else {
        Err(ClientError::Connection("event queue full".into()))
    }
}

async fn write_loop(
    mut wr: WriteHalf<Stream>,
    mut rx: mpsc::UnboundedReceiver<Subscription>,
    shared: Arc<Mutex<Shared>>,
    events: Arc<EventQueue<RemoteEvent>>,
) {
    while let Some(r) = rx.recv().await {
        let bye = r.kind == "bye";
        if send(&mut wr, &r).await.is_err() {
            finish(&shared, &events, "send failed".into());
            return;
        }
        if bye {
            let _ = wr.shutdown().await;
            return;
        }
    }
}

async fn read_loop(
    mut rd: ReadHalf<Stream>,
    mut codec: FrameCodec,
    mut queue: std::collections::VecDeque<Vec<u8>>,
    host_id: String,
    shared: Arc<Mutex<Shared>>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>>,
    events: Arc<EventQueue<RemoteEvent>>,
) {
    let mut guard = SequenceGuard::new();
    let result: Result<(), ClientError> = async {
        loop {
            let m = next_message(&mut rd, &mut codec, &mut queue).await?;
            match m.kind.as_str() {
                "ready" | "pong" => {
                    let now = continuous_now();
                    let mut s = shared.lock().unwrap();
                    let Some((nonce, sent)) = s.ping_sent.clone() else {
                        return Err(ClientError::Invalid(WireError::Invalid));
                    };
                    let remote = m.server_continuous.filter(|r| r.is_finite() && *r >= 0.0);
                    if m.nonce.as_deref() != Some(nonce.as_str()) || remote.is_none() {
                        return Err(ClientError::Invalid(WireError::Invalid));
                    }
                    let rtt = now - sent;
                    if rtt <= s.best_rtt * 1.5 || now - s.last_clock_update >= 600.0 {
                        s.clock = Some(ClockReference::new(sent, now, remote.unwrap()));
                        s.best_rtt = if now - s.last_clock_update >= 600.0 {
                            rtt
                        } else {
                            s.best_rtt.min(rtt)
                        };
                        s.last_clock_update = now;
                    }
                    s.ping_sent = None;
                    drop(s);
                    deliver(&events, RemoteEvent::Pong { rtt })?;
                }
                "snapshot" => {
                    let snapshot = m.snapshot.ok_or(ClientError::Invalid(WireError::Invalid))?;
                    snapshot
                        .validate_rules(Some(&host_id), thermo_wire::Rules::MAC_0_15)
                        .map_err(ClientError::Invalid)?;
                    guard
                        .accept(&snapshot.session, snapshot.sequence)
                        .map_err(ClientError::Invalid)?;
                    let age = {
                        let mut s = shared.lock().unwrap();
                        let clock = s.clock.ok_or(ClientError::Invalid(WireError::Invalid))?;
                        s.latest_cores = Some(snapshot.host.cores);
                        let now = continuous_now();
                        s.last_arrival = now;
                        clock.age(snapshot.sample_continuous, now)
                    };
                    deliver(
                        &events,
                        RemoteEvent::Snapshot {
                            snapshot: Box::new(snapshot),
                            age,
                        },
                    )?;
                }
                "denied" => {
                    events.push(RemoteEvent::Denied);
                    return Err(ClientError::Denied);
                }
                "revoked" | "revoke-failed" => {
                    deliver(&events, RemoteEvent::Revoked(m.kind == "revoked"))?;
                }
                "samples" | "minutes" | "disks" | "busy" | "update" | "signal" => {
                    let Some(tx) = m
                        .nonce
                        .as_ref()
                        .and_then(|n| pending.lock().unwrap().remove(n))
                    else {
                        continue;
                    };
                    m.samples
                        .as_ref()
                        .map_or(Ok(()), |x| x.validate())
                        .map_err(ClientError::Invalid)?;
                    m.minutes
                        .as_ref()
                        .map_or(Ok(()), |x| x.validate())
                        .map_err(ClientError::Invalid)?;
                    m.disks
                        .as_ref()
                        .map_or(Ok(()), |x| x.validate())
                        .map_err(ClientError::Invalid)?;
                    m.update
                        .as_ref()
                        .map_or(Ok(()), |x| x.validate())
                        .map_err(ClientError::Invalid)?;
                    m.signal
                        .as_ref()
                        .map_or(Ok(()), |x| x.validate())
                        .map_err(ClientError::Invalid)?;
                    let _ = tx.send(m);
                }
                "history" => {
                    let h = m.history.ok_or(ClientError::Invalid(WireError::Invalid))?;
                    let Some(cores) = shared.lock().unwrap().latest_cores else {
                        continue;
                    };
                    h.validate(cores).map_err(ClientError::Invalid)?;
                    deliver(&events, RemoteEvent::History(h))?;
                }
                _ => return Err(ClientError::Invalid(WireError::Invalid)),
            }
        }
    }
    .await;
    pending.lock().unwrap().clear();
    finish(
        &shared,
        &events,
        result.err().map_or("closed".into(), |e| e.to_string()),
    );
}

/// Commands for a [`RemotePeer`].
enum PeerCommand {
    Subscribe {
        selection: Option<OwnerIdentity>,
        active: bool,
        core: Option<i64>,
    },
    Request(
        Box<Subscription>,
        Duration,
        oneshot::Sender<Option<ServerMessage>>,
    ),
    Stop,
}

/// Swift `RemotePeer`: keeps one connection to a paired host alive and forwards its events.
pub struct RemotePeer {
    commands: mpsc::UnboundedSender<PeerCommand>,
}

/// Sends requests through a [`RemotePeer`]'s connection without owning the peer: dropping it never
/// stops the peer, and it can be awaited without holding whatever holds the peer.
#[derive(Clone)]
pub struct PeerRequester {
    commands: mpsc::UnboundedSender<PeerCommand>,
}

impl PeerRequester {
    /// As [`RemotePeer::request`]; None when not connected, on timeout, or once the peer stopped.
    pub async fn request(&self, r: Subscription, timeout: Duration) -> Option<ServerMessage> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(PeerCommand::Request(Box::new(r), timeout, tx))
            .ok()?;
        rx.await.ok().flatten()
    }
}

/// The receiving end of a [`RemotePeer`]: bounded like a connection (one latest snapshot, one
/// latest state, at most [`EVENT_QUEUE_LIMIT`] other events). Dropping it stops the peer; a
/// consumer that lets the other events pile up past the limit stops it too (then `recv` gives the
/// queued events and None).
pub struct PeerEvents {
    queue: Arc<EventQueue<PeerEvent>>,
}

impl PeerEvents {
    /// The next event; None once the peer stopped and every event was read.
    pub async fn recv(&mut self) -> Option<PeerEvent> {
        self.queue.next().await
    }
    /// Events waiting to be read.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
}

impl Drop for PeerEvents {
    fn drop(&mut self) {
        self.queue.drop_receiver();
    }
}

/// State changes and data from a [`RemotePeer`].
#[derive(Debug, Clone)]
pub enum PeerEvent {
    Connected {
        app_version: Option<String>,
        app_build: Option<i64>,
    },
    Event(RemoteEvent),
    /// Disconnected; the next attempt follows after `retry` seconds.
    Offline {
        reason: String,
        retry: f64,
    },
    /// Signed out by the host (token denied); the peer stopped.
    SignedOut,
}

impl RemotePeer {
    /// Starts connecting (widget cadence, 30 s, until [`subscribe`](Self::subscribe) asks for live).
    pub fn start(invite: PeerInvite) -> (RemotePeer, PeerEvents) {
        let (tx, rx) = mpsc::unbounded_channel();
        let queue = EventQueue::new();
        let events = queue.clone();
        tokio::spawn(async move {
            peer_loop(invite, rx, &events).await;
            events.end();
        });
        (RemotePeer { commands: tx }, PeerEvents { queue })
    }
    /// Live (250 ms) or widget (30 s) cadence, selected process, selected core for history.
    pub fn subscribe(&self, selection: Option<OwnerIdentity>, active: bool, core: Option<i64>) {
        let _ = self.commands.send(PeerCommand::Subscribe {
            selection,
            active,
            core,
        });
    }
    /// One pull / update / signal request (10 s default timeout in the Mac); None when not connected.
    pub async fn request(&self, r: Subscription, timeout: Duration) -> Option<ServerMessage> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(PeerCommand::Request(Box::new(r), timeout, tx))
            .ok()?;
        rx.await.ok().flatten()
    }
    /// A handle for requests on this peer's connection (see [`PeerRequester`]).
    pub fn requester(&self) -> PeerRequester {
        PeerRequester {
            commands: self.commands.clone(),
        }
    }
    pub fn stop(&self) {
        let _ = self.commands.send(PeerCommand::Stop);
    }
}

impl Drop for RemotePeer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The next command; None (= stop) when the peer was stopped or its event receiver dropped.
async fn next_command(
    commands: &mut mpsc::UnboundedReceiver<PeerCommand>,
    events: &EventQueue<PeerEvent>,
) -> Option<PeerCommand> {
    tokio::select! {
        c = commands.recv() => match c {
            None | Some(PeerCommand::Stop) => None,
            c => c,
        },
        _ = events.receiver_gone() => None,
    }
}

/// Live (250 ms) or widget (30 s) cadence.
fn cadence_for(active: bool) -> i64 {
    if active {
        250
    } else {
        30000
    }
}

async fn peer_loop(
    invite: PeerInvite,
    mut commands: mpsc::UnboundedReceiver<PeerCommand>,
    events: &EventQueue<PeerEvent>,
) {
    let (mut selection, mut cadence, mut core): (Option<OwnerIdentity>, i64, Option<i64>) =
        (None, 30000, None);
    let mut retry = 1.0f64;
    // Offline wait before the next attempt: a subscribe change reconnects at once, a request is
    // answered None (no backoff skip), stop ends the peer.
    let mut wait_offline = None::<f64>;
    'outer: loop {
        if let Some(delay) = wait_offline.take() {
            let until = tokio::time::Instant::now() + Duration::from_secs_f64(delay);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(until) => break,
                    c = next_command(&mut commands, events) => match c {
                        None | Some(PeerCommand::Stop) => break 'outer,
                        Some(PeerCommand::Request(_, _, tx)) => { let _ = tx.send(None); }
                        Some(PeerCommand::Subscribe { selection: s, active, core: c }) => { selection = s; cadence = cadence_for(active); core = c; break }
                    }
                }
            }
        }
        let started = continuous_now();
        // The attempt itself is bounded by CONNECT_DEADLINE (Timeout → offline → retry).
        let attempt = tokio::select! {
            r = RemoteConnection::connect(&invite, cadence, selection.clone()) => r,
            c = next_command(&mut commands, events) => match c {
                None | Some(PeerCommand::Stop) => break 'outer,
                Some(PeerCommand::Request(_, _, tx)) => { let _ = tx.send(None); continue }
                Some(PeerCommand::Subscribe { selection: s, active, core: c }) => { selection = s; cadence = cadence_for(active); core = c; continue }
            }
        };
        let mut conn = match attempt {
            Ok(c) => c,
            Err(ClientError::Denied) => {
                events.push(PeerEvent::SignedOut);
                break;
            }
            Err(e) => {
                events.push(PeerEvent::Offline {
                    reason: e.to_string(),
                    retry,
                });
                wait_offline = Some(retry);
                retry = (retry * 2.0).min(30.0);
                continue;
            }
        };
        retry = 1.0;
        events.push(PeerEvent::Connected {
            app_version: conn.app_version.clone(),
            app_build: conn.app_build,
        });
        let (mut last_ping, mut last_history) = (continuous_now(), 0.0);
        let mut connected_at = started;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let reason = loop {
            tokio::select! {
                e = conn.next_event() => match e {
                    None => break "closed".to_string(),
                    Some(RemoteEvent::Denied) => { events.push(PeerEvent::SignedOut); break 'outer }
                    Some(RemoteEvent::Closed(r)) => break r,
                    Some(RemoteEvent::Revoked(true)) => { events.push(PeerEvent::Event(RemoteEvent::Revoked(true))); break 'outer }
                    Some(e) => {
                        // The consumer let EVENT_QUEUE_LIMIT events pile up: stop, don't grow.
                        if !events.push(PeerEvent::Event(e)) { conn.bye().await; break 'outer }
                    }
                },
                c = next_command(&mut commands, events) => match c {
                    None | Some(PeerCommand::Stop) => { conn.bye().await; break 'outer }
                    Some(PeerCommand::Request(r, t, tx)) => {
                        let conn_ref = &conn;
                        let reply = conn_ref.request(*r, t).await;
                        let _ = tx.send(reply);
                    }
                    Some(PeerCommand::Subscribe { selection: s, active, core: c }) => {
                        let next = cadence_for(active);
                        if s != selection || next != cadence || c != core {
                            if next != cadence { connected_at = continuous_now(); }
                            selection = s; cadence = next; core = c; last_history = 0.0;
                            conn.subscribe(selection.clone(), cadence);
                            if let (Some(c), 250) = (core, cadence) { conn.history(c); last_history = continuous_now(); }
                        }
                    }
                },
                _ = tick.tick() => {
                    let now = continuous_now();
                    if conn.ping_outstanding().is_some_and(|t| t > 10.0) { break "host does not answer".into() }
                    if now - conn.last_arrival().max(connected_at) > if cadence == 250 { 5.0 } else { 75.0 } { break "stream stalled".into() }
                    if conn.ping_outstanding().is_none() && now - last_ping >= 30.0 { conn.ping(); last_ping = now; }
                    if let (Some(c), 250) = (core, cadence) { if now - last_history >= 10.0 { conn.history(c); last_history = now; } }
                }
            }
        };
        drop(conn);
        events.push(PeerEvent::Offline { reason, retry });
        wait_offline = Some(retry);
        retry = (retry * 2.0).min(30.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(sequence: u64) -> RemoteEvent {
        RemoteEvent::Snapshot {
            snapshot: Box::new(SharedSnapshot {
                sequence,
                ..Default::default()
            }),
            age: 0.0,
        }
    }

    /// Review finding 7: whatever the network sends, an unread queue holds at most one snapshot,
    /// EVENT_QUEUE_LIMIT other events and the final ones; overflow is reported, not stored.
    #[tokio::test]
    async fn event_queue_is_bounded() {
        let q = EventQueue::<RemoteEvent>::new();
        for i in 0..10_000 {
            assert!(q.push(snap(i)));
        }
        assert_eq!(q.len(), 1);
        for _ in 0..EVENT_QUEUE_LIMIT {
            assert!(q.push(RemoteEvent::Pong { rtt: 0.1 }));
        }
        assert!(
            !q.push(RemoteEvent::Revoked(false)),
            "control overflow is refused"
        );
        assert!(
            q.push(snap(10_000)),
            "the latest snapshot is still replaced"
        );
        assert!(
            q.push(RemoteEvent::Closed("x".into())),
            "the final word always fits"
        );
        q.end();
        assert!(!q.push(snap(1)));
        assert_eq!(q.len(), EVENT_QUEUE_LIMIT + 2);
        let mut order = vec![];
        while let Some(e) = q.next().await {
            order.push(match e {
                RemoteEvent::Snapshot { snapshot, .. } => format!("s{}", snapshot.sequence),
                RemoteEvent::Pong { .. } => "p".into(),
                RemoteEvent::Closed(_) => "c".into(),
                e => panic!("{e:?}"),
            });
        }
        // The newest snapshot moves behind the events that arrived before it; close is last.
        assert_eq!(order.len(), EVENT_QUEUE_LIMIT + 2);
        assert_eq!(order[EVENT_QUEUE_LIMIT], "s10000");
        assert_eq!(order.last().unwrap(), "c");
    }

    #[tokio::test]
    async fn peer_state_is_replaceable_and_receiver_drop_is_seen() {
        let q = EventQueue::<PeerEvent>::new();
        for i in 0..100 {
            q.push(PeerEvent::Offline {
                reason: "x".into(),
                retry: i as f64,
            });
        }
        assert_eq!(q.len(), 1);
        match q.next().await {
            Some(PeerEvent::Offline { retry, .. }) => assert_eq!(retry, 99.0),
            e => panic!("{e:?}"),
        }
        let waiter = {
            let q = q.clone();
            tokio::spawn(async move { q.receiver_gone().await })
        };
        tokio::task::yield_now().await;
        q.drop_receiver();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        // Also when it already happened.
        tokio::time::timeout(Duration::from_secs(1), q.receiver_gone())
            .await
            .unwrap();
    }
}

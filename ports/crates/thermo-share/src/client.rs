//! The share client: `AccountLogin` (`Sources/ThermoApp/AccountLogin.swift`) and `RemotePeer`
//! (`Sources/ThermoApp/Sharing.swift`).
//!
//! Sign-in is two steps, so a password is only ever sent to an already confirmed certificate:
//! [`fetch_pin`] reads the certificate fingerprint and sends nothing; [`login`] connects only if the
//! certificate matches that pin and returns a [`PeerInvite`] with the new token. With the invite,
//! [`RemoteConnection`] is one authenticated connection and [`RemotePeer`] keeps one alive
//! (reconnect 1 → 30 s, ping every 30 s, stale-stream detection, stop on `denied`).

use crate::tls::{client_config, server_name};
use std::collections::HashMap;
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
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

type Stream = TlsStream<TcpStream>;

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
    w.write_all(&packet).await?;
    w.flush().await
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
    events: mpsc::UnboundedReceiver<RemoteEvent>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>>,
    shared: Arc<Mutex<Shared>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl RemoteConnection {
    /// Connects, sends `hello` with the invite's token and waits up to 5 s for `ready`.
    pub async fn connect(
        invite: &PeerInvite,
        cadence_ms: i64,
        selection: Option<OwnerIdentity>,
    ) -> Result<Self, ClientError> {
        invite.validate().map_err(ClientError::Invalid)?;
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
        let ready = tokio::time::timeout(Duration::from_secs(5), async {
            let m = next_message(&mut stream, &mut codec, &mut queue).await?;
            match m.kind.as_str() {
                "ready" => Ok(m),
                "denied" => Err(ClientError::Denied),
                _ => Err(ClientError::Invalid(WireError::Invalid)),
            }
        })
        .await
        .map_err(|_| ClientError::Timeout)??;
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
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let pending: Arc<Mutex<HashMap<String, oneshot::Sender<ServerMessage>>>> =
            Default::default();
        let writer = tokio::spawn(write_loop(wr, out_rx, shared.clone(), ev_tx.clone()));
        let reader = tokio::spawn(read_loop(
            rd,
            codec,
            queue,
            invite.host_id.clone(),
            shared.clone(),
            pending.clone(),
            ev_tx,
        ));
        Ok(RemoteConnection {
            invite: invite.clone(),
            app_version: ready.app_version,
            app_build: ready.app_build,
            out: out_tx,
            events: ev_rx,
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

    /// One `samples` / `minutes` / `disks` / `update` request; None on timeout or disconnect.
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

    /// The next event; None once the connection is gone and every event was read.
    pub async fn next_event(&mut self) -> Option<RemoteEvent> {
        self.events.recv().await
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

fn finish(shared: &Mutex<Shared>, events: &mpsc::UnboundedSender<RemoteEvent>, reason: String) {
    let mut s = shared.lock().unwrap();
    if s.closed.is_none() {
        s.closed = Some(reason.clone());
        let _ = events.send(RemoteEvent::Closed(reason));
    }
}

async fn write_loop(
    mut wr: WriteHalf<Stream>,
    mut rx: mpsc::UnboundedReceiver<Subscription>,
    shared: Arc<Mutex<Shared>>,
    events: mpsc::UnboundedSender<RemoteEvent>,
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
    events: mpsc::UnboundedSender<RemoteEvent>,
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
                    let _ = events.send(RemoteEvent::Pong { rtt });
                }
                "snapshot" => {
                    let snapshot = m.snapshot.ok_or(ClientError::Invalid(WireError::Invalid))?;
                    snapshot
                        .validate(Some(&host_id))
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
                    let _ = events.send(RemoteEvent::Snapshot {
                        snapshot: Box::new(snapshot),
                        age,
                    });
                }
                "denied" => {
                    let _ = events.send(RemoteEvent::Denied);
                    return Err(ClientError::Denied);
                }
                "revoked" | "revoke-failed" => {
                    let _ = events.send(RemoteEvent::Revoked(m.kind == "revoked"));
                }
                "samples" | "minutes" | "disks" | "busy" | "update" => {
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
                    let _ = tx.send(m);
                }
                "history" => {
                    let h = m.history.ok_or(ClientError::Invalid(WireError::Invalid))?;
                    let Some(cores) = shared.lock().unwrap().latest_cores else {
                        continue;
                    };
                    h.validate(cores).map_err(ClientError::Invalid)?;
                    let _ = events.send(RemoteEvent::History(h));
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
    pub fn start(invite: PeerInvite) -> (RemotePeer, mpsc::UnboundedReceiver<PeerEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        tokio::spawn(peer_loop(invite, rx, ev_tx));
        (RemotePeer { commands: tx }, ev_rx)
    }
    /// Live (250 ms) or widget (30 s) cadence, selected process, selected core for history.
    pub fn subscribe(&self, selection: Option<OwnerIdentity>, active: bool, core: Option<i64>) {
        let _ = self.commands.send(PeerCommand::Subscribe {
            selection,
            active,
            core,
        });
    }
    /// One pull / update request (10 s default timeout in the Mac); None when not connected.
    pub async fn request(&self, r: Subscription, timeout: Duration) -> Option<ServerMessage> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .send(PeerCommand::Request(Box::new(r), timeout, tx))
            .ok()?;
        rx.await.ok().flatten()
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

async fn peer_loop(
    invite: PeerInvite,
    mut commands: mpsc::UnboundedReceiver<PeerCommand>,
    events: mpsc::UnboundedSender<PeerEvent>,
) {
    let (mut selection, mut cadence, mut core): (Option<OwnerIdentity>, i64, Option<i64>) =
        (None, 30000, None);
    let mut retry = 1.0f64;
    'outer: loop {
        let started = continuous_now();
        let attempt = tokio::select! {
            r = RemoteConnection::connect(&invite, cadence, selection.clone()) => r,
            c = commands.recv() => match c {
                None | Some(PeerCommand::Stop) => break 'outer,
                Some(PeerCommand::Request(_, _, tx)) => { let _ = tx.send(None); continue }
                Some(PeerCommand::Subscribe { selection: s, active, core: c }) => { selection = s; cadence = if active { 250 } else { 30000 }; core = c; continue }
            }
        };
        let mut conn = match attempt {
            Ok(c) => c,
            Err(ClientError::Denied) => {
                let _ = events.send(PeerEvent::SignedOut);
                break;
            }
            Err(e) => {
                let _ = events.send(PeerEvent::Offline {
                    reason: e.to_string(),
                    retry,
                });
                let delay = retry;
                retry = (retry * 2.0).min(30.0);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs_f64(delay)) => continue,
                    c = commands.recv() => match c {
                        None | Some(PeerCommand::Stop) => break 'outer,
                        Some(PeerCommand::Request(_, _, tx)) => { let _ = tx.send(None); continue }
                        Some(PeerCommand::Subscribe { selection: s, active, core: c }) => { selection = s; cadence = if active { 250 } else { 30000 }; core = c; continue }
                    }
                }
            }
        };
        retry = 1.0;
        let _ = events.send(PeerEvent::Connected {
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
                    Some(RemoteEvent::Denied) => { let _ = events.send(PeerEvent::SignedOut); break 'outer }
                    Some(RemoteEvent::Closed(r)) => break r,
                    Some(RemoteEvent::Revoked(true)) => { let _ = events.send(PeerEvent::Event(RemoteEvent::Revoked(true))); break 'outer }
                    Some(e) => { let _ = events.send(PeerEvent::Event(e)); }
                },
                c = commands.recv() => match c {
                    None | Some(PeerCommand::Stop) => { conn.bye().await; break 'outer }
                    Some(PeerCommand::Request(r, t, tx)) => {
                        let conn_ref = &conn;
                        let reply = conn_ref.request(*r, t).await;
                        let _ = tx.send(reply);
                    }
                    Some(PeerCommand::Subscribe { selection: s, active, core: c }) => {
                        let next = if active { 250 } else { 30000 };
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
        let _ = events.send(PeerEvent::Offline { reason, retry });
        let delay = retry;
        retry = (retry * 2.0).min(30.0);
        tokio::time::sleep(Duration::from_secs_f64(delay)).await;
    }
}

//! Rust client ↔ Rust server over loopback TLS 1.3.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thermo_core::private_files::PrivateDir;
use thermo_share::client::{
    fetch_pin, login, LoginError, PeerEvent, RemoteConnection, RemoteEvent, RemotePeer,
};
use thermo_share::{ServerOptions, ShareServer, ShareSource};
use thermo_wire::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Fake {
    host_id: Mutex<String>,
    demand: Mutex<Vec<bool>>,
    selections: Mutex<Vec<Vec<OwnerIdentity>>>,
    updates: AtomicUsize,
    signals: Mutex<Vec<SignalRequest>>,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Fake {
            host_id: Mutex::new(String::new()),
            demand: Mutex::new(vec![]),
            selections: Mutex::new(vec![]),
            updates: AtomicUsize::new(0),
            signals: Mutex::new(vec![]),
        })
    }
}

fn session() -> String {
    "A1B2C3D4-E5F6-4711-8899-AABBCCDDEEFF".into()
}

fn reading(seq: u64) -> Reading {
    let mut r = Reading::new(1_762_870_000.0 + seq as f64, 4);
    r.seq = seq;
    r.cpu = Some(seq as f64 % 100.0);
    r
}

impl ShareSource for Fake {
    fn history(&self, core: usize) -> Option<CoreHistory> {
        Some(CoreHistory {
            core: core as i64,
            bins: vec![CoreHistoryBin {
                id: 1,
                load: Some(5.0),
                covered_ns: 0,
                owners: vec![],
                shares: vec![],
            }],
        })
    }
    fn supports_pull(&self) -> bool {
        true
    }
    fn samples(&self, after: Option<&ReadingCursor>, max: usize) -> Option<SamplesReply> {
        let from = after.map_or(1, |a| a.seq + 1);
        let readings: Vec<Reading> = (from..=300).take(max).map(reading).collect();
        Some(SamplesReply {
            session: session(),
            observed_at: 1.0,
            oldest_seq: Some(1),
            newest_seq: Some(300),
            gap: false,
            readings,
        })
    }
    fn minutes(&self, _after: Option<f64>, max: usize) -> Option<MinutesReply> {
        let rows = (0..3.min(max))
            .map(|i| MinuteRow::new(1_762_869_960.0 + 60.0 * i as f64, 60))
            .collect();
        Some(MinutesReply {
            observed_at: 2.0,
            rows,
            more: false,
        })
    }
    fn disks(&self) -> Option<DisksReply> {
        Some(DisksReply {
            observed_at: 3.0,
            measured_at: Some(2.5),
            disks: vec![DiskSpace::new("NVMe", "C:\\", "NTFS", 1000, 400)],
        })
    }
    fn update(&self) -> Option<UpdateReply> {
        self.updates.fetch_add(1, Ordering::SeqCst);
        Some(UpdateReply::new(
            UpdateState::UpToDate,
            Some("0.15.0".into()),
            Some(114),
            None,
            None,
        ))
    }
    fn signal(&self, request: &SignalRequest) -> Option<SignalReply> {
        request.validate().unwrap();
        self.signals.lock().unwrap().push(request.clone());
        Some(SignalReply::new(
            SignalState::Sent,
            Some("notepad.exe".into()),
            None,
        ))
    }
    fn selection_changed(&self, owners: Vec<OwnerIdentity>) {
        self.selections.lock().unwrap().push(owners);
    }
    fn demand_changed(&self, live: bool) {
        self.demand.lock().unwrap().push(live);
    }
}

fn snapshot(host_id: &str, sequence: u64) -> SharedSnapshot {
    let mut s = SharedSnapshot::default();
    s.host.id = host_id.into();
    s.host.name = "PC".into();
    s.host.cores = 2;
    s.host.groups = vec![CoreGroupInfo {
        name: "CPU".into(),
        ids: vec![0, 1],
    }];
    s.session = session();
    s.sequence = sequence;
    s.sample_continuous = thermo_core::clock::continuous_now();
    s.sample_unix = thermo_core::clock::unix_now();
    s.cores = (0..2)
        .map(|i| CoreReading {
            id: i,
            live: Some(10.0),
            rolling: Some(9.0),
            sample_coverage: 1.0,
            shares: vec![],
        })
        .collect();
    s.validate(None).unwrap();
    s
}

async fn server(dir: &PrivateDir, source: Arc<Fake>) -> ShareServer {
    let mut o = ServerOptions::new(dir.clone(), "Test PC");
    o.bind = "127.0.0.1:0".parse().unwrap();
    o.app_version = Some("0.15.0".into());
    o.app_build = Some(114);
    let s = ShareServer::start(o, source.clone()).await.unwrap();
    *source.host_id.lock().unwrap() = s.host_id();
    s
}

fn temp_dir(tag: &str) -> PrivateDir {
    PrivateDir::new(std::env::temp_dir().join(format!(
        "thermo-share-{tag}-{}",
        thermo_core::accounts::new_uuid()
    )))
}

/// Publishes snapshots every 50 ms until the returned handle is dropped.
fn publisher(server: Arc<ShareServer>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut seq = 1;
        loop {
            server.publish(snapshot(&server.host_id(), seq));
            seq += 1;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_token_stream_and_pull() {
    let dir = temp_dir("main");
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record(
                "homehub",
                "correct horse battery",
                &[1; 16],
                100_000,
                1_762_870_000.0,
            )
            .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let source = Fake::new();
    let server = Arc::new(server(&dir, source.clone()).await);
    let port = server.local_addr().port();
    let pin = fetch_pin("127.0.0.1", port).await.unwrap();
    assert_eq!(pin, server.pin());
    for _ in 0..50 {
        if server.sessions() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        server.sessions(),
        0,
        "fetch_pin sends nothing and leaves nothing"
    );

    // Wrong password → denied; then the username is throttled (same reply).
    assert_eq!(
        login(
            "127.0.0.1",
            port,
            &pin,
            "homehub",
            "wrong password",
            "Rust test"
        )
        .await,
        Err(LoginError::Denied)
    );
    let started = std::time::Instant::now();
    assert_eq!(
        login(
            "127.0.0.1",
            port,
            &pin,
            "homehub",
            "correct horse battery",
            "Rust test"
        )
        .await,
        Err(LoginError::Denied),
        "throttled for 1 s"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let invite = login(
        "127.0.0.1",
        port,
        &pin,
        "homehub",
        "correct horse battery",
        "Rust test",
    )
    .await
    .unwrap();
    invite.validate().unwrap();
    assert_eq!(invite.host_id, server.host_id());
    assert_eq!(invite.name, "Test PC");
    let config = server.config();
    assert_eq!(config.clients.len(), 1);
    let tag = config.clients.values().next().unwrap();
    assert!(
        tag.starts_with("acct:homehub:1762870000000:Rust test"),
        "{tag}"
    );
    // The config on disk is what a Mac would read.
    let on_disk = dir.load_config().unwrap();
    assert_eq!(on_disk.clients, config.clients);
    assert!(on_disk.enabled);

    // Reconnect with the token, live cadence; snapshots flow.
    let publish = publisher(server.clone());
    let selection = OwnerIdentity::new(4242, 7, "application");
    let mut conn = RemoteConnection::connect(&invite, 250, Some(selection.clone()))
        .await
        .unwrap();
    assert_eq!(conn.app_version.as_deref(), Some("0.15.0"));
    assert_eq!(conn.app_build, Some(114));
    let mut snapshots = 0;
    let mut last = 0;
    while snapshots < 5 {
        match tokio::time::timeout(Duration::from_secs(3), conn.next_event())
            .await
            .unwrap()
            .unwrap()
        {
            RemoteEvent::Snapshot { snapshot, age } => {
                assert!(snapshot.sequence > last);
                last = snapshot.sequence;
                assert!((0.0..1.0).contains(&age), "{age}");
                snapshots += 1;
            }
            e => panic!("unexpected {e:?}"),
        }
    }
    assert_eq!(server.connections(), 1);
    assert_eq!(source.demand.lock().unwrap().last(), Some(&true));
    assert_eq!(
        source.selections.lock().unwrap().last().unwrap(),
        &vec![selection]
    );

    // Pull API.
    let mut r = Subscription::of("samples");
    r.after = Some(ReadingCursor {
        session: session(),
        seq: 290,
    });
    r.max = Some(300);
    let m = conn.request(r, Duration::from_secs(5)).await.unwrap();
    assert_eq!(m.kind, "samples");
    assert_eq!(m.samples.unwrap().readings.len(), 10);
    tokio::time::sleep(Duration::from_millis(210)).await;
    let m = conn
        .request(Subscription::of("minutes"), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(m.minutes.unwrap().rows.len(), 3);
    // Too fast → busy.
    let m = conn
        .request(Subscription::of("disks"), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(m.kind, "busy");
    tokio::time::sleep(Duration::from_millis(210)).await;
    let m = conn
        .request(Subscription::of("disks"), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(m.disks.unwrap().disks[0].fs, "NTFS");
    // Remote update: one answer, then throttled for 20 s.
    let m = conn
        .request(Subscription::of("update"), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(m.update.unwrap().known(), Some(UpdateState::UpToDate));
    let m = conn
        .request(Subscription::of("update"), Duration::from_secs(5))
        .await
        .unwrap();
    let busy = m.update.unwrap();
    assert_eq!(busy.known(), Some(UpdateState::Busy));
    assert_eq!(busy.installed_build, Some(114));
    assert_eq!(source.updates.load(Ordering::SeqCst), 1);
    // History and ping.
    assert!(conn.history(1));
    assert!(conn.ping());
    let (mut history, mut pong) = (false, false);
    while !(history && pong) {
        match tokio::time::timeout(Duration::from_secs(3), conn.next_event())
            .await
            .unwrap()
            .unwrap()
        {
            RemoteEvent::History(h) => {
                assert_eq!(h.core, 1);
                history = true
            }
            RemoteEvent::Pong { rtt } => {
                assert!(rtt < 1.0);
                pong = true
            }
            RemoteEvent::Snapshot { .. } => {}
            e => panic!("unexpected {e:?}"),
        }
    }
    // Pull-only cadence stops pushed snapshots and live demand.
    assert!(conn.subscribe(None, 0));
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(10), conn.next_event()).await
    {
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(400), conn.next_event())
            .await
            .is_err(),
        "no snapshots at cadence 0"
    );
    assert_eq!(source.demand.lock().unwrap().last(), Some(&false));

    // Account removed (CLI path): the token dies within the sweep, the client is told "denied".
    assert!(dir.remove_account("homehub").unwrap());
    server.sweep_accounts();
    assert_eq!(server.config().clients.len(), 0);
    match tokio::time::timeout(Duration::from_secs(3), conn.next_event())
        .await
        .unwrap()
    {
        Some(RemoteEvent::Closed(_)) | None => {}
        e => panic!("expected close, got {e:?}"),
    }
    match RemoteConnection::connect(&invite, 250, None).await {
        Err(thermo_share::ClientError::Denied) => {}
        Err(e) => panic!("expected denied, got {e}"),
        Ok(_) => panic!("revoked token accepted"),
    }
    publish.abort();
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_pin_oversized_frames_and_unauthenticated_limits() {
    let dir = temp_dir("limits");
    let source = Fake::new();
    let server = server(&dir, source).await;
    let port = server.local_addr().port();
    // Wrong pin: the password is never sent.
    let wrong = "0".repeat(64);
    assert_eq!(
        login("127.0.0.1", port, &wrong, "homehub", "password1", "x").await,
        Err(LoginError::PinChanged)
    );
    assert_eq!(
        login("127.0.0.1", port, "short", "homehub", "password1", "x").await,
        Err(LoginError::Input)
    );
    // A token connection to the wrong pin fails before anything is sent.
    let invite = PeerInvite {
        major: 1,
        host_id: server.host_id(),
        name: "x".into(),
        hostname: "127.0.0.1".into(),
        pin: wrong,
        token: thermo_wire::util::base64_encode(&[1; 32]),
        port: port as i64,
    };
    assert!(matches!(
        RemoteConnection::connect(&invite, 250, None).await,
        Err(thermo_share::ClientError::Connection(_))
    ));
    // An unknown token is denied (not a lockout of the address).
    let invite = PeerInvite {
        pin: server.pin().into(),
        ..invite
    };
    assert!(matches!(
        RemoteConnection::connect(&invite, 250, None).await,
        Err(thermo_share::ClientError::Denied)
    ));

    // Raw TLS: an oversized frame (> 16 KiB request cap) closes the connection.
    let (config, _) = thermo_share::tls::client_config(Some(server.pin().into()));
    let connector = tokio_rustls::TlsConnector::from(config);
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut tls = connector
        .connect(thermo_share::tls::server_name("127.0.0.1"), tcp)
        .await
        .unwrap();
    tls.write_all(&(16_385u32).to_be_bytes()).await.unwrap();
    tls.write_all(&[b' '; 1000]).await.unwrap();
    tls.flush().await.unwrap();
    let mut buf = [0u8; 16];
    let n = tokio::time::timeout(Duration::from_secs(3), tls.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0, "server must close on an oversized frame");
    // Silence: closed after 2 s without a first message.
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut tls = connector
        .connect(thermo_share::tls::server_name("127.0.0.1"), tcp)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let n = tokio::time::timeout(Duration::from_secs(5), tls.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);
    assert!(
        started.elapsed() >= Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    // TLS 1.2 cannot be negotiated: rustls is built without its `tls12` feature.
    // After several failed sessions the address is refused for a minute.
    assert!(server.sessions() == 0);
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_peer_keeps_one_snapshot_and_peer_reconnects() {
    let dir = temp_dir("slow");
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record("hub", "password12", &[2; 16], 100_000, 1_762_870_000.0)
                .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let source = Fake::new();
    let server = Arc::new(server(&dir, source).await);
    let port = server.local_addr().port();
    let invite = login("127.0.0.1", port, server.pin(), "hub", "password12", "slow")
        .await
        .unwrap();
    // A peer that never reads: the server keeps one packet in flight and one replaceable snapshot,
    // and closes the peer when a send takes over 5 s.
    let (config, _) = thermo_share::tls::client_config(Some(server.pin().into()));
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut raw = tokio_rustls::TlsConnector::from(config)
        .connect(thermo_share::tls::server_name("127.0.0.1"), tcp)
        .await
        .unwrap();
    let mut hello = Subscription::of("hello");
    hello.token = Some(invite.token.clone());
    hello.nonce = Some("n".into());
    let data = serde_json::to_vec(&hello).unwrap();
    raw.write_all(&FrameCodec::packet(&data).unwrap())
        .await
        .unwrap();
    raw.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.connections(), 1);
    let mut big = snapshot(&server.host_id(), 1);
    big.owners = (0..200)
        .map(|i| {
            OwnerInfo::new(
                OwnerIdentity::new(1000 + i, 5, "application"),
                &"x".repeat(60),
            )
        })
        .collect();
    let first_publish = std::time::Instant::now();
    for i in 1..3000 {
        big.sequence = i;
        server.publish(big.clone());
        assert!(server.queued_packets() <= 2, "{}", server.queued_packets());
    }
    let started = std::time::Instant::now();
    while server.connections() > 0 && started.elapsed() < Duration::from_secs(8) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        server.connections(),
        0,
        "stuck peer closed after the 5 s send timeout"
    );
    // The send that blocks starts during the publish loop, so the 5 s timeout ends at least 5 s after
    // the first publish.
    assert!(
        first_publish.elapsed() >= Duration::from_millis(4900),
        "{:?}",
        first_publish.elapsed()
    );
    drop(raw);
    // The reconnecting peer: comes up, streams live, survives a server-side close.
    let publish = publisher(server.clone());
    // As on the Mac, the first history request may go out before the first snapshot (its reply is
    // then dropped) and is repeated after 10 s, hence the 16 s deadline.
    let (peer, mut events) = RemotePeer::start(invite.clone());
    peer.subscribe(None, true, Some(0));
    let mut got = (false, 0, false);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(16);
    while tokio::time::Instant::now() < deadline && !(got.0 && got.1 >= 3 && got.2) {
        match tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            PeerEvent::Connected { app_build, .. } => {
                assert_eq!(app_build, Some(114));
                got.0 = true
            }
            PeerEvent::Event(RemoteEvent::Snapshot { .. }) => got.1 += 1,
            PeerEvent::Event(RemoteEvent::History(_)) => got.2 = true,
            PeerEvent::Event(_) => {}
            e => panic!("unexpected {e:?}"),
        }
    }
    assert!(got.0 && got.1 >= 3 && got.2, "{got:?}");
    let reply = peer
        .request(Subscription::of("disks"), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(reply.kind, "disks");
    // Revoking the device signs the peer out.
    let hash = server.config().clients.keys().next().unwrap().clone();
    assert!(server.revoke_token(&hash));
    let mut signed_out = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !signed_out {
        if let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(5), events.recv()).await {
            signed_out = matches!(e, PeerEvent::SignedOut);
        }
    }
    assert!(signed_out);
    publish.abort();
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

/// Every Mac identity is an X.509 v1 certificate from LibreSSL; the Rust client must accept it
/// (regression: webpki rejected it as UnsupportedCertVersion during the first live interop run).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mac_style_v1_certificate() {
    let dir = temp_dir("v1");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mac-identity-v1");
    std::fs::create_dir_all(dir.identity_dir()).unwrap();
    for f in ["key.pem", "cert.der"] {
        std::fs::copy(fixture.join(f), dir.identity_dir().join(f)).unwrap();
    }
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record("mac", "password12", &[3; 16], 100_000, 1_762_870_000.0)
                .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let server = server(&dir, Fake::new()).await;
    let cert = std::fs::read(fixture.join("cert.der")).unwrap();
    assert_eq!(server.pin(), thermo_core::accounts::sha256_hex(&cert));
    let port = server.local_addr().port();
    let pin = fetch_pin("127.0.0.1", port).await.unwrap();
    assert_eq!(pin, server.pin());
    let invite = login("127.0.0.1", port, &pin, "mac", "password12", "v1")
        .await
        .unwrap();
    let conn = RemoteConnection::connect(&invite, 30000, None)
        .await
        .unwrap();
    assert_eq!(conn.app_build, Some(114));
    let (oid, _, key) = thermo_share::tls::spki(&cert).unwrap();
    assert_eq!(oid, vec![0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
    assert_eq!(key.len(), 65);
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

async fn account_server(tag: &str) -> (PrivateDir, Arc<ShareServer>, PeerInvite) {
    let dir = temp_dir(tag);
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record("lag", "password12", &[4; 16], 100_000, 1_762_870_000.0)
                .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let server = Arc::new(server(&dir, Fake::new()).await);
    let port = server.local_addr().port();
    let invite = login("127.0.0.1", port, server.pin(), "lag", "password12", tag)
        .await
        .unwrap();
    (dir, server, invite)
}

/// Review finding 7: a consumer that does not read keeps one snapshot (the newest), not a backlog.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_consumer_keeps_only_the_latest_snapshot() {
    let (dir, server, invite) = account_server("backlog").await;
    let mut conn = RemoteConnection::connect(&invite, 250, None).await.unwrap();
    let host = server.host_id();
    let mut most = 0;
    for seq in 1..=300 {
        server.publish(snapshot(&host, seq));
        tokio::time::sleep(Duration::from_millis(2)).await;
        most = most.max(conn.queued_events());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        most <= 1,
        "queued {most} snapshots behind a consumer that does not read"
    );
    assert!(conn.last_arrival() > 0.0);
    let mut delivered = vec![];
    while let Ok(Some(e)) =
        tokio::time::timeout(Duration::from_millis(300), conn.next_event()).await
    {
        match e {
            RemoteEvent::Snapshot { snapshot, age } => {
                // The age is as of delivery: it includes the ~500 ms it waited.
                assert!(age >= 0.4, "{age}");
                delivered.push(snapshot.sequence)
            }
            e => panic!("unexpected {e:?}"),
        }
    }
    assert_eq!(
        delivered,
        vec![300],
        "only the newest snapshot is delivered"
    );
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

/// Review finding 7: the peer's own event buffer is bounded the same way, and dropping the
/// receiver releases the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peer_events_are_bounded_and_dropping_them_stops_the_peer() {
    let (dir, server, invite) = account_server("peer-backlog").await;
    let (peer, mut events) = RemotePeer::start(invite);
    peer.subscribe(None, true, None);
    let started = std::time::Instant::now();
    while server.connections() == 0 && started.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(server.connections(), 1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let host = server.host_id();
    for seq in 1..=300 {
        server.publish(snapshot(&host, seq));
        tokio::time::sleep(Duration::from_millis(2)).await;
        // one latest state (Connected) + one latest snapshot
        assert!(events.queued() <= 2, "{}", events.queued());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut snapshots = vec![];
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await {
        match e {
            PeerEvent::Connected { .. } => {}
            PeerEvent::Event(RemoteEvent::Snapshot { snapshot, .. }) => {
                snapshots.push(snapshot.sequence)
            }
            PeerEvent::Event(RemoteEvent::Pong { .. }) => {}
            e => panic!("unexpected {e:?}"),
        }
    }
    assert_eq!(snapshots, vec![300]);
    // Nobody listens any more: the peer says bye and the host sees the connection go. The stream
    // keeps flowing meanwhile, so this is not the 5 s stale-stream reconnect.
    let publish = {
        let server = server.clone();
        tokio::spawn(async move {
            for seq in 301..100_000 {
                server.publish(snapshot(&server.host_id(), seq));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
    };
    drop(events);
    let started = std::time::Instant::now();
    while server.connections() > 0 && started.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        server.connections(),
        0,
        "peer still connected after its receiver was dropped"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(server.connections(), 0, "stopped peer reconnected");
    publish.abort();
    drop(peer);
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

/// Review finding 8: a host that accepts TCP and never answers the TLS handshake. The token
/// connection times out (instead of hanging), and the peer goes offline and tries again on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_tls_handshake_times_out_and_peer_retries() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let counter = accepted.clone();
    let mute = tokio::spawn(async move {
        let mut held = vec![];
        while let Ok((socket, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            held.push(socket); // read nothing, write nothing, keep it open
        }
    });
    let invite = PeerInvite {
        major: 1,
        host_id: thermo_core::accounts::new_uuid(),
        name: "mute".into(),
        hostname: "127.0.0.1".into(),
        pin: "0".repeat(64),
        token: thermo_wire::util::base64_encode(&[1; 32]),
        port: port as i64,
    };
    invite.validate().unwrap();
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        RemoteConnection::connect(&invite, 250, None),
    )
    .await
    .expect("connect hangs on a stalled TLS handshake");
    assert!(
        matches!(result, Err(thermo_share::ClientError::Timeout)),
        "{:?}",
        result.err()
    );
    assert!(
        started.elapsed() >= Duration::from_millis(4500),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(accepted.load(Ordering::SeqCst), 1);

    // The peer: offline with the timeout, then a second attempt without any command.
    let (peer, mut events) = RemotePeer::start(invite);
    match tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("peer never reports the stalled attempt")
    {
        Some(PeerEvent::Offline { reason, retry }) => {
            assert_eq!(reason, "timed out");
            assert_eq!(retry, 1.0);
        }
        e => panic!("unexpected {e:?}"),
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while accepted.load(Ordering::SeqCst) < 3 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        accepted.load(Ordering::SeqCst) >= 3,
        "peer did not try again"
    );
    peer.stop();
    mute.abort();
}

/// "signal" (Mac 0.17): the source answers with the request as sent; at most 5 per 10 s, then `busy`
/// without asking the source; a "signal" without a target is invalid and ends the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signal_requests_are_answered_and_throttled() {
    let dir = temp_dir("signal");
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record("sig", "password12", &[5; 16], 100_000, 1_762_870_000.0)
                .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let source = Fake::new();
    let server = Arc::new(server(&dir, source.clone()).await);
    let port = server.local_addr().port();
    let invite = login(
        "127.0.0.1",
        port,
        server.pin(),
        "sig",
        "password12",
        "signal",
    )
    .await
    .unwrap();
    let conn = RemoteConnection::connect(&invite, 30000, None)
        .await
        .unwrap();
    let ask = |pid: i64, action: ProcessAction| {
        let mut r = Subscription::of("signal");
        r.cadence_ms = 0;
        r.signal = Some(SignalRequest::new(pid, 1_763_000_000_123_456, action));
        r
    };
    for i in 0..5 {
        let action = if i % 2 == 0 {
            ProcessAction::Quit
        } else {
            ProcessAction::ForceQuit
        };
        let m = conn
            .request(ask(4000 + i, action), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(m.kind, "signal");
        let reply = m.signal.unwrap();
        assert_eq!(reply.known(), Some(SignalState::Sent));
        assert_eq!(reply.name.as_deref(), Some("notepad.exe"));
    }
    let m = conn
        .request(ask(4999, ProcessAction::Quit), Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(m.signal.unwrap().known(), Some(SignalState::Busy));
    let seen = source.signals.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        5,
        "the throttled request never reached the source"
    );
    assert_eq!(
        (seen[0].pid, seen[1].known_action()),
        (4000, Some(ProcessAction::ForceQuit))
    );
    // A target-less "signal" is not a valid request: the server drops the session.
    let mut bare = Subscription::of("signal");
    bare.cadence_ms = 0;
    assert!(conn.request(bare, Duration::from_secs(3)).await.is_none());
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

/// A host whose source has no "signal" handler (Thermo for Linux) answers `failed` with a clear
/// message and keeps the connection; the next request on it still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signal_without_a_handler_is_answered_not_dropped() {
    struct NoHandler;
    impl ShareSource for NoHandler {}
    let dir = temp_dir("nosignal");
    dir.update_accounts(|f| {
        f.accounts.push(
            thermo_core::accounts::record(
                "nosig",
                "password12",
                &[6; 16],
                100_000,
                1_762_870_000.0,
            )
            .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let mut o = ServerOptions::new(dir.clone(), "Linux box");
    o.bind = "127.0.0.1:0".parse().unwrap();
    let server = ShareServer::start(o, Arc::new(NoHandler)).await.unwrap();
    let port = server.local_addr().port();
    let invite = login(
        "127.0.0.1",
        port,
        server.pin(),
        "nosig",
        "password12",
        "nosig",
    )
    .await
    .unwrap();
    let conn = RemoteConnection::connect(&invite, 30000, None)
        .await
        .unwrap();
    let mut r = Subscription::of("signal");
    r.cadence_ms = 0;
    r.signal = Some(SignalRequest::new(
        4242,
        1_763_000_000_123_456,
        ProcessAction::Quit,
    ));
    for _ in 0..2 {
        // Answered both times: the first answer did not end the session.
        let m = conn
            .request(r.clone(), Duration::from_secs(5))
            .await
            .unwrap();
        let reply = m.signal.unwrap();
        assert_eq!(reply.known(), Some(SignalState::Failed));
        assert_eq!(
            reply.message.as_deref(),
            Some(thermo_share::server::NO_SIGNAL_HANDLER)
        );
    }
    assert!(conn.closed().is_none(), "the session is still up");
    server.shutdown();
    std::fs::remove_dir_all(&dir.root).unwrap();
}

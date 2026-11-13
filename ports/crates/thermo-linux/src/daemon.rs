//! `thermod`: the headless Linux daemon (`thermo.service`). One process, one user (`thermo`):
//!
//! ```text
//! LinuxCollector (/proc, hwmon, amdgpu, RAPL) ──sample──► HostModel ──► SharedSnapshot ──► ShareServer :49286
//!        paced at `hz` while a viewer watches live, `idle_hz` otherwise        │  pull API (samples/minutes/disks)
//!                                                                              │  history, accounts/login
//!                                         /run/thermo/status.json ◄── every 2 s │  "update" → update::remote
//! ```
//!
//! The share server, accounts, tokens and identity are exactly the Windows app's (`thermo-share`,
//! `thermo_core::private_files` in `/var/lib/thermo/Sharing`), so a Mac signs in with `thermo hosts
//! login` and an account made with `sudo thermo accounts add`. The daemon holds `instance.lock` in
//! that directory for its lifetime: pairing changes from the CLI refuse (exit 5) while it runs.
//! Remote quit ("signal") is not served: no handler, so a request for it is invalid here.

use crate::layout::Layout;
use crate::status::{self_usage, DaemonStatus, SharingStatus};
use crate::update::config::Settings;
use std::fs::{File, OpenOptions};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thermo_core::clock::{continuous_now, unix_now};
use thermo_core::host::{HostModel, SourceKind};
use thermo_core::private_files::PrivateDir;
use thermo_share::{ServerOptions, ShareServer, ShareSource};
use thermo_sys::linux::LinuxCollector;
use thermo_sys::model::{Collector, SampleOptions};
use thermo_sys::pacing::Pacer;
use thermo_wire::{
    CoreHistory, DisksReply, MinutesReply, OwnerIdentity, ReadingCursor, SamplesReply, UpdateReply,
};

#[derive(Debug, Clone)]
pub struct Options {
    pub layout: Layout,
    /// Rate while a viewer subscribes live (250 ms): 4, 2 or 1 Hz.
    pub hz: u32,
    /// Rate otherwise.
    pub idle_hz: u32,
    pub share: bool,
    pub bind: Option<SocketAddr>,
    /// Include `power` / extended source names for Macs from 0.15 (off: a 0.14 Mac would reject).
    pub extended_sources: bool,
    /// Stop after this many samples (tests, overhead measurement).
    pub max_samples: Option<u64>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            layout: Layout::system(),
            hz: 4,
            idle_hz: 1,
            share: true,
            bind: None,
            extended_sources: false,
            max_samples: None,
        }
    }
}

pub fn log(line: &str) {
    // stderr goes to the journal (systemd adds the timestamp).
    eprintln!("{line}");
}

struct Source {
    model: Arc<Mutex<HostModel>>,
    selections: Arc<Mutex<Vec<OwnerIdentity>>>,
    live: Arc<AtomicBool>,
    layout: Layout,
    last_remote: Arc<Mutex<Option<String>>>,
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
    /// "Update all" from another computer: check the feed here and, if a newer build is
    /// installable, ask the root updater unit (`update::run::remote`).
    fn update(&self) -> Option<UpdateReply> {
        let reply = match Settings::load(self.layout.clone(), None) {
            Ok(s) => crate::update::run::remote(&s, "another computer"),
            Err(e) => UpdateReply::new(
                thermo_wire::UpdateState::Unconfigured,
                Some(thermo_version::VERSION.into()),
                Some(thermo_version::BUILD),
                None,
                Some(e),
            ),
        };
        log(&format!(
            "update request: {} {}",
            reply.state,
            reply.message.as_deref().unwrap_or("")
        ));
        if let Ok(mut l) = self.last_remote.lock() {
            *l = Some(format!(
                "{} at {}",
                reply.state,
                thermo_service::update::fsutil::now_iso()
            ));
        }
        Some(reply)
    }
    fn selection_changed(&self, owners: Vec<OwnerIdentity>) {
        if let Ok(mut s) = self.selections.lock() {
            *s = owners;
        }
    }
    fn demand_changed(&self, live: bool) {
        self.live.store(live, Ordering::SeqCst);
    }
}

/// Exclusive `instance.lock` in the sharing directory (the app's single-instance rule).
fn instance_lock(private: &PrivateDir) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = private.root.join("instance.lock");
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(format!("another thermod holds {}", path.display()))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(format!("{}: {e}", path.display())),
    }
}

/// Blocks SIGTERM/SIGINT/SIGHUP in every thread and waits for them on one: returns the stop flag.
fn signals() -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        let flag = stop.clone();
        std::thread::Builder::new()
            .name("signals".into())
            .spawn(move || loop {
                let mut sig: libc::c_int = 0;
                if libc::sigwait(&set, &mut sig) == 0 {
                    log(&format!("thermod: signal {sig}, stopping"));
                    flag.store(true, Ordering::SeqCst);
                    if sig != libc::SIGHUP {
                        return;
                    }
                }
            })
            .ok();
    }
    stop
}

fn private_dir(p: &std::path::Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("{}: {e}", p.display()))
}

/// One collector sample into the model; returns the sample (for the status file).
pub fn ingest(
    collector: &mut LinuxCollector,
    model: &mut HostModel,
    hz: u32,
    continuous: f64,
) -> thermo_sys::model::Sample {
    let s = collector.sample();
    // A CPU went offline or came online: the collector rebuilt its topology for the new set
    // (review round 1, finding 5); the model starts over on it before this sample.
    if collector.take_topology_change() {
        let t = collector.topology();
        log(&format!(
            "thermod: CPU set changed to {} CPUs {:?}",
            t.logical_cpus,
            collector.host_extra().kernel_ids
        ));
        model.replace_topology(t);
    }
    model.hz = hz;
    model.ingest_sample(&s, continuous);
    s
}

pub fn run(o: Options) -> Result<(), String> {
    let stop = signals();
    let l = o.layout.clone();
    private_dir(&l.state(), 0o750)?;
    private_dir(&l.history(), 0o700)?;
    std::fs::create_dir_all(l.run()).map_err(|e| format!("{}: {e}", l.run().display()))?;
    let private = PrivateDir::new(l.sharing());
    private
        .prepare()
        .map_err(|e| format!("{}: {e}", private.root.display()))?;
    let _instance = instance_lock(&private)?;
    let config = private.load_config().map_err(|e| {
        format!(
            "{}: {e} (fix or move it away; it is never overwritten)",
            private.config_path().display()
        )
    })?;
    if !private.config_path().exists() {
        private
            .save_config(&config)
            .map_err(|e| format!("{}: {e}", private.config_path().display()))?;
    }
    let host_id = config.host_id.clone();
    let mut collector = LinuxCollector::new();
    let topo = collector.topology().clone();
    let extra = collector.host_extra().clone();
    let mut model = HostModel::new(host_id.clone(), topo.host_name.clone(), l.history());
    model.set_topology(&topo);
    model.source = SourceKind::InProcess;
    model.hz = o.idle_hz;
    let model = Arc::new(Mutex::new(model));
    let diag = collector.diagnostics();
    log(&format!(
        "thermod {} (build {}) on {} ({}), {} CPUs {:?}, boot time from {}, hwmon: {}",
        thermo_version::VERSION,
        thermo_version::BUILD,
        topo.os_name,
        extra.kernel.as_deref().unwrap_or("?"),
        topo.logical_cpus,
        topo.groups
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>(),
        diag["bootTimeSource"].as_str().unwrap_or("?"),
        diag["hwmon"].as_array().map(|a| a.len()).unwrap_or(0)
    ));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("thermod-net")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let live = Arc::new(AtomicBool::new(false));
    let selections = Arc::new(Mutex::new(Vec::new()));
    let last_remote = Arc::new(Mutex::new(None));
    let server: Arc<Mutex<Option<ShareServer>>> = Arc::new(Mutex::new(None));
    let share_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let published = Arc::new(AtomicU64::new(0));
    let source = Arc::new(Source {
        model: model.clone(),
        selections: selections.clone(),
        live: live.clone(),
        layout: l.clone(),
        last_remote: last_remote.clone(),
    });
    let start_server = |srv: &Arc<Mutex<Option<ShareServer>>>| {
        let mut options = ServerOptions::new(private.clone(), topo.host_name.clone());
        if let Some(b) = o.bind {
            options.bind = b;
        }
        options.app_version = Some(thermo_version::VERSION.into());
        options.app_build = Some(thermo_version::BUILD);
        let r = rt.block_on(async {
            ShareServer::prepare(options)
                .await
                .and_then(|p| p.activate(source.clone()))
        });
        match r {
            Ok(s) => {
                log(&format!(
                    "sharing: listening on {} (pin {})",
                    s.local_addr(),
                    s.pin()
                ));
                *srv.lock().unwrap() = Some(s);
                *share_error.lock().unwrap() = None;
            }
            Err(e) => {
                log(&format!("sharing: cannot start: {e} (retrying every 10 s)"));
                *share_error.lock().unwrap() = Some(e.to_string());
            }
        }
    };
    if o.share {
        start_server(&server);
    }
    let started = unix_now();
    collector.set_options(SampleOptions {
        sensors_every_ms: 1000,
        ..SampleOptions::default()
    });
    let mut hz = o.idle_hz;
    let mut pacer = Pacer::new(hz as f64);
    let mut last_status = Instant::now() - Duration::from_secs(10);
    let mut last_retry = Instant::now();
    let mut last_shared = 0.0f64;
    let mut samples = 0u64;
    while !stop.load(Ordering::SeqCst) {
        let want = if live.load(Ordering::SeqCst) {
            o.hz
        } else {
            o.idle_hz
        };
        if want != hz {
            hz = want;
            pacer = Pacer::new(hz as f64);
            collector.set_options(SampleOptions {
                sensors_every_ms: if hz >= 4 { 250 } else { 1000 },
                ..SampleOptions::default()
            });
        }
        pacer.wait();
        if stop.load(Ordering::SeqCst) {
            break;
        }
        samples += 1;
        let (s, shared) = {
            let mut m = model.lock().unwrap();
            let s = ingest(&mut collector, &mut m, hz, continuous_now());
            let fast = live.load(Ordering::SeqCst);
            let seq = m.snapshot_sequence();
            let now = continuous_now();
            let due = (fast || seq.is_multiple_of(hz.max(1) as u64))
                && (fast || seq <= 24 || now - last_shared >= 30.0);
            let shared = if due {
                last_shared = now;
                let sel = selections.lock().map(|x| x.clone()).unwrap_or_default();
                m.shared(&sel, o.extended_sources)
            } else {
                None
            };
            (s, shared)
        };
        if let Some(snap) = shared {
            if let Some(srv) = server.lock().unwrap().as_ref() {
                srv.publish(snap);
                published.fetch_add(1, Ordering::SeqCst);
            }
        }
        if o.share
            && server.lock().unwrap().is_none()
            && last_retry.elapsed() >= Duration::from_secs(10)
        {
            last_retry = Instant::now();
            start_server(&server);
        }
        if last_status.elapsed() >= Duration::from_secs(2) {
            last_status = Instant::now();
            let st = status(
                &o,
                &s,
                &model,
                &server,
                &share_error,
                &published,
                &last_remote,
                &live,
                started,
                samples,
                hz,
                &private,
                &extra,
                &topo.os_name,
            );
            if let Err(e) = st.save(&l.status_file()) {
                log(&format!("status: {}: {e}", l.status_file().display()));
            }
        }
        if o.max_samples.is_some_and(|m| samples >= m) {
            break;
        }
    }
    if let Some(s) = server.lock().unwrap().take() {
        s.shutdown();
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    log("thermod: stopped");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn status(
    o: &Options,
    s: &thermo_sys::model::Sample,
    model: &Arc<Mutex<HostModel>>,
    server: &Arc<Mutex<Option<ShareServer>>>,
    share_error: &Arc<Mutex<Option<String>>>,
    published: &AtomicU64,
    last_remote: &Arc<Mutex<Option<String>>>,
    live: &AtomicBool,
    started: f64,
    samples: u64,
    hz: u32,
    private: &PrivateDir,
    extra: &thermo_sys::linux::topology::HostExtra,
    os_name: &str,
) -> DaemonStatus {
    let (cpu_seconds, rss) = self_usage();
    let (name, cores, invalid) = {
        let m = model.lock().unwrap();
        (m.host_name(), m.cores(), m.invalid)
    };
    let srv = server.lock().unwrap();
    let accounts = private
        .load_accounts()
        .map(|a| a.accounts.len())
        .unwrap_or(0);
    let sharing = SharingStatus {
        enabled: o.share,
        listening: srv.is_some(),
        bind: srv.as_ref().map(|x| x.local_addr().to_string()),
        pin: srv.as_ref().map(|x| x.pin().to_string()),
        fingerprint: srv
            .as_ref()
            .map(|x| thermo_core::accounts::fingerprint_display(x.pin())),
        host_id: srv.as_ref().map(|x| x.host_id()),
        connections: srv.as_ref().map(|x| x.connections()).unwrap_or(0),
        sessions: srv.as_ref().map(|x| x.sessions()).unwrap_or(0),
        accounts,
        published: published.load(Ordering::SeqCst),
        invalid_snapshots: invalid,
        last_error: share_error.lock().unwrap().clone(),
    };
    let watts = |p: &thermo_sys::model::Avail<thermo_sys::model::PowerReading>, what: &str| match p
    {
        thermo_sys::model::Avail::Ok(r) => {
            format!("{what}: {:.1} W ({}, {})", r.watts, r.label, r.source)
        }
        thermo_sys::model::Avail::Unavailable(why) => format!("{what}: unavailable ({why})"),
    };
    let mut power = vec![watts(&s.power.cpu, "cpu"), watts(&s.power.gpu, "gpu")];
    power.extend(
        s.power
            .extra
            .iter()
            .map(|r| format!("{}: {:.1} W ({})", r.label, r.watts, r.source)),
    );
    DaemonStatus {
        schema: DaemonStatus::SCHEMA,
        version: thermo_version::VERSION.into(),
        build: thermo_version::BUILD,
        pid: std::process::id(),
        started_at: started,
        updated_at: unix_now(),
        host_name: name,
        os: os_name.to_string(),
        kernel: extra.kernel.clone(),
        cores,
        sample_hz: hz,
        hz: o.hz,
        idle_hz: o.idle_hz,
        samples,
        live_viewers: live.load(Ordering::SeqCst),
        sensors: s
            .sensors
            .iter()
            .map(|x| format!("{} {:.1} °C ({})", x.label, x.celsius, x.source))
            .collect(),
        gaps: s
            .sensor_gaps
            .iter()
            .map(|g| format!("{}: {}", g.label, g.reason))
            .collect(),
        gpu: Some(match &s.gpu {
            thermo_sys::model::Avail::Ok(g) => format!(
                "{} {}",
                g.adapters
                    .iter()
                    .filter_map(|a| a.name.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
                g.total_percent
                    .map(|p| format!("{p:.0} %"))
                    .unwrap_or_else(|| "?".into())
            ),
            thermo_sys::model::Avail::Unavailable(why) => format!("unavailable ({why})"),
        }),
        power,
        cpu_seconds,
        rss_bytes: rss,
        sharing,
        simulate: o.layout.simulate(),
        last_remote_update: last_remote.lock().unwrap().clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thermo_sys::linux::Roots;

    /// Review round 2, finding 10: replacing CPUs keeps count and groups but changes which CPU a
    /// dense id names: a new session (set together with the reset of the rolling ledger, the
    /// counter window and the history bins), valid snapshots afterwards.
    #[test]
    fn cpu_replacement_with_the_same_count_starts_over() {
        for (tag, l3, before, after) in [
            ("single", None, [0u32, 1], [0u32, 2]),
            (
                "clusters",
                Some(["0-1", "0-1", "2-3", "2-3"]),
                [0, 2],
                [1, 2],
            ),
        ] {
            let root =
                std::env::temp_dir().join(format!("thermod-replace-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let w = |p: &str, t: &str| {
                let p = root.join(p);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, t).unwrap();
            };
            w(
                "proc/meminfo",
                "MemTotal: 1048576 kB\nMemAvailable: 524288 kB\nMemFree: 1000 kB\n",
            );
            w("proc/self/mountinfo", "");
            if let Some(l3) = l3 {
                for (k, list) in l3.iter().enumerate() {
                    w(
                        &format!("sys/devices/system/cpu/cpu{k}/cache/index3/level"),
                        "3\n",
                    );
                    w(
                        &format!("sys/devices/system/cpu/cpu{k}/cache/index3/shared_cpu_list"),
                        list,
                    );
                }
            }
            let stat = |ids: [u32; 2], n: u64| {
                let t: String = ids
                    .iter()
                    .map(|k| format!("cpu{k} {} 0 0 {} 0 0 0 0 0 0\n", 50 * n, 50 * n))
                    .collect();
                w("proc/stat", &t);
            };
            stat(before, 0);
            let mut c = LinuxCollector::with_roots(Roots::under(&root));
            let mut m = HostModel::new(
                "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into(),
                "test".into(),
                root.join("History"),
            );
            m.set_topology(c.topology());
            let mut t = 100.0;
            for n in 1..4 {
                stat(before, n);
                t += 1.0;
                ingest(&mut c, &mut m, 1, t);
            }
            let session = m.session().to_string();
            let groups = m.shared(&[], false).expect("snapshot before").host.groups;
            stat(after, 4);
            t += 1.0;
            ingest(&mut c, &mut m, 1, t);
            assert_eq!(c.host_extra().kernel_ids, after.to_vec(), "{tag}");
            assert_eq!(m.cores(), 2, "{tag}: same count");
            assert_ne!(m.session(), session, "{tag}: a new session for other CPUs");
            stat(after, 5);
            t += 1.0;
            ingest(&mut c, &mut m, 1, t);
            let snap = m.shared(&[], false).expect("valid after the replacement");
            assert_eq!(
                snap.host.groups, groups,
                "{tag}: count and groups look the same"
            );
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Review round 1, finding 5: a CPU going offline reaches the model as a new topology (new
    /// session, accumulators restarted) and the remaining CPUs keep producing valid snapshots.
    #[test]
    fn cpu_set_change_reaches_the_model() {
        let root = std::env::temp_dir().join(format!("thermod-hotplug-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let w = |p: &str, t: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        };
        w(
            "proc/meminfo",
            "MemTotal: 1048576 kB\nMemAvailable: 524288 kB\nMemFree: 1000 kB\n",
        );
        w("proc/self/mountinfo", "");
        w(
            "etc/os-release",
            "PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\n",
        );
        let stat = |rows: &[(u32, u64, u64)]| {
            let mut t = String::new();
            for (k, b, i) in rows {
                t += &format!("cpu{k} {b} 0 0 {i} 0 0 0 0 0 0\n");
            }
            w("proc/stat", &t);
        };
        stat(&[(0, 0, 0), (1, 0, 0)]);
        let mut c = LinuxCollector::with_roots(Roots::under(&root));
        let mut m = HostModel::new(
            "0F8E6C3A-5B1D-4C2E-9A7F-112233445566".into(),
            "test".into(),
            root.join("History"),
        );
        m.set_topology(c.topology());
        let mut t = 100.0;
        let mut step = |c: &mut LinuxCollector, m: &mut HostModel| {
            t += 1.0;
            ingest(c, m, 1, t);
        };
        step(&mut c, &mut m);
        stat(&[(0, 50, 50), (1, 20, 80)]);
        step(&mut c, &mut m);
        let session = m.session().to_string();
        assert_eq!(m.cores(), 2);
        stat(&[(0, 100, 100)]); // cpu1 offline
        step(&mut c, &mut m);
        assert_eq!(m.cores(), 1, "the model follows the collector's CPU set");
        assert_ne!(
            m.session(),
            session,
            "a new session for the new core numbering"
        );
        stat(&[(0, 150, 150)]);
        step(&mut c, &mut m);
        let snap = m.shared(&[], false).expect("a valid snapshot with one CPU");
        assert_eq!(snap.host.cores, 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}

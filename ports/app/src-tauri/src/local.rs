//! This PC as a Thermo host: the feed that fills the [`HostModel`] and the Mac 0.13 trace-demand
//! rule.
//!
//! Feed (Windows): the ThermoCollector service over `\\.\pipe\thermo-collector` (counters at the
//! sample rate + 250 ms ETW attribution frames on demand). When the service is not running or not
//! reachable, an unprivileged in-process `WindowsCollector` takes over (counters, processes, GPU,
//! memory, disks, sensors — no per-core attribution) and the UI says so, exactly as the Mac runs on
//! CPU counters without its root helper; the pipe is retried every 10 s and wins when it appears.
//!
//! Trace demand ([`thermo_core::rolling::TraceDemand`]): the breakdown is asked for while a visible
//! Thermo window shows this PC or a remote viewer subscribes at 250 ms, plus 15 s linger, or always
//! when Settings → "Měřit rozpad pořád" is on. The app owns the linger and keeps consuming frames
//! during it; the service (default `--trace-linger 0`) stops ETW as soon as the app says off.

use crate::adapter::{HostModel, SourceKind};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use thermo_core::rolling::TraceDemand;

/// Shared between the feed thread, the sampler, the share server and Settings.
pub struct Control {
    pub hz: AtomicU32,
    pub demand: Mutex<TraceDemand>,
    /// Effective "trace wanted" as last evaluated (for the status line).
    pub wanted: AtomicBool,
    pub stop: AtomicBool,
    /// Last feed problem (pipe error), for the log and diagnostics.
    pub last_error: Mutex<Option<String>>,
    pub service_connects: AtomicU64,
    pub fallback_starts: AtomicU64,
}

impl Control {
    pub fn new(hz: u32, always: bool) -> Arc<Control> {
        Arc::new(Control {
            hz: AtomicU32::new(hz),
            demand: Mutex::new({
                let mut d = TraceDemand::default();
                d.always = always;
                d
            }),
            wanted: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            last_error: Mutex::new(None),
            service_connects: AtomicU64::new(0),
            fallback_starts: AtomicU64::new(0),
        })
    }
    pub fn set_visible(&self, visible: bool) {
        if let Ok(mut d) = self.demand.lock() {
            d.visible = visible;
        }
    }
    pub fn set_remote(&self, remote: bool) {
        if let Ok(mut d) = self.demand.lock() {
            d.remote = remote;
        }
    }
    pub fn set_always(&self, always: bool) {
        if let Ok(mut d) = self.demand.lock() {
            d.always = always;
        }
    }
    /// Evaluates the rule now (this is also what ends the linger).
    pub fn trace_wanted(&self) -> bool {
        let w = self
            .demand
            .lock()
            .map(|mut d| d.wanted(thermo_core::clock::continuous_now()))
            .unwrap_or(false);
        self.wanted.store(w, Ordering::SeqCst);
        w
    }
}

/// The UI's status of the local source (`portStatus` in the UI snapshot): which collector, and the
/// Mac's trace status line when the breakdown is not shown.
pub fn status(model: &HostModel, control: &Control) -> Value {
    let wanted = control.wanted.load(Ordering::SeqCst);
    let denied = control
        .last_error
        .lock()
        .ok()
        .and_then(|e| e.clone())
        .is_some_and(|e| e.starts_with(thermo_service::endpoint::DENIED_PREFIX));
    let (cs, en) = match model.source {
        SourceKind::InProcess if denied => (
            format!(
                "Služba ThermoCollector odmítá tento účet: není ve skupině „{g}“, nebo byl přidán až po přihlášení (odhlaste se a přihlaste znovu); čítače CPU běží",
                g = thermo_service::install::GROUP_NAME
            ),
            format!(
                "The ThermoCollector service refuses this account: it is not in the group \"{g}\", or was added after this sign-in (sign out and in again); CPU counters are running",
                g = thermo_service::install::GROUP_NAME
            ),
        ),
        SourceKind::InProcess => (
            "Služba ThermoCollector není dostupná; čítače CPU běží".to_string(),
            "The ThermoCollector service is not available; CPU counters are running".to_string(),
        ),
        SourceKind::None => (
            "Připojování ke sběrači…".into(),
            "Connecting to the collector…".into(),
        ),
        SourceKind::Service if model.trace_available() => (String::new(), String::new()),
        SourceKind::Service if !wanted => (
            "Rozpad se spustí po otevření okna".into(),
            "The breakdown starts when a window opens".into(),
        ),
        SourceKind::Service => match &model.trace_reason {
            Some(r) => (
                format!("Sběrač nelze spustit: {r}"),
                format!("The collector cannot start: {r}"),
            ),
            None if model.trace_running => (
                "Čekání na aktuální rozpad…".into(),
                "Waiting for the current breakdown…".into(),
            ),
            None => (
                "Spouštění rozpadu…".into(),
                "Starting the breakdown…".into(),
            ),
        },
    };
    json!({"source": model.source.name(), "traceStatus": cs, "traceStatusEn": en})
}

/// Called after every ingested sample, outside the model lock (publishes to the share server).
pub type AfterSample = Arc<dyn Fn() + Send + Sync>;

#[cfg(windows)]
pub fn start(model: Arc<Mutex<HostModel>>, control: Arc<Control>, after: AfterSample) {
    let _ = std::thread::Builder::new()
        .name("thermo-feed".into())
        .spawn(move || win::feed(model, control, after));
}

#[cfg(not(windows))]
pub fn start(_model: Arc<Mutex<HostModel>>, _control: Arc<Control>, _after: AfterSample) {}

#[cfg(windows)]
mod win {
    use super::*;
    use std::time::{Duration, Instant};
    use thermo_service::protocol::{ClientMessage, ServerMessage};
    use thermo_service::win::client::CollectorClient;
    use thermo_sys::model::Collector;
    use thermo_sys::pacing::Pacer;
    use thermo_sys::windows::WindowsCollector;

    const RETRY_SERVICE: Duration = Duration::from_secs(10);

    pub fn feed(model: Arc<Mutex<HostModel>>, control: Arc<Control>, after: AfterSample) {
        let mut fallback: Option<WindowsCollector> = None;
        while !control.stop.load(Ordering::SeqCst) {
            match CollectorClient::connect(None, "thermo-app", 3000) {
                Ok((client, hello)) => {
                    control.service_connects.fetch_add(1, Ordering::SeqCst);
                    crate::log(&format!(
                        "collector service connected (thermo-service {} pid {}, as {:?})",
                        hello.server_version, hello.pid, hello.client_user
                    ));
                    fallback = None;
                    if let Ok(mut m) = model.lock() {
                        m.set_topology(&hello.topology);
                        m.source = SourceKind::Service;
                    }
                    let why = service(client, &model, &control, &after);
                    crate::log(&format!("collector service connection ended: {why}"));
                    if let Ok(mut e) = control.last_error.lock() {
                        *e = Some(why);
                    }
                    if let Ok(mut m) = model.lock() {
                        m.trace_stopped();
                    }
                }
                Err(e) => {
                    let first = control
                        .last_error
                        .lock()
                        .map(|l| l.as_deref() != Some(e.as_str()))
                        .unwrap_or(true);
                    if first {
                        crate::log(&format!("collector service not reachable: {e}"));
                    }
                    if let Ok(mut l) = control.last_error.lock() {
                        *l = Some(e);
                    }
                }
            }
            if control.stop.load(Ordering::SeqCst) {
                break;
            }
            // In-process counters until the next attempt.
            if fallback.is_none() {
                match WindowsCollector::new() {
                    Ok(c) => {
                        control.fallback_starts.fetch_add(1, Ordering::SeqCst);
                        crate::log("in-process collector started (no per-core attribution)");
                        if let Ok(mut m) = model.lock() {
                            m.set_topology(c.topology());
                            m.source = SourceKind::InProcess;
                            m.trace_stopped();
                        }
                        fallback = Some(c);
                    }
                    Err(e) => {
                        crate::log(&format!("in-process collector failed: {e}"));
                        std::thread::sleep(RETRY_SERVICE);
                        continue;
                    }
                }
            }
            if let Some(c) = fallback.as_mut() {
                if let Ok(mut m) = model.lock() {
                    m.source = SourceKind::InProcess;
                }
                in_process(c, &model, &control, &after, RETRY_SERVICE);
            }
        }
    }

    fn service(
        mut client: CollectorClient,
        model: &Arc<Mutex<HostModel>>,
        control: &Control,
        after: &AfterSample,
    ) -> String {
        let mut hz = 0u32;
        let mut trace: Option<bool> = None;
        let mut last_frame = Instant::now();
        loop {
            if control.stop.load(Ordering::SeqCst) {
                let _ = client.send(&ClientMessage::Trace { on: false });
                let _ = client.send(&ClientMessage::Subscribe { hz: 0 });
                return "app stopping".into();
            }
            let want_hz = crate::source::valid_rate(control.hz.load(Ordering::SeqCst));
            if want_hz != hz {
                if let Err(e) = client.send(&ClientMessage::Subscribe { hz: want_hz }) {
                    return e.to_string();
                }
                hz = want_hz;
                last_frame = Instant::now();
                if let Ok(mut m) = model.lock() {
                    m.hz = hz;
                }
            }
            let want_trace = control.trace_wanted();
            if trace != Some(want_trace) {
                if let Err(e) = client.send(&ClientMessage::Trace { on: want_trace }) {
                    return e.to_string();
                }
                crate::log(&format!(
                    "trace demand: {}",
                    if want_trace { "on" } else { "off" }
                ));
                trace = Some(want_trace);
                if !want_trace {
                    if let Ok(mut m) = model.lock() {
                        m.trace_stopped();
                    }
                }
            }
            if last_frame.elapsed() > Duration::from_secs(5) {
                return "no sample for 5 s".into();
            }
            match client.recv(100) {
                Ok(None) => {}
                Ok(Some(ServerMessage::Frame { sample })) => {
                    last_frame = Instant::now();
                    let now = thermo_core::clock::continuous_now();
                    if let Ok(mut m) = model.lock() {
                        m.ingest_sample(&sample, now);
                    }
                    after();
                }
                Ok(Some(ServerMessage::TraceFrame { frame })) => {
                    if trace == Some(true) {
                        if let Ok(mut m) = model.lock() {
                            m.trace_running = true;
                            m.ingest_trace(&frame);
                        }
                    }
                }
                Ok(Some(ServerMessage::TraceState {
                    running, reason, ..
                })) => {
                    if let Ok(mut m) = model.lock() {
                        m.trace_running = running && trace == Some(true);
                        m.trace_reason = reason.clone();
                        if !running {
                            m.trace_stopped();
                            m.trace_reason = reason;
                        }
                    }
                }
                Ok(Some(ServerMessage::Hello { topology, .. })) => {
                    if let Ok(mut m) = model.lock() {
                        m.set_topology(&topology);
                    }
                }
                Ok(Some(ServerMessage::Error { message })) => {
                    return format!("collector error: {message}")
                }
                Ok(Some(ServerMessage::Pong)) => {}
                // The update runner replaces the installation: quit (crate::updates).
                Ok(Some(ServerMessage::UpdateQuit { run_id })) => {
                    crate::updates::quit_for_update(&run_id);
                    return "quit for an update".into();
                }
                Ok(Some(ServerMessage::Update { .. })) => {}
                Err(e) => return e.to_string(),
            }
        }
    }

    fn in_process(
        c: &mut WindowsCollector,
        model: &Arc<Mutex<HostModel>>,
        control: &Control,
        after: &AfterSample,
        run: Duration,
    ) {
        let started = Instant::now();
        let mut hz = crate::source::valid_rate(control.hz.load(Ordering::SeqCst));
        let mut pacer = Pacer::new(hz as f64);
        if let Ok(mut m) = model.lock() {
            m.hz = hz;
        }
        while started.elapsed() < run && !control.stop.load(Ordering::SeqCst) {
            let want = crate::source::valid_rate(control.hz.load(Ordering::SeqCst));
            if want != hz {
                hz = want;
                pacer = Pacer::new(hz as f64);
                if let Ok(mut m) = model.lock() {
                    m.hz = hz;
                }
            }
            // Evaluated so the linger runs and the status line is right; nothing to start here.
            control.trace_wanted();
            pacer.wait();
            let sample = c.sample();
            let now = thermo_core::clock::continuous_now();
            if let Ok(mut m) = model.lock() {
                m.ingest_sample(&sample, now);
            }
            after();
        }
    }
}

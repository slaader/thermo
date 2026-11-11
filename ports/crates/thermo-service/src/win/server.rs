//! Collector server: one collector loop (rate = fastest subscriber, idle when nobody subscribes),
//! the on-demand ETW trace, a pipe listener and one thread per client. Messages are encoded once and
//! fanned out through bounded per-client outboxes so a slow client never blocks the collector.

use super::pipe::{event, IoError, PipeConn, WinOp};
use super::security::{account_name, token_user_sid, PipeSecurity};
use crate::demand::TraceDemand;
use crate::overlapped::{await_completion, Completion};
use crate::protocol::{encode, ClientMessage, Decoder, ServerMessage, PROTOCOL_VERSION};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thermo_sys::model::{Collector, HostTopology};
use thermo_sys::pacing::Pacer;
use thermo_sys::windows::trace::{SchedulerTrace, TraceConfig};
use thermo_sys::windows::util::{wide, OwnedHandle};
use thermo_sys::windows::WindowsCollector;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::{RevertToSelf, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, OpenThreadToken, SetEvent, SetThreadPriority, WaitForMultipleObjects,
    WaitForSingleObject, THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::System::IO::OVERLAPPED;

const OUTBOX_LIMIT: usize = 64;
const WRITE_TIMEOUT_MS: u32 = 5000;

/// One log line: to `%ProgramData%\Thermo\Logs\thermo-service.log` in service mode
/// (`super::logfile`), to stderr in console mode. Timestamps are UTC (ISO 8601).
pub fn log(msg: impl AsRef<str>) {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let line = format!(
        "{} {}",
        iso_utc(t.as_secs(), t.subsec_millis()),
        msg.as_ref()
    );
    if !super::logfile::write(&line) {
        eprintln!("{line}");
    }
}

/// `2026-11-11T18:30:00.123Z` (Howard Hinnant's civil_from_days).
fn iso_utc(secs: u64, millis: u32) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Logs once at start whether the CPU temperature is available (PawnIO driver + pinned module) and,
/// when it is not, why.
fn log_cpu_temperature(collector: &WindowsCollector) {
    let t = collector.cpu_thermal();
    let d = t.diagnostics();
    match t.reason() {
        None => log(format!(
            "CPU temperature: PawnIO {}, module {}",
            d["driver_version"].as_str().unwrap_or("?"),
            d["module_path"].as_str().unwrap_or("?")
        )),
        Some(r) => log(format!("CPU temperature unavailable: {r}")),
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub pipe_name: String,
    pub user_sid: String,
    pub trace_linger: Duration,
    pub max_clients: u32,
    pub trace: TraceConfig,
    /// Log this process's CPU and memory periodically (overhead measurement).
    pub stats_every: Option<Duration>,
}

struct Slot {
    hz: u32,
    trace: bool,
    last_sent: Option<Instant>,
    outbox: VecDeque<Arc<Vec<u8>>>,
    event: Arc<OwnedHandle>,
    dropped: u64,
}

struct Hub {
    clients: Mutex<HashMap<u64, Slot>>,
    next_id: AtomicU64,
    demand: Mutex<TraceDemand>,
    trace_running: AtomicBool,
    trace_reason: Mutex<Option<String>>,
    wake: OwnedHandle,
    trace_wake: OwnedHandle,
    topology: HostTopology,
}

impl Hub {
    fn push(&self, id: u64, bytes: Arc<Vec<u8>>) {
        if let Ok(mut c) = self.clients.lock() {
            if let Some(s) = c.get_mut(&id) {
                if s.outbox.len() >= OUTBOX_LIMIT {
                    s.outbox.pop_front();
                    s.dropped += 1;
                }
                s.outbox.push_back(bytes);
                unsafe {
                    let _ = SetEvent(s.event.raw());
                }
            }
        }
    }

    fn broadcast(&self, bytes: Arc<Vec<u8>>, filter: impl Fn(&mut Slot) -> bool) {
        if let Ok(mut c) = self.clients.lock() {
            for s in c.values_mut() {
                if !filter(s) {
                    continue;
                }
                if s.outbox.len() >= OUTBOX_LIMIT {
                    s.outbox.pop_front();
                    s.dropped += 1;
                }
                s.outbox.push_back(bytes.clone());
                unsafe {
                    let _ = SetEvent(s.event.raw());
                }
            }
        }
    }

    fn max_hz(&self) -> u32 {
        self.clients
            .lock()
            .map(|c| c.values().map(|s| s.hz).max().unwrap_or(0))
            .unwrap_or(0)
    }

    fn trace_state(&self) -> ServerMessage {
        ServerMessage::TraceState {
            running: self.trace_running.load(Ordering::SeqCst),
            wanted: self.demand.lock().map(|d| d.wanted()).unwrap_or(false),
            reason: self.trace_reason.lock().ok().and_then(|r| r.clone()),
        }
    }
}

fn bytes(m: &ServerMessage) -> Option<Arc<Vec<u8>>> {
    match encode(m) {
        Ok(b) => Some(Arc::new(b)),
        Err(e) => {
            log(format!("encode failed: {e}"));
            None
        }
    }
}

/// Runs until `stop` is set. Blocks the calling thread (it becomes the collector loop).
pub fn run(config: ServerConfig, stop: &'static AtomicBool) -> Result<(), String> {
    let security = Arc::new(PipeSecurity::new(&config.user_sid)?);
    log(format!("pipe {} DACL {}", config.pipe_name, security.sddl));
    let mut collector = WindowsCollector::new()?;
    log_cpu_temperature(&collector);
    let hub = Arc::new(Hub {
        clients: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        demand: Mutex::new(TraceDemand::new(config.trace_linger)),
        trace_running: AtomicBool::new(false),
        trace_reason: Mutex::new(None),
        wake: event(false)?,
        trace_wake: event(false)?,
        topology: collector.topology().clone(),
    });

    // Create the first instance here so a squatter or a second server fails fast, before clients.
    let first = create_instance(&config, &security, true)?;
    // Updater (phase 3b): secure the store, recover an interrupted update if no runner holds it.
    crate::update::service::on_start();
    let listener = {
        let hub = hub.clone();
        let config = config.clone();
        let security = security.clone();
        std::thread::Builder::new()
            .name("pipe-listener".into())
            .spawn(move || listen(first, hub, config, security, stop))
            .map_err(|e| e.to_string())?
    };

    let tracer = {
        let hub = hub.clone();
        let config = config.clone();
        std::thread::Builder::new()
            .name("trace-manager".into())
            .spawn(move || trace_manager(hub, config, stop))
            .map_err(|e| e.to_string())?
    };
    let stats_every = config.stats_every;
    let mut stats_at = Instant::now();
    let mut stats_usage = thermo_sys::windows::util::self_usage();
    let mut pacer: Option<(u32, Pacer)> = None;
    // This thread is the sampler. Above normal so a fully loaded CPU does not make it miss its
    // 250 ms slots (measured under an all-core load: 25 of 321 slots missed at normal, 6 above).
    unsafe {
        if let Err(e) = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) {
            log(format!("sampler priority: {e}"));
        }
    }
    while !stop.load(Ordering::SeqCst) {
        if let Some(every) = stats_every.filter(|e| stats_at.elapsed() >= *e) {
            let u = thermo_sys::windows::util::self_usage();
            let cpu = u.best_cpu_ns().saturating_sub(stats_usage.best_cpu_ns()) as f64
                / 1e9
                / stats_at.elapsed().as_secs_f64()
                * 100.0;
            log(format!(
                "stats: {:.3}% of one core over {:.0} s, subscribers at {} Hz max, trace {}, working set {:.1} MiB, private {:.1} MiB",
                cpu,
                every.as_secs_f64(),
                hub.max_hz(),
                if hub.trace_running.load(Ordering::SeqCst) { "on" } else { "off" },
                u.working_set as f64 / 1048576.0,
                u.private_bytes as f64 / 1048576.0
            ));
            stats_at = Instant::now();
            stats_usage = u;
        }
        let hz = hub.max_hz();
        if hz == 0 {
            pacer = None;
            unsafe {
                let _ = WaitForSingleObject(hub.wake.raw(), 250);
            }
            continue;
        }
        if pacer.as_ref().is_none_or(|p| p.0 != hz) {
            pacer = Some((hz, Pacer::new(hz as f64)));
        }
        pacer.as_mut().unwrap().1.wait();
        let sample = collector.sample();
        let at = Instant::now();
        if let Some(b) = bytes(&ServerMessage::Frame {
            sample: Box::new(sample),
        }) {
            hub.broadcast(b, |s| {
                // Per-client decimation: due when its own period has (almost) elapsed.
                let period = match s.hz {
                    0 => return false,
                    hz => Duration::from_secs_f64(1.0 / hz as f64),
                };
                let due = s
                    .last_sent
                    .is_none_or(|t| at.duration_since(t) + Duration::from_millis(40) >= period);
                if due {
                    s.last_sent = Some(at);
                }
                due
            });
        }
    }
    let _ = tracer.join();
    let _ = listener.join();
    log("collector stopped");
    Ok(())
}

/// Starts/stops the ETW session on demand; woken immediately by a client's `trace` request and
/// every 250 ms for the linger timeout.
fn trace_manager(hub: Arc<Hub>, config: ServerConfig, stop: &'static AtomicBool) {
    let ncpu = hub.topology.logical_cpus as usize;
    let mut trace: Option<SchedulerTrace> = None;
    while !stop.load(Ordering::SeqCst) {
        unsafe {
            let _ = WaitForSingleObject(hub.trace_wake.raw(), 250);
        }
        let now = Instant::now();
        let running = trace.is_some();
        let want = hub
            .demand
            .lock()
            .map(|mut d| d.should_run(running, now))
            .unwrap_or(false);
        if want && !running {
            let sink_hub = hub.clone();
            match SchedulerTrace::start(
                config.trace.clone(),
                ncpu,
                Box::new(move |f| {
                    if let Some(b) = bytes(&ServerMessage::TraceFrame { frame: Box::new(f) }) {
                        sink_hub.broadcast(b, |s| s.trace);
                    }
                }),
            ) {
                Ok(t) => {
                    log("scheduler trace started");
                    trace = Some(t);
                    hub.trace_running.store(true, Ordering::SeqCst);
                    *hub.trace_reason.lock().unwrap() = None;
                }
                Err(e) => {
                    log(format!("scheduler trace failed to start: {e}"));
                    *hub.trace_reason.lock().unwrap() = Some(e);
                    // Do not retry in a tight loop: forget the demand until a client asks again.
                    if let Ok(mut d) = hub.demand.lock() {
                        *d = TraceDemand::new(config.trace_linger);
                    }
                }
            }
            if let Some(b) = bytes(&hub.trace_state()) {
                hub.broadcast(b, |_| true);
            }
        } else if !want && running {
            if let Some(mut t) = trace.take() {
                let s = t.stop();
                log(format!("scheduler trace stopped after {:.1} s: {} frames, {:.0} events/s, {:.2}% of one core (whole process)", s.wall_s, s.frames, s.events_per_s, s.self_cpu_percent_one_core));
            }
            hub.trace_running.store(false, Ordering::SeqCst);
            if let Some(b) = bytes(&hub.trace_state()) {
                hub.broadcast(b, |_| true);
            }
        }
    }
    if let Some(mut t) = trace.take() {
        t.stop();
    }
}

fn create_instance(
    config: &ServerConfig,
    security: &PipeSecurity,
    first: bool,
) -> Result<OwnedHandle, String> {
    let name = wide(&config.pipe_name);
    let sa = security.attributes();
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        // Fails if anyone already created this name: no pipe squatting.
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            config.max_clients.clamp(1, 32),
            256 * 1024,
            64 * 1024,
            0,
            Some(&sa),
        )
    };
    if h.is_invalid() {
        return Err(format!(
            "CreateNamedPipe({}) failed: {}",
            config.pipe_name,
            std::io::Error::last_os_error()
        ));
    }
    Ok(OwnedHandle(h))
}

fn listen(
    first: OwnedHandle,
    hub: Arc<Hub>,
    config: ServerConfig,
    security: Arc<PipeSecurity>,
    stop: &'static AtomicBool,
) {
    let Ok(connect_event) = event(true) else {
        return;
    };
    let mut next = Some(first);
    let mut workers = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        let pipe = match next.take() {
            Some(p) => p,
            None => match create_instance(&config, &security, false) {
                Ok(p) => p,
                Err(e) => {
                    log(e);
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            },
        };
        // Boxed: if its completion could ever not be confirmed it must be leaked, not freed.
        let mut ov = Box::new(OVERLAPPED {
            hEvent: connect_event.raw(),
            ..Default::default()
        });
        match wait_for_client(&pipe, &connect_event, &mut ov, stop) {
            Connect::Connected => {}
            Connect::Failed | Connect::Stopped => continue, // drained: pipe and ov may go
            Connect::Unconfirmed => {
                log("ConnectNamedPipe could not be drained; listener stops (resources leaked)");
                std::mem::forget(ov);
                std::mem::forget(pipe);
                std::mem::forget(connect_event);
                break;
            }
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetNamedPipeClientProcessId(pipe.raw(), &mut pid);
        }
        let id = hub.next_id.fetch_add(1, Ordering::SeqCst);
        let hub = hub.clone();
        log(format!("client {id} connected (pid {pid})"));
        match std::thread::Builder::new()
            .name(format!("pipe-client-{id}"))
            .spawn(move || client(id, pid, pipe, hub, stop))
        {
            Ok(t) => workers.push(t),
            Err(e) => log(format!("spawn client thread: {e}")),
        }
        workers.retain(|w| !w.is_finished());
    }
    for w in workers {
        let _ = w.join();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connect {
    Connected,
    Failed,
    /// `stop` was set while waiting: the connect was cancelled and drained.
    Stopped,
    /// The pending connect's completion could not be observed: leak `pipe`, `ov` and `event`.
    Unconfirmed,
}

/// Waits for a client on one listening instance. A pending `ConnectNamedPipe` is never abandoned:
/// on shutdown it is cancelled and its completion observed before `pipe`/`ov` may be released
/// (review phase 1, finding 2).
pub fn wait_for_client(
    pipe: &OwnedHandle,
    event: &OwnedHandle,
    ov: &mut OVERLAPPED,
    stop: &AtomicBool,
) -> Connect {
    match unsafe { ConnectNamedPipe(pipe.raw(), Some(ov)) } {
        Ok(()) => Connect::Connected,
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Connect::Connected,
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            let mut op = WinOp {
                handle: pipe.raw(),
                ov,
                event: event.raw(),
            };
            match await_completion(&mut op, None, 200, || stop.load(Ordering::SeqCst)) {
                Completion::Done(Ok(_)) => Connect::Connected,
                Completion::Done(Err(e)) => {
                    log(format!("ConnectNamedPipe: {e}"));
                    Connect::Failed
                }
                Completion::Aborted | Completion::TimedOut => Connect::Stopped,
                Completion::Unconfirmed => Connect::Unconfirmed,
            }
        }
        Err(e) => {
            log(format!("ConnectNamedPipe: {e}"));
            Connect::Failed
        }
    }
}

/// Identity of the connected client from its impersonation token (requires one message read first).
fn client_user(pipe: HANDLE) -> Option<String> {
    unsafe {
        ImpersonateNamedPipeClient(pipe).ok()?;
        let mut t = HANDLE::default();
        let r = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut t);
        let _ = RevertToSelf();
        r.ok()?;
        let t = OwnedHandle(t);
        token_user_sid(t.raw()).map(|sid| format!("{} ({sid})", account_name(&sid)))
    }
}

fn client(id: u64, pid: u32, pipe: OwnedHandle, hub: Arc<Hub>, stop: &'static AtomicBool) {
    let raw = pipe.raw();
    let mut conn = match PipeConn::new(pipe) {
        Ok(c) => c,
        Err(e) => return log(e),
    };
    let ev = match event(false) {
        Ok(e) => Arc::new(e),
        Err(e) => return log(e),
    };
    if let Ok(mut c) = hub.clients.lock() {
        c.insert(
            id,
            Slot {
                hz: 0,
                trace: false,
                last_sent: None,
                outbox: VecDeque::new(),
                event: ev.clone(),
                dropped: 0,
            },
        );
    }
    let mut decoder = Decoder::default();
    let mut update = crate::update::service::PipeSession::new(pid);
    let mut greeted = false;
    let reason: String = 'session: loop {
        if stop.load(Ordering::SeqCst) {
            break 'session "server stopping".into();
        }
        if let Err(e) = conn.start_read() {
            break 'session e.to_string();
        }
        let handles = [conn.read_event(), ev.raw()];
        let w = unsafe { WaitForMultipleObjects(&handles, false, 250) };
        if w == WAIT_OBJECT_0 {
            let data = match conn.finish_read() {
                Ok(d) => d.to_vec(),
                Err(IoError::Closed) => break 'session "client closed".into(),
                Err(e) => break 'session e.to_string(),
            };
            decoder.push(&data);
            loop {
                let msg = match decoder.next_message::<ClientMessage>() {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(e) => {
                        if let Some(b) = bytes(&ServerMessage::Error {
                            message: e.to_string(),
                        }) {
                            let _ = conn.write_all(&b, WRITE_TIMEOUT_MS);
                        }
                        break 'session format!("protocol error: {e}");
                    }
                };
                let reply = match msg {
                    ClientMessage::Hello { version, client } => {
                        greeted = true;
                        log(format!("client {id} hello: {client} v{version}"));
                        if client == crate::update::apps::APP_CLIENT {
                            let h = hub.clone();
                            crate::update::apps::register(id, pid, move |m| {
                                if let Some(b) = bytes(m) {
                                    h.push(id, b)
                                }
                            });
                        }
                        Some(ServerMessage::Hello {
                            version: PROTOCOL_VERSION,
                            server: "thermo-service".into(),
                            server_version: thermo_version::VERSION.into(),
                            pid: std::process::id(),
                            client_user: client_user(raw),
                            topology: Box::new(hub.topology.clone()),
                        })
                    }
                    _ if !greeted => {
                        if let Some(b) = bytes(&ServerMessage::Error {
                            message: "hello first".into(),
                        }) {
                            let _ = conn.write_all(&b, WRITE_TIMEOUT_MS);
                        }
                        break 'session "message before hello".into();
                    }
                    ClientMessage::Subscribe { hz } if matches!(hz, 0 | 1 | 2 | 4) => {
                        if let Ok(mut c) = hub.clients.lock() {
                            if let Some(s) = c.get_mut(&id) {
                                s.hz = hz;
                                s.last_sent = None;
                            }
                        }
                        unsafe {
                            let _ = SetEvent(hub.wake.raw());
                        }
                        None
                    }
                    ClientMessage::Subscribe { hz } => Some(ServerMessage::Error {
                        message: format!("unsupported rate {hz} Hz (0, 1, 2 or 4)"),
                    }),
                    ClientMessage::Trace { on } => {
                        if let Ok(mut c) = hub.clients.lock() {
                            if let Some(s) = c.get_mut(&id) {
                                s.trace = on;
                            }
                        }
                        if let Ok(mut d) = hub.demand.lock() {
                            d.set(id, on, Instant::now());
                        }
                        unsafe {
                            let _ = SetEvent(hub.trace_wake.raw());
                        }
                        Some(hub.trace_state())
                    }
                    ClientMessage::Ping => Some(ServerMessage::Pong),
                    ClientMessage::Update { request } => {
                        update.handle(*request).map(|reply| ServerMessage::Update {
                            reply: Box::new(reply),
                        })
                    }
                };
                if let Some(r) = reply.as_ref().and_then(bytes) {
                    hub.push(id, r);
                }
            }
        }
        // Drain the outbox (also after a read, so replies go out promptly).
        loop {
            let next = hub
                .clients
                .lock()
                .ok()
                .and_then(|mut c| c.get_mut(&id).and_then(|s| s.outbox.pop_front()));
            let Some(b) = next else { break };
            if let Err(e) = conn.write_all(&b, WRITE_TIMEOUT_MS) {
                break 'session e.to_string();
            }
        }
    };
    crate::update::apps::unregister(id);
    let dropped = hub
        .clients
        .lock()
        .ok()
        .and_then(|mut c| c.remove(&id))
        .map(|s| s.dropped)
        .unwrap_or(0);
    if let Ok(mut d) = hub.demand.lock() {
        d.set(id, false, Instant::now());
    }
    unsafe {
        let _ = SetEvent(hub.wake.raw());
        let _ = SetEvent(hub.trace_wake.raw());
        let _ = DisconnectNamedPipe(conn.raw());
    }
    log(format!(
        "client {id} (pid {pid}) disconnected: {reason}; {dropped} messages dropped for slowness"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::security::current_user_sid;

    #[test]
    fn log_timestamps_are_iso_utc() {
        assert_eq!(iso_utc(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc(1_762_885_800, 7), "2025-11-11T18:30:00.007Z");
        assert_eq!(iso_utc(951_782_400, 999), "2000-02-29T00:00:00.999Z");
    }

    /// Finding 2: service shutdown while `ConnectNamedPipe` is pending cancels it and observes its
    /// completion before the instance and its OVERLAPPED are released.
    #[test]
    fn shutdown_during_connect_drains_the_pending_connect() {
        let config = ServerConfig {
            pipe_name: format!(r"\\.\pipe\thermo-test-connect-{}", std::process::id()),
            user_sid: current_user_sid().unwrap(),
            trace_linger: Duration::from_secs(1),
            max_clients: 1,
            trace: TraceConfig::default(),
            stats_every: None,
        };
        let security = PipeSecurity::new(&config.user_sid).unwrap();
        let pipe = match create_instance(&config, &security, true) {
            Ok(p) => p,
            Err(e) => return eprintln!("skipped: {e}"),
        };
        let ev = event(true).unwrap();
        let mut ov = Box::new(OVERLAPPED {
            hEvent: ev.raw(),
            ..Default::default()
        });
        static STOP: AtomicBool = AtomicBool::new(false);
        let setter = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            STOP.store(true, Ordering::SeqCst);
        });
        let t = Instant::now();
        assert_eq!(
            wait_for_client(&pipe, &ev, &mut ov, &STOP),
            Connect::Stopped
        );
        assert!(t.elapsed() >= Duration::from_millis(250));
        assert!(WinOp::completed(&ov), "pending connect abandoned");
        drop(ov);
        drop(pipe);
        setter.join().unwrap();
    }
}

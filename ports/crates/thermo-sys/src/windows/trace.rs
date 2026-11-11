//! ETW scheduler attribution (prototype): a private real-time **system logger** session with the
//! kernel `CSwitch`, process and thread events (optionally DPC/ISR), decoded and accounted into
//! 250 ms frames by [`crate::trace::Accountant`].
//!
//! Why a system logger (`EVENT_TRACE_SYSTEM_LOGGER_MODE`, Windows 8+) and not the classic
//! "NT Kernel Logger": the NT Kernel Logger is a machine-wide singleton — starting it would fail
//! (or, worse, be stopped by) any other tool using it (Process Explorer, WPR, xperf, PerfView). The
//! system logger mode gives Thermo its own named session (up to 8 system loggers exist) receiving
//! the same SystemTraceProvider events with the same documented MOF payloads (CSwitch v2/v4), so no
//! manifest or TDH decoding is needed. The newer Windows 11 "system providers"
//! (SYSTEM_SCHEDULER_PROVIDER keywords) would give the same events but tie the collector to
//! builds ≥ 20348 for no gain.
//!
//! Timestamps are raw QPC (`ClientContext = 1` + `PROCESS_TRACE_MODE_RAW_TIMESTAMP`), converted to
//! the same nanosecond clock as [`super::util::now_ns`]. The CPU of an event is
//! `EVENT_RECORD.BufferContext.ProcessorIndex` (dense, system-wide index — the same order as the
//! per-CPU counters and the topology ids).
//!
//! Every session started here is registered so a Ctrl-C handler or panic hook can stop it; stopping
//! is also done on `Drop`. Start is on demand and takes tens of milliseconds. From the successful
//! `StartTraceW` until the finished [`SchedulerTrace`] owns it, the session is held by a startup
//! guard: any error on the way stops the session, joins the consumer and unregisters the name.
//!
//! Event decoding lives here; identity and accounting are OS-neutral ([`crate::trace::Attributor`]).

use super::nt::NtReader;
use super::process::{creation_time, image_path, open_verified};
use super::util::{qpc_to_ns, self_usage, wide};
use crate::model::TraceFrame;
use crate::ntinfo::filetime_to_unix_us;
use crate::trace::accounting::{check_frame, Accountant, AccountingCounters};
use crate::trace::attribution::{Attributor, Event, Kernel, SeedProcess};
use crate::trace::payload::{self, opcode};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Threading::{
    GetProcessIdOfThread, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
};

/// A system logger needs a unique GUID: derived from the session name (round 2, finding 14), so
/// differently named Thermo sessions coexist and one name always means one GUID.
fn session_guid(name: &str) -> GUID {
    GUID::from_u128(crate::trace::session::session_guid(name))
}

/// Proof that this process owns session `name`: a `Global\` named event that lives exactly as long
/// as the owning process holds it (the kernel closes it when the process dies). A session of that
/// name *with* a live token belongs to someone else and is never stopped; one *without* is an
/// orphan of a crashed run and is recovered.
/// The handle is held only to keep the named event alive; dropping it releases the name.
struct OwnerToken(#[allow(dead_code)] super::util::OwnedHandle);

impl OwnerToken {
    fn acquire(name: &str) -> Result<OwnerToken, String> {
        use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED};
        use windows::Win32::System::Threading::CreateEventW;
        let token = crate::trace::session::owner_token_name(name);
        let w = wide(&token);
        let h = unsafe { CreateEventW(None, true, false, PCWSTR(w.as_ptr())) };
        let last = unsafe { GetLastError() };
        match h {
            Ok(h) => {
                let h = super::util::OwnedHandle(h);
                if last == ERROR_ALREADY_EXISTS {
                    Err(format!(
                        "ETW session '{name}' is in use by another running Thermo trace (not stopped)"
                    ))
                } else {
                    Ok(OwnerToken(h))
                }
            }
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => Err(format!(
                "ETW session '{name}' is in use by another running Thermo trace (not stopped)"
            )),
            Err(e) => Err(format!("session ownership token {token}: {e}")),
        }
    }
}
pub const DEFAULT_SESSION_NAME: &str = "Thermo Scheduler Trace";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TraceConfig {
    pub session_name: String,
    pub period_ms: u64,
    /// A frame closes at the latest when any CPU's events are this far past its end. Must exceed
    /// `flush_ms`: an event is delivered by the first flush after it, and flushes are delivered in
    /// order, so once an event `slack` past the boundary is seen, every CPU's earlier events are in.
    pub slack_ms: u64,
    /// Explicit ControlTrace(FLUSH) cadence; real-time buffers otherwise flush only when full or 1 s.
    pub flush_ms: u64,
    pub buffer_kb: u32,
    pub dpc_isr: bool,
    /// Briefly run a pinned, time-critical thread on every CPU right after the start so each CPU logs
    /// a context switch immediately (whose OldThreadId names what was running since the origin).
    pub kick: bool,
}

impl Default for TraceConfig {
    fn default() -> Self {
        TraceConfig {
            session_name: DEFAULT_SESSION_NAME.into(),
            period_ms: 250,
            slack_ms: 350,
            flush_ms: 200,
            buffer_kb: 64,
            dpc_isr: false,
            kick: true,
        }
    }
}

#[derive(Default)]
struct Shared {
    events: AtomicU64,
    frames: AtomicU64,
    first_frame_ns: AtomicU64,
    resolves: AtomicU64,
    resolve_failures: AtomicU64,
    cache_resets: AtomicU64,
    processes_retired: AtomicU64,
    owners_reclaimed: AtomicU64,
    owners_retained: AtomicU64,
    invariant_violations: AtomicU64,
    callback_panics: AtomicU64,
    session_events_lost: AtomicU64,
    session_rt_buffers_lost: AtomicU64,
    session_buffers_written: AtomicU64,
    flushes: AtomicU64,
    flush_ns: AtomicU64,
    consume_handle: AtomicU64,
    stop: AtomicBool,
    final_counters: Mutex<Option<AccountingCounters>>,
    first_error: Mutex<Option<String>>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TraceSummary {
    pub session: String,
    pub config: TraceConfig,
    pub wall_s: f64,
    pub start_call_ms: f64,
    /// From `start()` to the first closed frame.
    pub first_frame_ms: Option<f64>,
    pub frames: u64,
    pub events: u64,
    pub events_per_s: f64,
    pub accounting: AccountingCounters,
    pub session_events_lost: u64,
    pub session_realtime_buffers_lost: u64,
    pub session_buffers_written: u64,
    pub thread_resolves: u64,
    pub thread_resolve_failures: u64,
    /// Identity-cache invalidations after a loss (each followed by live re-verification).
    pub identity_cache_resets: u64,
    pub processes_retired: u64,
    pub owners_reclaimed: u64,
    /// Owners interned at the end of the session (bounded by the live population).
    pub owners_retained: u64,
    pub invariant_violations: u64,
    pub callback_panics: u64,
    pub flushes: u64,
    pub flush_mean_us: f64,
    pub enable_flags: u32,
    pub trace_set_information: String,
    pub self_cpu_ms: f64,
    pub self_cpu_percent_one_core: f64,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Session registry for cleanup on Ctrl-C / panic
// ---------------------------------------------------------------------------------------------

static ACTIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn properties(name: &str) -> Vec<u64> {
    let base = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let total = base + (name.len() + 1) * 2 + 2048;
    let mut buf = vec![0u64; total.div_ceil(8)];
    unsafe {
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        (*p).Wnode.BufferSize = (buf.len() * 8) as u32;
        (*p).LoggerNameOffset = base as u32;
    }
    buf
}

/// Stops a session by name (ours from a previous crashed run, or on Ctrl-C). Ok if it was not running.
pub fn stop_session_by_name(name: &str) -> Result<(), String> {
    let w = wide(name);
    let mut buf = properties(name);
    let r = unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            PCWSTR(w.as_ptr()),
            buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
            EVENT_TRACE_CONTROL_STOP,
        )
    };
    match r.0 {
        0 => Ok(()),
        4201 => Ok(()), // ERROR_WMI_INSTANCE_NOT_FOUND: not running
        e => Err(format!("ControlTrace(STOP, {name}) failed: {e}")),
    }
}

pub fn stop_registered_sessions() {
    let names = ACTIVE.lock().map(|v| v.clone()).unwrap_or_default();
    for n in names {
        let _ = stop_session_by_name(&n);
    }
}

static CTRL_FLAG: Mutex<Option<&'static AtomicBool>> = Mutex::new(None);
static CTRL_HITS: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn ctrl_handler(_kind: u32) -> windows::core::BOOL {
    stop_registered_sessions();
    if let Ok(f) = CTRL_FLAG.lock() {
        if let Some(f) = *f {
            f.store(true, Ordering::SeqCst);
        }
    }
    // First Ctrl-C: sessions are stopped, let the program exit cleanly; second: default handler.
    windows::core::BOOL::from(CTRL_HITS.fetch_add(1, Ordering::SeqCst) == 0)
}

/// Installs a console control handler (stops every registered session, then sets `flag`) and a
/// panic hook doing the same.
pub fn install_cleanup(flag: &'static AtomicBool) {
    if let Ok(mut f) = CTRL_FLAG.lock() {
        *f = Some(flag);
    }
    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleCtrlHandler(Some(ctrl_handler), true);
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        stop_registered_sessions();
        prev(info);
    }));
}

// ---------------------------------------------------------------------------------------------
// Consumer (runs on the ProcessTrace thread)
// ---------------------------------------------------------------------------------------------

/// Live kernel lookups for the attributor.
#[derive(Default)]
struct WinKernel {
    /// FILETIME of the last `process_birth` lookup, for the PID-reuse-guarded name lookup.
    last: Option<(u32, u64)>,
}

impl Kernel for WinKernel {
    fn thread_pid(&mut self, tid: u32) -> Option<u32> {
        unsafe {
            OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, tid)
                .ok()
                .map(|h| {
                    let h = super::util::OwnedHandle(h);
                    GetProcessIdOfThread(h.raw())
                })
        }
    }
    fn process_birth(&mut self, pid: u32) -> Option<u64> {
        let ft = creation_time(pid)?;
        self.last = Some((pid, ft));
        Some(filetime_to_unix_us(ft))
    }
    fn process_name(&mut self, pid: u32, birth: u64) -> Option<String> {
        let ft = match self.last {
            Some((p, ft)) if p == pid && filetime_to_unix_us(ft) == birth => ft,
            _ => return None,
        };
        open_verified(pid, ft)
            .and_then(|h| image_path(h.raw()))
            .map(|p| basename(&p))
    }
}

struct Consumer {
    at: Attributor,
    kernel: WinKernel,
    sink: Box<dyn FnMut(TraceFrame) + Send>,
    shared: Arc<Shared>,
    dpc_isr: bool,
    ncpu: usize,
}

fn basename(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_string()
}

impl Consumer {
    fn decode(&self, rec: &EVENT_RECORD) -> Option<Event> {
        let h = &rec.EventHeader;
        let guid = h.ProviderId.to_u128();
        let op = h.EventDescriptor.Opcode;
        let cpu = unsafe { rec.BufferContext.Anonymous.ProcessorIndex } as u32;
        let ts = qpc_to_ns(h.TimeStamp as u64);
        let data: &[u8] = if rec.UserData.is_null() || rec.UserDataLength == 0 {
            &[]
        } else {
            unsafe {
                std::slice::from_raw_parts(rec.UserData as *const u8, rec.UserDataLength as usize)
            }
        };
        let flags = h.Flags as u32;
        let ptr = if flags & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
            4
        } else {
            8
        };
        let other = Event::Other { cpu, ts };
        Some(match (guid, op) {
            (payload::THREAD_GUID, opcode::CSWITCH) => match payload::parse_cswitch(data) {
                Some(cs) => Event::Switch {
                    cpu,
                    ts,
                    old_tid: cs.old_tid,
                    new_tid: cs.new_tid,
                },
                None => other,
            },
            (payload::THREAD_GUID, opcode::START | opcode::DC_START) => {
                match payload::parse_thread(data) {
                    Some((pid, tid)) => Event::ThreadStart { cpu, ts, pid, tid },
                    None => other,
                }
            }
            (payload::THREAD_GUID, opcode::END) => match payload::parse_thread(data) {
                Some((_, tid)) => Event::ThreadEnd { cpu, ts, tid },
                None => other,
            },
            (payload::PROCESS_GUID, opcode::START | opcode::DC_START) => {
                match payload::parse_process(data, h.EventDescriptor.Version, ptr) {
                    Some(p) => Event::ProcessStart {
                        cpu,
                        ts,
                        pid: p.pid,
                        image: p.image_name,
                        rundown: op == opcode::DC_START,
                    },
                    None => other,
                }
            }
            (payload::PROCESS_GUID, opcode::END) => {
                match payload::parse_process(data, h.EventDescriptor.Version, ptr) {
                    Some(p) => Event::ProcessEnd {
                        cpu,
                        ts,
                        pid: p.pid,
                    },
                    None => other,
                }
            }
            (
                payload::PERFINFO_GUID,
                opcode::DPC | opcode::THREAD_DPC | opcode::TIMER_DPC | opcode::ISR,
            ) if self.dpc_isr => Event::Interval {
                cpu,
                // An undecodable interval is still an interval event (logged inside DPC/ISR
                // context): zero length, so it claims nothing and settles nothing.
                start: payload::parse_initial_time(data).map_or(ts, qpc_to_ns),
                end: ts,
                isr: op == opcode::ISR,
            },
            (
                payload::LOST_EVENT_GUID,
                opcode::RT_LOST_EVENT | opcode::RT_LOST_BUFFER | opcode::RT_LOST_FILE,
            ) => Event::Lost,
            (payload::EVENT_TRACE_GUID, _) => return None, // header/rundown markers: no CPU stream meaning
            _ => other,
        })
    }

    fn handle(&mut self, rec: &EVENT_RECORD) {
        self.shared.events.fetch_add(1, Ordering::Relaxed);
        let lost = self.shared.session_events_lost.load(Ordering::Relaxed)
            + self.shared.session_rt_buffers_lost.load(Ordering::Relaxed);
        self.at.session_lost(lost);
        if let Some(ev) = self.decode(rec) {
            self.at.handle(ev, &mut self.kernel);
        }
        let frames = self.at.take_ready();
        if frames.is_empty() {
            return;
        }
        for f in frames {
            if let Err(e) = check_frame(&f, self.ncpu) {
                self.shared
                    .invariant_violations
                    .fetch_add(1, Ordering::Relaxed);
                if let Ok(mut s) = self.shared.first_error.lock() {
                    s.get_or_insert(e);
                }
            }
            if self.shared.frames.fetch_add(1, Ordering::Relaxed) == 0 {
                self.shared
                    .first_frame_ns
                    .store(super::util::now_ns(), Ordering::Relaxed);
            }
            (self.sink)(f);
        }
        self.publish_stats();
    }

    fn publish_stats(&self) {
        let st = &self.at.stats;
        let sh = &self.shared;
        sh.resolves.store(st.resolves, Ordering::Relaxed);
        sh.resolve_failures
            .store(st.resolve_failures, Ordering::Relaxed);
        sh.cache_resets.store(st.cache_resets, Ordering::Relaxed);
        sh.processes_retired
            .store(st.processes_retired, Ordering::Relaxed);
        sh.owners_reclaimed
            .store(st.owners_reclaimed, Ordering::Relaxed);
        sh.owners_retained
            .store(self.at.acct.retained_owners() as u64, Ordering::Relaxed);
    }
}

unsafe extern "system" fn event_callback(rec: *mut EVENT_RECORD) {
    if rec.is_null() {
        return;
    }
    let rec = unsafe { &*rec };
    let c = rec.UserContext as *mut Consumer;
    if c.is_null() {
        return;
    }
    let c = unsafe { &mut *c };
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c.handle(rec))).is_err() {
        c.shared.callback_panics.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn buffer_callback(log: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    // Context is not passed to the buffer callback in every Windows version; keep processing.
    let _ = log;
    1
}

/// Forces one context switch on every CPU of processor group 0: a time-critical thread hops across
/// the CPUs by affinity and sleeps 0 ms on each (well under a millisecond in total). Run once at the
/// start (each CPU's first CSwitch names the thread running since the origin) and once just after
/// the first frame boundary, so every CPU has an event past it and the first frame closes without
/// waiting for the slack: first frame ≈ period + one flush after the start.
fn kick_cpus(cpu_count: usize, again_after: Option<Duration>) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadAffinityMask, SetThreadPriority, Sleep,
        THREAD_PRIORITY_TIME_CRITICAL,
    };
    let hop = move || unsafe {
        let me = GetCurrentThread();
        let _ = SetThreadPriority(me, THREAD_PRIORITY_TIME_CRITICAL);
        for cpu in 0..cpu_count.min(64) {
            if SetThreadAffinityMask(me, 1usize << cpu) != 0 {
                Sleep(0);
            }
        }
    };
    let _ = std::thread::Builder::new()
        .name("thermo-etw-kick".into())
        .spawn(hop)
        .map(|t| t.join());
    if let Some(delay) = again_after {
        let _ = std::thread::Builder::new()
            .name("thermo-etw-kick2".into())
            .spawn(move || {
                std::thread::sleep(delay);
                hop();
            });
    }
}

// ---------------------------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------------------------

pub struct SchedulerTrace {
    name: String,
    /// Released only after the session is stopped (see [`OwnerToken`]).
    owner: Option<OwnerToken>,
    control: CONTROLTRACE_HANDLE,
    shared: Arc<Shared>,
    consumer: Option<JoinHandle<()>>,
    flusher: Option<JoinHandle<()>>,
    config: TraceConfig,
    started: Instant,
    started_ns: u64,
    cpu_at_start: u64,
    start_call_ms: f64,
    enable_flags: u32,
    trace_set_information: String,
    stopped: Option<TraceSummary>,
}

/// Test-only fault injection: `(session name, thread name)` pairs whose spawn fails.
#[cfg(test)]
static FAIL_SPAWN: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());

fn spawn_thread(
    session: &str,
    thread: &'static str,
    f: impl FnOnce() + Send + 'static,
) -> Result<JoinHandle<()>, String> {
    #[cfg(test)]
    if FAIL_SPAWN
        .lock()
        .map(|v| v.iter().any(|(s, t)| s == session && *t == thread))
        .unwrap_or(false)
    {
        return Err(format!("injected spawn failure: {thread}"));
    }
    std::thread::Builder::new()
        .name(thread.into())
        .spawn(f)
        .map_err(|e| format!("spawn {thread} for {session}: {e}"))
}

/// Stops a started session and everything attached to it, in the only safe order: flusher (it
/// uses the control handle), the session itself (by handle, else by name), then the consumer
/// (ProcessTrace returns once the session is gone; CloseTrace forces it after 3 s), and finally
/// the cleanup registry entry. Final session counters from STOP are stored into `shared`.
fn shutdown(
    name: &str,
    control: CONTROLTRACE_HANDLE,
    shared: &Shared,
    flusher: Option<JoinHandle<()>>,
    consumer: Option<JoinHandle<()>>,
) {
    shared.stop.store(true, Ordering::SeqCst);
    if let Some(f) = flusher {
        let _ = f.join();
    }
    let mut buf = properties(name);
    let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    let r = unsafe { ControlTraceW(control, PCWSTR::null(), p, EVENT_TRACE_CONTROL_STOP) };
    if r == ERROR_SUCCESS {
        unsafe {
            shared
                .session_events_lost
                .store((*p).EventsLost as u64, Ordering::Relaxed);
            shared
                .session_rt_buffers_lost
                .store((*p).RealTimeBuffersLost as u64, Ordering::Relaxed);
            shared
                .session_buffers_written
                .store((*p).BuffersWritten as u64, Ordering::Relaxed);
        }
    } else {
        let _ = stop_session_by_name(name);
    }
    if let Some(c) = consumer {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !c.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !c.is_finished() {
            let h = shared.consume_handle.load(Ordering::SeqCst);
            if h != 0 {
                unsafe {
                    let _ = CloseTrace(PROCESSTRACE_HANDLE { Value: h });
                }
            }
        }
        let _ = c.join();
    }
    if let Ok(mut a) = ACTIVE.lock() {
        a.retain(|n| n != name);
    }
}

/// Owns a started session until [`SchedulerTrace`] takes it over: every early return of
/// `start` (consumer or flusher spawn failure, OpenTrace failure, timeout) stops the session,
/// joins whatever thread was started and unregisters the name (review phase 1, finding 9).
struct StartGuard {
    name: String,
    /// Dropped after `Drop::drop` stopped the session: the name is released last.
    _owner: Option<OwnerToken>,
    control: CONTROLTRACE_HANDLE,
    shared: Arc<Shared>,
    consumer: Option<JoinHandle<()>>,
    flusher: Option<JoinHandle<()>>,
    armed: bool,
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if self.armed {
            shutdown(
                &self.name,
                self.control,
                &self.shared,
                self.flusher.take(),
                self.consumer.take(),
            );
        }
    }
}

/// Starts the real-time system-logger session `name` with its derived GUID (no ownership token,
/// no consumer — used by [`SchedulerTrace::start`], and by tests to fabricate an orphan).
fn start_raw(
    name: &str,
    flags: u32,
    cpu_count: usize,
    buffer_kb: u32,
    control: &mut CONTROLTRACE_HANDLE,
) -> windows::Win32::Foundation::WIN32_ERROR {
    let wname = wide(name);
    unsafe {
        let mut buf = properties(name);
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        (*p).Wnode.Guid = session_guid(name);
        (*p).Wnode.ClientContext = 1; // QPC timestamps
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        (*p).BufferSize = buffer_kb.clamp(4, 1024);
        (*p).MinimumBuffers = (2 * cpu_count as u32).max(16);
        (*p).MaximumBuffers = (8 * cpu_count as u32).max(64);
        (*p).FlushTimer = 1;
        (*p).EnableFlags = EVENT_TRACE_FLAG(flags);
        StartTraceW(control, PCWSTR(wname.as_ptr()), p)
    }
}

impl SchedulerTrace {
    /// Starts the session and the consumer thread; `sink` receives each closed frame (on the
    /// ETW consumer thread — keep it cheap, e.g. push into a channel).
    pub fn start(
        config: TraceConfig,
        cpu_count: usize,
        sink: Box<dyn FnMut(TraceFrame) + Send>,
    ) -> Result<SchedulerTrace, String> {
        let started = Instant::now();
        let started_ns = super::util::now_ns();
        let cpu_at_start = self_usage().best_cpu_ns();
        let name = config.session_name.clone();
        // Before anything else: refuse (without stopping it) a session another live trace owns.
        let owner = OwnerToken::acquire(&name)?;

        // Seed thread → process and process → identity from one snapshot taken just before the start.
        let mut nt = NtReader::new(1);
        let snapshot = nt.processes(true)?;
        let seed: Vec<SeedProcess> = snapshot
            .iter()
            .map(|p| SeedProcess {
                pid: p.pid,
                birth: filetime_to_unix_us(p.create_time),
                name: p.name.clone(),
                threads: p.thread_ids.clone(),
            })
            .collect();
        drop(snapshot);
        let acct = Accountant::new(
            cpu_count,
            config.period_ms * 1_000_000,
            config.slack_ms * 1_000_000,
        );
        let attributor = Attributor::new(acct, &seed, config.dpc_isr);
        drop(seed);

        let mut flags =
            EVENT_TRACE_FLAG_PROCESS.0 | EVENT_TRACE_FLAG_THREAD.0 | EVENT_TRACE_FLAG_CSWITCH.0;
        if config.dpc_isr {
            flags |= EVENT_TRACE_FLAG_DPC.0 | EVENT_TRACE_FLAG_INTERRUPT.0;
        }
        let mut control = CONTROLTRACE_HANDLE::default();
        let mut r = start_raw(&name, flags, cpu_count, config.buffer_kb, &mut control);
        if r == ERROR_ALREADY_EXISTS {
            // We hold the ownership token, so a session with this name is an orphan of a
            // crashed run (its owner's token died with it): stop it by name and start again.
            let _ = stop_session_by_name(&name);
            r = start_raw(&name, flags, cpu_count, config.buffer_kb, &mut control);
        }
        if r != ERROR_SUCCESS {
            let hint = match r.0 {
                5 => "access denied: needs administrator / SeSystemProfilePrivilege",
                183 => "a session with this name or GUID still exists and could not be stopped",
                _ => "see StartTraceW error codes",
            };
            return Err(format!("StartTraceW({name}) failed: {} ({hint})", r.0));
        }
        if let Ok(mut a) = ACTIVE.lock() {
            a.push(name.clone());
        }
        let shared = Arc::new(Shared::default());
        // From here on every early return stops the session (finding 9).
        let mut guard = StartGuard {
            name: name.clone(),
            _owner: Some(owner),
            control,
            shared: shared.clone(),
            consumer: None,
            flusher: None,
            armed: true,
        };
        // Group mask for system loggers: element 0 carries the classic EnableFlags.
        let mask: [u32; 8] = [flags, 0, 0, 0, 0, 0, 0, 0];
        let tsi = unsafe {
            TraceSetInformation(
                control,
                TraceSystemTraceEnableFlagsInfo,
                mask.as_ptr() as *const _,
                32,
            )
        };
        let trace_set_information = if tsi == ERROR_SUCCESS {
            "ok".to_string()
        } else {
            format!("error {}", tsi.0)
        };

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let consumer_shared = shared.clone();
        let consumer_name = name.clone();
        let dpc_isr = config.dpc_isr;
        guard.consumer = Some(spawn_thread(&name, "thermo-etw-consumer", move || {
            let mut c = Box::new(Consumer {
                at: attributor,
                kernel: WinKernel::default(),
                sink,
                shared: consumer_shared.clone(),
                dpc_isr,
                ncpu: cpu_count,
            });
            let mut wn = wide(&consumer_name);
            let mut log = EVENT_TRACE_LOGFILEW {
                LoggerName: PWSTR(wn.as_mut_ptr()),
                Anonymous1: EVENT_TRACE_LOGFILEW_0 {
                    ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME
                        | PROCESS_TRACE_MODE_EVENT_RECORD
                        | PROCESS_TRACE_MODE_RAW_TIMESTAMP,
                },
                Anonymous2: EVENT_TRACE_LOGFILEW_1 {
                    EventRecordCallback: Some(event_callback),
                },
                BufferCallback: Some(buffer_callback),
                Context: &mut *c as *mut Consumer as *mut _,
                ..Default::default()
            };
            let handle = unsafe { OpenTraceW(&mut log) };
            if handle.Value == u64::MAX {
                let _ = ready_tx.send(Err(format!(
                    "OpenTraceW failed: {}",
                    std::io::Error::last_os_error()
                )));
                return;
            }
            consumer_shared
                .consume_handle
                .store(handle.Value, Ordering::SeqCst);
            let _ = ready_tx.send(Ok(()));
            let r = unsafe { ProcessTrace(&[handle], None, None) };
            if r != ERROR_SUCCESS && r.0 != 1223 {
                if let Ok(mut e) = consumer_shared.first_error.lock() {
                    e.get_or_insert(format!("ProcessTrace returned {}", r.0));
                }
            }
            unsafe {
                let _ = CloseTrace(handle);
            }
            c.publish_stats();
            if let Ok(mut f) = consumer_shared.final_counters.lock() {
                *f = Some(c.at.acct.counters.clone());
            }
            drop(c);
        })?);
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("consumer thread did not start".into()),
        }

        let flush_shared = shared.clone();
        let flush_name = name.clone();
        let flush_every = Duration::from_millis(config.flush_ms.max(50));
        guard.flusher = Some(spawn_thread(&name, "thermo-etw-flush", move || {
            let mut buf = properties(&flush_name);
            let mut last_query = Instant::now() - Duration::from_secs(2);
            while !flush_shared.stop.load(Ordering::SeqCst) {
                std::thread::sleep(flush_every);
                if flush_shared.stop.load(Ordering::SeqCst) {
                    break;
                }
                let t = Instant::now();
                unsafe {
                    let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
                    let _ = ControlTraceW(control, PCWSTR::null(), p, EVENT_TRACE_CONTROL_FLUSH);
                }
                flush_shared.flushes.fetch_add(1, Ordering::Relaxed);
                flush_shared
                    .flush_ns
                    .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                if last_query.elapsed() >= Duration::from_millis(500) {
                    last_query = Instant::now();
                    unsafe {
                        let mut q = properties(&flush_name);
                        let p = q.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
                        if ControlTraceW(control, PCWSTR::null(), p, EVENT_TRACE_CONTROL_QUERY)
                            == ERROR_SUCCESS
                        {
                            flush_shared
                                .session_events_lost
                                .store((*p).EventsLost as u64, Ordering::Relaxed);
                            flush_shared
                                .session_rt_buffers_lost
                                .store((*p).RealTimeBuffersLost as u64, Ordering::Relaxed);
                            flush_shared
                                .session_buffers_written
                                .store((*p).BuffersWritten as u64, Ordering::Relaxed);
                        }
                    }
                }
            }
        })?);

        if config.kick {
            kick_cpus(
                cpu_count,
                Some(Duration::from_millis(config.period_ms + 30)),
            );
        }

        guard.armed = false;
        Ok(SchedulerTrace {
            name,
            owner: guard._owner.take(),
            control,
            shared,
            consumer: guard.consumer.take(),
            flusher: guard.flusher.take(),
            start_call_ms: started.elapsed().as_secs_f64() * 1e3,
            config,
            started,
            started_ns,
            cpu_at_start,
            enable_flags: flags,
            trace_set_information,
            stopped: None,
        })
    }

    pub fn frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }

    pub fn events(&self) -> u64 {
        self.shared.events.load(Ordering::Relaxed)
    }

    /// Stops the session (idempotent) and returns the summary.
    pub fn stop(&mut self) -> TraceSummary {
        if let Some(s) = &self.stopped {
            return s.clone();
        }
        let wall = self.started.elapsed().as_secs_f64();
        let cpu = self_usage().best_cpu_ns().saturating_sub(self.cpu_at_start);
        shutdown(
            &self.name,
            self.control,
            &self.shared,
            self.flusher.take(),
            self.consumer.take(),
        );
        self.owner = None; // the name is free only once the session is gone
        let s = &self.shared;
        let events = s.events.load(Ordering::Relaxed);
        let flushes = s.flushes.load(Ordering::Relaxed);
        let first = s.first_frame_ns.load(Ordering::Relaxed);
        let summary = TraceSummary {
            session: self.name.clone(),
            config: self.config.clone(),
            wall_s: wall,
            start_call_ms: self.start_call_ms,
            first_frame_ms: (first > 0).then(|| first.saturating_sub(self.started_ns) as f64 / 1e6),
            frames: s.frames.load(Ordering::Relaxed),
            events,
            events_per_s: events as f64 / wall.max(1e-9),
            accounting: s
                .final_counters
                .lock()
                .ok()
                .and_then(|c| c.clone())
                .unwrap_or_default(),
            session_events_lost: s.session_events_lost.load(Ordering::Relaxed),
            session_realtime_buffers_lost: s.session_rt_buffers_lost.load(Ordering::Relaxed),
            session_buffers_written: s.session_buffers_written.load(Ordering::Relaxed),
            thread_resolves: s.resolves.load(Ordering::Relaxed),
            thread_resolve_failures: s.resolve_failures.load(Ordering::Relaxed),
            identity_cache_resets: s.cache_resets.load(Ordering::Relaxed),
            processes_retired: s.processes_retired.load(Ordering::Relaxed),
            owners_reclaimed: s.owners_reclaimed.load(Ordering::Relaxed),
            owners_retained: s.owners_retained.load(Ordering::Relaxed),
            invariant_violations: s.invariant_violations.load(Ordering::Relaxed),
            callback_panics: s.callback_panics.load(Ordering::Relaxed),
            flushes,
            flush_mean_us: if flushes > 0 {
                s.flush_ns.load(Ordering::Relaxed) as f64 / flushes as f64 / 1e3
            } else {
                0.0
            },
            enable_flags: self.enable_flags,
            trace_set_information: self.trace_set_information.clone(),
            self_cpu_ms: cpu as f64 / 1e6,
            self_cpu_percent_one_core: cpu as f64 / 1e9 / wall.max(1e-9) * 100.0,
            error: s.first_error.lock().ok().and_then(|e| e.clone()),
        };
        self.stopped = Some(summary.clone());
        summary
    }
}

impl Drop for SchedulerTrace {
    fn drop(&mut self) {
        if self.stopped.is_none() {
            self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_running(name: &str) -> bool {
        let w = wide(name);
        let mut buf = properties(name);
        let r = unsafe {
            ControlTraceW(
                CONTROLTRACE_HANDLE { Value: 0 },
                PCWSTR(w.as_ptr()),
                buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
                EVENT_TRACE_CONTROL_QUERY,
            )
        };
        r == ERROR_SUCCESS
    }

    fn registered(name: &str) -> bool {
        ACTIVE.lock().unwrap().iter().any(|n| n == name)
    }

    /// Review phase 1, finding 9: a failure at either thread spawn after `StartTraceW` leaves no
    /// session, no registry entry and no consumer delivering frames; a normal start then works.
    /// Needs an elevated token (ETW system logger); skipped with a note otherwise.
    #[test]
    fn startup_failure_after_start_trace_leaves_no_session() {
        let ncpu = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(64);
        for thread in ["thermo-etw-consumer", "thermo-etw-flush"] {
            let name = format!("Thermo Test Startup {} {}", thread, std::process::id());
            let _ = stop_session_by_name(&name);
            FAIL_SPAWN.lock().unwrap().push((name.clone(), thread));
            let sink_calls = Arc::new(AtomicU64::new(0));
            let calls = sink_calls.clone();
            let config = TraceConfig {
                session_name: name.clone(),
                ..Default::default()
            };
            let r = SchedulerTrace::start(
                config.clone(),
                ncpu,
                Box::new(move |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                }),
            );
            let err = match r {
                Ok(_) => panic!("{thread}: injected failure did not fail the start"),
                Err(e) => e,
            };
            if err.contains("failed: 5 ") {
                // ERROR_ACCESS_DENIED: not elevated. Anything else (e.g. 183, another session with
                // Thermo's GUID still running) is a real failure.
                eprintln!("skipped: not elevated ({err})");
                FAIL_SPAWN.lock().unwrap().clear();
                return;
            }
            assert!(err.contains("injected spawn failure"), "{thread}: {err}");
            assert!(!session_running(&name), "{thread}: session leaked");
            assert!(!registered(&name), "{thread}: name still registered");
            let after_error = sink_calls.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1200));
            assert_eq!(
                sink_calls.load(Ordering::SeqCst),
                after_error,
                "{thread}: a detached consumer kept delivering frames"
            );
            FAIL_SPAWN.lock().unwrap().retain(|(s, _)| s != &name);

            let frames = Arc::new(AtomicU64::new(0));
            let f2 = frames.clone();
            let mut t = SchedulerTrace::start(
                config,
                ncpu,
                Box::new(move |_| {
                    f2.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("normal start after a failed one");
            assert!(session_running(&name) && registered(&name));
            let deadline = Instant::now() + Duration::from_secs(5);
            while frames.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            let summary = t.stop();
            assert!(
                frames.load(Ordering::SeqCst) > 0,
                "no frame after a normal start"
            );
            assert_eq!(summary.invariant_violations, 0);
            assert!(!session_running(&name) && !registered(&name));
        }
    }

    /// Stops the named test sessions even when an assertion fails.
    struct Cleanup(Vec<String>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for n in &self.0 {
                let _ = stop_session_by_name(n);
            }
        }
    }

    type Sink = Box<dyn FnMut(TraceFrame) + Send>;

    fn counting(name: &str) -> (TraceConfig, Arc<AtomicU64>, Sink) {
        let frames = Arc::new(AtomicU64::new(0));
        let f = frames.clone();
        let config = TraceConfig {
            session_name: name.to_string(),
            ..Default::default()
        };
        (
            config,
            frames,
            Box::new(move |_| {
                f.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    fn wait_frames(c: &AtomicU64, more_than: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while c.load(Ordering::SeqCst) <= more_than && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        c.load(Ordering::SeqCst) > more_than
    }

    fn ncpu() -> usize {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(64)
    }

    /// Round 2, finding 14: two differently named Thermo sessions run at the same time; stopping
    /// one leaves the other collecting.
    #[test]
    fn distinct_sessions_coexist() {
        let (na, nb) = (
            format!("Thermo Test Coexist A {}", std::process::id()),
            format!("Thermo Test Coexist B {}", std::process::id()),
        );
        let _cleanup = Cleanup(vec![na.clone(), nb.clone()]);
        let (ca, fa, sa) = counting(&na);
        let mut a = match SchedulerTrace::start(ca, ncpu(), sa) {
            Ok(t) => t,
            Err(e) if e.contains("failed: 5 ") => return eprintln!("skipped: {e}"),
            Err(e) => panic!("A: {e}"),
        };
        let (cb, fb, sb) = counting(&nb);
        let mut b = SchedulerTrace::start(cb, ncpu(), sb).expect("B starts while A runs");
        assert!(wait_frames(&fa, 0) && wait_frames(&fb, 0), "both collect");
        assert!(session_running(&na) && session_running(&nb));
        a.stop();
        assert!(!session_running(&na) && session_running(&nb));
        let after = fb.load(Ordering::SeqCst);
        assert!(
            wait_frames(&fb, after + 2),
            "B keeps collecting after A stopped"
        );
        let s = b.stop();
        assert_eq!(s.invariant_violations, 0);
        assert!(!session_running(&nb));
    }

    /// Finding 14: a second start under the *same* name is refused and never stops the live owner.
    #[test]
    fn same_name_contention_keeps_the_live_session() {
        let n = format!("Thermo Test Contention {}", std::process::id());
        let _cleanup = Cleanup(vec![n.clone()]);
        let (c1, f1, s1) = counting(&n);
        let mut first = match SchedulerTrace::start(c1, ncpu(), s1) {
            Ok(t) => t,
            Err(e) if e.contains("failed: 5 ") => return eprintln!("skipped: {e}"),
            Err(e) => panic!("{e}"),
        };
        assert!(wait_frames(&f1, 0));
        let (c2, _f2, s2) = counting(&n);
        let err = SchedulerTrace::start(c2, ncpu(), s2)
            .err()
            .expect("same-name start must be refused");
        assert!(err.contains("in use"), "{err}");
        assert!(session_running(&n), "the live session was stopped");
        let before = f1.load(Ordering::SeqCst);
        assert!(
            wait_frames(&f1, before + 2),
            "the live session keeps collecting"
        );
        first.stop();
        assert!(!session_running(&n));
    }

    /// Finding 14: an orphan of a crashed run (same name, nobody holding the ownership token) is
    /// stopped by name and replaced.
    #[test]
    fn same_name_orphan_is_recovered() {
        let n = format!("Thermo Test Orphan {}", std::process::id());
        let _cleanup = Cleanup(vec![n.clone()]);
        let mut control = CONTROLTRACE_HANDLE::default();
        let flags =
            EVENT_TRACE_FLAG_PROCESS.0 | EVENT_TRACE_FLAG_THREAD.0 | EVENT_TRACE_FLAG_CSWITCH.0;
        let r = start_raw(&n, flags, ncpu(), 64, &mut control);
        if r.0 == 5 {
            return eprintln!("skipped: not elevated");
        }
        assert_eq!(r, ERROR_SUCCESS, "fabricating the orphan");
        assert!(session_running(&n));
        let (c, f, sink) = counting(&n);
        let mut t = SchedulerTrace::start(c, ncpu(), sink).expect("orphan is recovered");
        assert!(wait_frames(&f, 0));
        t.stop();
        assert!(!session_running(&n));
    }
}

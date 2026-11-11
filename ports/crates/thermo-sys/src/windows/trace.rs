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
//! is also done on `Drop`. Start is on demand and takes tens of milliseconds.

use super::nt::NtReader;
use super::process::{creation_time, image_path, open_verified};
use super::util::{qpc_to_ns, self_usage, wide};
use crate::model::{OwnerKind, TraceFrame, TraceOwner};
use crate::ntinfo::filetime_to_unix_us;
use crate::trace::accounting::{
    check_frame, Accountant, AccountingCounters, DPC, IDLE, INTERRUPT, UNASSIGNED,
};
use crate::trace::payload::{self, opcode};
use std::collections::{HashMap, HashSet};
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

/// Thermo's own session GUID (any unique GUID is valid for a system logger).
const SESSION_GUID: GUID = GUID::from_u128(0x7d3a8a4e_5c1b_4f2e_9b61_2f0c8e9d4a17);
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

struct ProcRec {
    owner: u32,
}

struct Consumer {
    acct: Accountant,
    threads: HashMap<u32, u32>,
    procs: HashMap<u32, ProcRec>,
    unresolvable: HashSet<u32>,
    system_owner: u32,
    sink: Box<dyn FnMut(TraceFrame) + Send>,
    shared: Arc<Shared>,
    dpc_isr: bool,
    lost_seen: u64,
    ncpu: usize,
}

fn basename(path: &str) -> String {
    path.rsplit('\\').next().unwrap_or(path).to_string()
}

impl Consumer {
    fn app_owner(&mut self, pid: u32, birth_us: u64, name: String) -> u32 {
        let kind = if pid == 4 {
            OwnerKind::System
        } else {
            OwnerKind::Application
        };
        self.acct.intern(TraceOwner {
            kind,
            pid,
            birth: birth_us,
            name,
        })
    }

    fn owner_for_pid(&mut self, pid: u32) -> u32 {
        match pid {
            0 => return IDLE,
            4 => return self.system_owner,
            _ => {}
        }
        if let Some(p) = self.procs.get(&pid) {
            return p.owner;
        }
        // A process we have not seen (started between snapshot and session, events reordered).
        let ft = creation_time(pid).unwrap_or(0);
        let name = open_verified(pid, ft)
            .and_then(|h| image_path(h.raw()))
            .map(|p| basename(&p))
            .unwrap_or_else(|| format!("pid {pid}"));
        let owner = self.app_owner(pid, filetime_to_unix_us(ft), name);
        self.procs.insert(pid, ProcRec { owner });
        owner
    }

    fn owner_for_tid(&mut self, tid: u32) -> u32 {
        if tid == 0 {
            return IDLE;
        }
        if let Some(&pid) = self.threads.get(&tid) {
            return self.owner_for_pid(pid);
        }
        if !self.unresolvable.contains(&tid) {
            // The thread-start event may sit in another CPU's not-yet-delivered buffer: ask the kernel.
            self.shared.resolves.fetch_add(1, Ordering::Relaxed);
            let pid = unsafe {
                OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, tid)
                    .ok()
                    .map(|h| {
                        let h = super::util::OwnedHandle(h);
                        GetProcessIdOfThread(h.raw())
                    })
            };
            if let Some(pid) = pid.filter(|&p| p != 0 || tid == 0) {
                self.threads.insert(tid, pid);
                return self.owner_for_pid(pid);
            }
            self.shared.resolve_failures.fetch_add(1, Ordering::Relaxed);
            self.unresolvable.insert(tid);
        }
        self.acct.note_unknown_thread();
        UNASSIGNED
    }

    fn handle(&mut self, rec: &EVENT_RECORD) {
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
        self.shared.events.fetch_add(1, Ordering::Relaxed);

        let lost = self.shared.session_events_lost.load(Ordering::Relaxed)
            + self.shared.session_rt_buffers_lost.load(Ordering::Relaxed);
        if lost > self.lost_seen {
            self.acct.lost(lost - self.lost_seen);
            self.lost_seen = lost;
        }

        match (guid, op) {
            (payload::THREAD_GUID, opcode::CSWITCH) => match payload::parse_cswitch(data) {
                Some(cs) => {
                    let old = if self.acct.is_fresh(cpu) {
                        Some(self.owner_for_tid(cs.old_tid))
                    } else {
                        None
                    };
                    let owner = self.owner_for_tid(cs.new_tid);
                    self.acct
                        .switch_from(cpu, ts, cs.old_tid, old, cs.new_tid, owner);
                }
                None => self.acct.observe(cpu, ts),
            },
            (payload::THREAD_GUID, opcode::START | opcode::DC_START) => {
                if let Some((pid, tid)) = payload::parse_thread(data) {
                    self.threads.insert(tid, pid);
                    self.unresolvable.remove(&tid);
                }
                self.acct.observe(cpu, ts);
            }
            (payload::THREAD_GUID, opcode::END) => {
                if let Some((_, tid)) = payload::parse_thread(data) {
                    self.threads.remove(&tid);
                }
                self.acct.observe(cpu, ts);
            }
            (payload::PROCESS_GUID, opcode::START | opcode::DC_START) => {
                if let Some(p) = payload::parse_process(data, h.EventDescriptor.Version, ptr) {
                    let known = op == opcode::DC_START && self.procs.contains_key(&p.pid);
                    if !known && p.pid > 4 {
                        // A new process (or a PID reused): identity from the kernel's creation time.
                        let ft = creation_time(p.pid).unwrap_or(0);
                        let owner = self.app_owner(p.pid, filetime_to_unix_us(ft), p.image_name);
                        self.procs.insert(p.pid, ProcRec { owner });
                    }
                }
                self.acct.observe(cpu, ts);
            }
            (
                payload::PERFINFO_GUID,
                opcode::DPC | opcode::THREAD_DPC | opcode::TIMER_DPC | opcode::ISR,
            ) if self.dpc_isr => match payload::parse_initial_time(data) {
                Some(start) => {
                    let owner = if op == opcode::ISR { INTERRUPT } else { DPC };
                    self.acct.interval(cpu, qpc_to_ns(start), ts, owner);
                }
                None => self.acct.observe(cpu, ts),
            },
            (
                payload::LOST_EVENT_GUID,
                opcode::RT_LOST_EVENT | opcode::RT_LOST_BUFFER | opcode::RT_LOST_FILE,
            ) => self.acct.lost(1),
            (payload::EVENT_TRACE_GUID, _) => {} // header/rundown markers carry no CPU stream meaning
            _ => self.acct.observe(cpu, ts),
        }
        for f in self.acct.take_ready() {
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
        let wname = wide(&name);

        // Seed thread → process and process → identity from one snapshot taken just before the start.
        let mut nt = NtReader::new(1);
        let snapshot = nt.processes(true)?;
        let mut acct = Accountant::new(
            cpu_count,
            config.period_ms * 1_000_000,
            config.slack_ms * 1_000_000,
        );
        let mut threads = HashMap::new();
        let mut procs = HashMap::new();
        let mut system_owner = UNASSIGNED;
        for p in &snapshot {
            for &t in &p.thread_ids {
                if p.pid != 0 {
                    threads.insert(t, p.pid);
                }
            }
            let birth = filetime_to_unix_us(p.create_time);
            if p.pid == 4 {
                system_owner = acct.intern(TraceOwner {
                    kind: OwnerKind::System,
                    pid: 4,
                    birth,
                    name: "System".into(),
                });
            } else if p.pid != 0 {
                let owner = acct.intern(TraceOwner {
                    kind: OwnerKind::Application,
                    pid: p.pid,
                    birth,
                    name: p.name.clone(),
                });
                procs.insert(p.pid, ProcRec { owner });
            }
        }
        if system_owner == UNASSIGNED {
            system_owner = acct.intern(TraceOwner {
                kind: OwnerKind::System,
                pid: 4,
                birth: 0,
                name: "System".into(),
            });
        }

        let mut flags =
            EVENT_TRACE_FLAG_PROCESS.0 | EVENT_TRACE_FLAG_THREAD.0 | EVENT_TRACE_FLAG_CSWITCH.0;
        if config.dpc_isr {
            flags |= EVENT_TRACE_FLAG_DPC.0 | EVENT_TRACE_FLAG_INTERRUPT.0;
        }
        let mut control = CONTROLTRACE_HANDLE::default();
        let start_once = |control: &mut CONTROLTRACE_HANDLE| unsafe {
            let mut buf = properties(&name);
            let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
            (*p).Wnode.Guid = SESSION_GUID;
            (*p).Wnode.ClientContext = 1; // QPC timestamps
            (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
            (*p).BufferSize = config.buffer_kb.clamp(4, 1024);
            (*p).MinimumBuffers = (2 * cpu_count as u32).max(16);
            (*p).MaximumBuffers = (8 * cpu_count as u32).max(64);
            (*p).FlushTimer = 1;
            (*p).EnableFlags = EVENT_TRACE_FLAG(flags);
            StartTraceW(control, PCWSTR(wname.as_ptr()), p)
        };
        let mut r = start_once(&mut control);
        if r == ERROR_ALREADY_EXISTS {
            // Our own name: a previous run crashed without stopping it.
            let _ = stop_session_by_name(&name);
            r = start_once(&mut control);
        }
        if r != ERROR_SUCCESS {
            return Err(format!(
                "StartTraceW({name}) failed: {} (needs administrator / SeSystemProfilePrivilege)",
                r.0
            ));
        }
        if let Ok(mut a) = ACTIVE.lock() {
            a.push(name.clone());
        }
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

        let shared = Arc::new(Shared::default());
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let consumer_shared = shared.clone();
        let consumer_name = name.clone();
        let dpc_isr = config.dpc_isr;
        let consumer = std::thread::Builder::new()
            .name("thermo-etw-consumer".into())
            .spawn(move || {
                let mut c = Box::new(Consumer {
                    acct,
                    threads,
                    procs,
                    unresolvable: HashSet::new(),
                    system_owner,
                    sink,
                    shared: consumer_shared.clone(),
                    dpc_isr,
                    lost_seen: 0,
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
                if let Ok(mut f) = consumer_shared.final_counters.lock() {
                    *f = Some(c.acct.counters.clone());
                }
                drop(c);
            })
            .map_err(|e| e.to_string())?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => {}
            other => {
                let _ = stop_session_by_name(&name);
                let _ = consumer.join();
                return Err(match other {
                    Ok(Err(e)) => e,
                    _ => "consumer thread did not start".into(),
                });
            }
        }

        let flush_shared = shared.clone();
        let flush_name = name.clone();
        let flush_every = Duration::from_millis(config.flush_ms.max(50));
        let flusher = std::thread::Builder::new()
            .name("thermo-etw-flush".into())
            .spawn(move || {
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
                        let _ =
                            ControlTraceW(control, PCWSTR::null(), p, EVENT_TRACE_CONTROL_FLUSH);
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
            })
            .map_err(|e| e.to_string())?;

        if config.kick {
            kick_cpus(
                cpu_count,
                Some(Duration::from_millis(config.period_ms + 30)),
            );
        }

        Ok(SchedulerTrace {
            name,
            control,
            shared,
            consumer: Some(consumer),
            flusher: Some(flusher),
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
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(f) = self.flusher.take() {
            let _ = f.join();
        }
        let mut buf = properties(&self.name);
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        let r = unsafe { ControlTraceW(self.control, PCWSTR::null(), p, EVENT_TRACE_CONTROL_STOP) };
        if r == ERROR_SUCCESS {
            unsafe {
                self.shared
                    .session_events_lost
                    .store((*p).EventsLost as u64, Ordering::Relaxed);
                self.shared
                    .session_rt_buffers_lost
                    .store((*p).RealTimeBuffersLost as u64, Ordering::Relaxed);
                self.shared
                    .session_buffers_written
                    .store((*p).BuffersWritten as u64, Ordering::Relaxed);
            }
        } else {
            let _ = stop_session_by_name(&self.name);
        }
        if let Some(c) = self.consumer.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !c.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !c.is_finished() {
                let h = self.shared.consume_handle.load(Ordering::SeqCst);
                unsafe {
                    let _ = CloseTrace(PROCESSTRACE_HANDLE { Value: h });
                }
            }
            let _ = c.join();
        }
        if let Ok(mut a) = ACTIVE.lock() {
            a.retain(|n| n != &self.name);
        }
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

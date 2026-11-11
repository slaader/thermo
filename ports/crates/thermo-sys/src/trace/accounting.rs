//! Per-CPU scheduler accounting into fixed frames (250 ms by default). Platform neutral and fed with
//! already-decoded events, so the invariants are unit-tested on every OS.
//!
//! Accounting rules (Docs/SPEC.md "Rozpad konkrétního jádra"):
//! * every nanosecond of every CPU between the session origin and a closed frame boundary goes to
//!   exactly one owner: an application `(pid, birth)`, System (PID 4), Idle, Interrupt/DPC (optional
//!   events) or **Unassigned** — nothing is counted twice and nothing is silently moved to idle;
//! * per CPU the shares of a frame sum to exactly the frame length (integer ns, no rounding);
//! * time before the first context switch on a CPU, after lost events, or across a discontinuity
//!   (the switched-out thread is not the one we believed was running) is Unassigned;
//! * frames carry their real `[start, end)` boundaries; a frame is closed when every CPU's event
//!   stream has passed its end, or when the newest event of any CPU is `slack` past it (an idle CPU
//!   that logged nothing simply kept running what it ran, which is exactly what we account).
//!
//! Real-time ETW delivers per-CPU buffers that are ordered within a CPU but not across CPUs, which is
//! why the closing rule is per CPU plus a slack watermark instead of the Mac's single sorted stream.

use crate::model::{OwnerKind, TraceCpu, TraceFrame, TraceOwner, TraceShare};
use std::collections::{HashMap, VecDeque};

pub const UNASSIGNED: u32 = 0;
pub const IDLE: u32 = 1;
pub const INTERRUPT: u32 = 2;
pub const DPC: u32 = 3;

/// Bound on frames kept open (a CPU running ahead of the closing boundary). 1024 × 250 ms = 256 s;
/// an event further ahead than that is treated as a bad timestamp and ignored.
const MAX_OPEN_FRAMES: u64 = 1024;

#[derive(Debug, Clone, Copy)]
struct CpuState {
    running: u32,
    tid: u32,
    accounted: u64,
    last_ts: u64,
    synced: bool,
    /// No switch seen since the origin and no loss since: the first switch's OldThreadId is the thread
    /// that has been running since before the origin, so that interval is attributable exactly.
    fresh: bool,
}

#[derive(Debug)]
struct OpenFrame {
    start: u64,
    end: u64,
    cpus: Vec<Vec<(u32, u64)>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AccountingCounters {
    pub events: u64,
    pub frames: u64,
    pub lost_events: u64,
    pub late_events: u64,
    pub discontinuities: u64,
    pub unknown_threads: u64,
    pub bad_cpu: u64,
    pub bad_timestamps: u64,
}

pub struct Accountant {
    period: u64,
    slack: u64,
    begin: Option<u64>,
    cpus: Vec<CpuState>,
    open: VecDeque<OpenFrame>,
    first_index: u64,
    owners: Vec<TraceOwner>,
    owner_ids: HashMap<(OwnerKind, u32, u64), u32>,
    watermark: u64,
    frame_events: u64,
    ready: Vec<TraceFrame>,
    pub counters: AccountingCounters,
}

fn special(kind: OwnerKind, name: &str) -> TraceOwner {
    TraceOwner {
        kind,
        pid: 0,
        birth: 0,
        name: name.to_string(),
    }
}

impl Accountant {
    pub fn new(cpu_count: usize, period_ns: u64, slack_ns: u64) -> Self {
        assert!(period_ns > 0 && cpu_count > 0);
        let mut a = Accountant {
            period: period_ns,
            slack: slack_ns,
            begin: None,
            cpus: vec![
                CpuState {
                    running: UNASSIGNED,
                    tid: u32::MAX,
                    accounted: 0,
                    last_ts: 0,
                    synced: false,
                    fresh: true
                };
                cpu_count
            ],
            open: VecDeque::new(),
            first_index: 0,
            owners: Vec::new(),
            owner_ids: HashMap::new(),
            watermark: 0,
            frame_events: 0,
            ready: Vec::new(),
            counters: AccountingCounters::default(),
        };
        for (kind, name) in [
            (OwnerKind::Unassigned, "Unassigned"),
            (OwnerKind::Idle, "Idle"),
            (OwnerKind::Interrupt, "Hardware interrupts (ISR)"),
            (OwnerKind::Dpc, "Deferred procedure calls (DPC)"),
        ] {
            a.intern(special(kind, name));
        }
        a
    }

    pub fn cpu_count(&self) -> usize {
        self.cpus.len()
    }
    pub fn period_ns(&self) -> u64 {
        self.period
    }
    pub fn begin(&self) -> Option<u64> {
        self.begin
    }

    /// Interns an owner; identity is `(kind, pid, birth)`, the first name seen is kept.
    pub fn intern(&mut self, owner: TraceOwner) -> u32 {
        let key = (owner.kind, owner.pid, owner.birth);
        if let Some(&id) = self.owner_ids.get(&key) {
            return id;
        }
        let id = self.owners.len() as u32;
        self.owners.push(owner);
        self.owner_ids.insert(key, id);
        id
    }

    pub fn owner(&self, id: u32) -> &TraceOwner {
        &self.owners[id as usize]
    }

    /// Counts a thread that could not be resolved to a process (the caller passes UNASSIGNED).
    pub fn note_unknown_thread(&mut self) {
        self.counters.unknown_threads += 1;
    }

    fn origin(&mut self, ts: u64) -> u64 {
        if let Some(b) = self.begin {
            return b;
        }
        self.begin = Some(ts);
        for c in &mut self.cpus {
            c.accounted = ts;
        }
        ts
    }

    /// Validates cpu and timestamp; returns false if the event must be ignored entirely.
    fn admit(&mut self, cpu: usize, ts: u64) -> bool {
        self.counters.events += 1;
        self.frame_events += 1;
        if cpu >= self.cpus.len() {
            self.counters.bad_cpu += 1;
            return false;
        }
        let begin = self.origin(ts);
        if ts >= begin && (ts - begin) / self.period >= self.first_index + MAX_OPEN_FRAMES {
            self.counters.bad_timestamps += 1;
            return false;
        }
        true
    }

    fn observe_ts(&mut self, cpu: usize, ts: u64) {
        let c = &mut self.cpus[cpu];
        if ts > c.last_ts {
            c.last_ts = ts;
        }
        if ts > self.watermark {
            self.watermark = ts;
        }
    }

    /// True while `cpu` has not switched since the origin (and lost nothing): the caller should then
    /// resolve the switched-out thread and pass it to [`Accountant::switch_from`].
    pub fn is_fresh(&self, cpu: u32) -> bool {
        self.cpus.get(cpu as usize).is_some_and(|c| c.fresh)
    }

    /// A context switch on `cpu` at `ts`: `old_tid` stops, `new_tid` (owned by `new_owner`) starts.
    pub fn switch(&mut self, cpu: u32, ts: u64, old_tid: u32, new_tid: u32, new_owner: u32) {
        self.switch_from(cpu, ts, old_tid, None, new_tid, new_owner);
    }

    /// Like [`Accountant::switch`]; `old_owner` (when known) owns the time since the origin on a
    /// fresh CPU instead of Unassigned.
    pub fn switch_from(
        &mut self,
        cpu: u32,
        ts: u64,
        old_tid: u32,
        old_owner: Option<u32>,
        new_tid: u32,
        new_owner: u32,
    ) {
        let cpu = cpu as usize;
        if !self.admit(cpu, ts) {
            return;
        }
        let begin = self.begin.unwrap_or(0);
        let state = self.cpus[cpu];
        if ts < state.accounted {
            // Older than time already accounted on this CPU: closed time is never re-attributed.
            // The exception is an event from before the origin on a CPU with nothing accounted yet
            // (another CPU's buffer was delivered first): it only tells us who runs at the origin.
            let pre_origin = ts < begin && state.accounted == begin;
            if !pre_origin {
                self.counters.late_events += 1;
            }
            let c = &mut self.cpus[cpu];
            if ts >= c.last_ts {
                c.running = new_owner;
                c.tid = new_tid;
                c.synced = true;
                c.fresh = false;
            }
            self.observe_ts(cpu, ts);
            self.close_ready();
            return;
        }
        if state.synced && state.tid != old_tid {
            // We missed a switch: we do not know who ran since the last event on this CPU.
            self.counters.discontinuities += 1;
            self.cpus[cpu].running = UNASSIGNED;
        }
        if state.fresh && ts >= begin {
            if let Some(o) = old_owner {
                self.cpus[cpu].running = o;
            }
        }
        self.account(cpu, ts);
        let c = &mut self.cpus[cpu];
        c.running = new_owner;
        c.tid = new_tid;
        c.synced = true;
        c.fresh = false;
        self.observe_ts(cpu, ts);
        self.close_ready();
    }

    /// An interval with known start and end on `cpu` (DPC or ISR events report their start time).
    pub fn interval(&mut self, cpu: u32, start: u64, end: u64, owner: u32) {
        let cpu = cpu as usize;
        if !self.admit(cpu, end) || start > end {
            return;
        }
        if end < self.cpus[cpu].accounted {
            self.counters.late_events += 1;
            self.observe_ts(cpu, end);
            return;
        }
        let from = start.max(self.cpus[cpu].accounted);
        self.account(cpu, from);
        self.account_as(cpu, end, owner);
        self.observe_ts(cpu, end);
        self.close_ready();
    }

    /// Any other event logged on `cpu` (thread start, process rundown…): advances that CPU's stream.
    pub fn observe(&mut self, cpu: u32, ts: u64) {
        let cpu = cpu as usize;
        if !self.admit(cpu, ts) {
            return;
        }
        self.observe_ts(cpu, ts);
        self.close_ready();
    }

    /// Events were lost (ETW lost-event notification or a session counter increase). From now until
    /// each CPU's next context switch its time is Unassigned; never idle.
    /// Time up to each CPU's newest delivered event is still known; the loss is somewhere after it.
    pub fn lost(&mut self, count: u64) {
        self.counters.lost_events += count.max(1);
        if self.begin.is_none() {
            return;
        }
        for cpu in 0..self.cpus.len() {
            let known = self.cpus[cpu].last_ts;
            if known > self.cpus[cpu].accounted {
                self.account(cpu, known);
            }
            let c = &mut self.cpus[cpu];
            c.synced = false;
            c.fresh = false;
            c.running = UNASSIGNED;
        }
    }

    fn frame_index(&self, ts: u64) -> u64 {
        (ts - self.begin.unwrap_or(0)) / self.period
    }

    fn frame_mut(&mut self, index: u64) -> &mut OpenFrame {
        let begin = self.begin.unwrap_or(0);
        let n = self.cpus.len();
        let rel = (index - self.first_index) as usize;
        while self.open.len() <= rel {
            let k = self.first_index + self.open.len() as u64;
            self.open.push_back(OpenFrame {
                start: begin + k * self.period,
                end: begin + (k + 1) * self.period,
                cpus: vec![Vec::new(); n],
            });
        }
        &mut self.open[rel]
    }

    fn account(&mut self, cpu: usize, ts: u64) {
        let owner = self.cpus[cpu].running;
        self.account_as(cpu, ts, owner);
    }

    fn account_as(&mut self, cpu: usize, ts: u64, owner: u32) {
        let begin = self.begin.unwrap_or(0);
        while self.cpus[cpu].accounted < ts {
            let from = self.cpus[cpu].accounted;
            let k = self.frame_index(from);
            let frame_end = begin + (k + 1) * self.period;
            let to = ts.min(frame_end);
            let frame = self.frame_mut(k);
            let bucket = &mut frame.cpus[cpu];
            match bucket.iter_mut().find(|(o, _)| *o == owner) {
                Some(entry) => entry.1 += to - from,
                None => bucket.push((owner, to - from)),
            }
            self.cpus[cpu].accounted = to;
        }
    }

    fn can_close(&self, end: u64) -> bool {
        self.watermark >= end.saturating_add(self.slack)
            || self.cpus.iter().all(|c| c.last_ts >= end)
    }

    fn close_ready(&mut self) {
        let Some(begin) = self.begin else { return };
        loop {
            let end = begin + (self.first_index + 1) * self.period;
            if !self.can_close(end) {
                break;
            }
            for cpu in 0..self.cpus.len() {
                self.account(cpu, end);
            }
            let index = self.first_index;
            self.frame_mut(index); // exists even if no CPU accounted into it (cannot happen after the loop above)
            let frame = self.open.pop_front().expect("open frame");
            self.first_index += 1;
            let built = self.build(frame);
            self.ready.push(built);
        }
    }

    fn build(&mut self, frame: OpenFrame) -> TraceFrame {
        let mut local: HashMap<u32, u32> = HashMap::new();
        let mut owners = Vec::new();
        let mut cpus = Vec::with_capacity(frame.cpus.len());
        for (cpu, bucket) in frame.cpus.into_iter().enumerate() {
            let mut shares = Vec::with_capacity(bucket.len());
            for (owner, ns) in bucket {
                if ns == 0 {
                    continue;
                }
                let id = *local.entry(owner).or_insert_with(|| {
                    owners.push(self.owners[owner as usize].clone());
                    (owners.len() - 1) as u32
                });
                shares.push(TraceShare { owner: id, ns });
            }
            cpus.push(TraceCpu {
                cpu: cpu as u32,
                shares,
            });
        }
        self.counters.frames += 1;
        let events = std::mem::take(&mut self.frame_events);
        TraceFrame {
            seq: self.counters.frames - 1,
            start_ns: frame.start,
            end_ns: frame.end,
            owners,
            cpus,
            events,
            lost_events: self.counters.lost_events,
            late_events: self.counters.late_events,
            discontinuities: self.counters.discontinuities,
            unknown_threads: self.counters.unknown_threads,
        }
    }

    /// Frames closed since the last call, oldest first.
    pub fn take_ready(&mut self) -> Vec<TraceFrame> {
        std::mem::take(&mut self.ready)
    }

    /// Newest timestamp seen on any CPU.
    pub fn watermark(&self) -> u64 {
        self.watermark
    }
}

/// Checks the frame invariant: per CPU, shares sum to exactly the frame length, owners in range.
pub fn check_frame(frame: &TraceFrame, cpu_count: usize) -> Result<(), String> {
    if frame.end_ns <= frame.start_ns {
        return Err(format!("frame {} has non-positive length", frame.seq));
    }
    if frame.cpus.len() != cpu_count {
        return Err(format!(
            "frame {} has {} cpus, expected {}",
            frame.seq,
            frame.cpus.len(),
            cpu_count
        ));
    }
    let length = frame.length_ns();
    for (i, cpu) in frame.cpus.iter().enumerate() {
        let total: u64 = cpu.shares.iter().map(|s| s.ns).sum();
        if total != length {
            return Err(format!(
                "frame {} cpu {}: shares {} ns != length {} ns",
                frame.seq, i, total, length
            ));
        }
        if let Some(s) = cpu
            .shares
            .iter()
            .find(|s| s.owner as usize >= frame.owners.len())
        {
            return Err(format!(
                "frame {} cpu {}: owner {} out of range",
                frame.seq, i, s.owner
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: u64 = 250_000_000;

    fn app(a: &mut Accountant, pid: u32) -> u32 {
        a.intern(TraceOwner {
            kind: OwnerKind::Application,
            pid,
            birth: 1000 + pid as u64,
            name: format!("p{pid}"),
        })
    }

    fn share(frame: &TraceFrame, cpu: usize, kind: OwnerKind, pid: u32) -> u64 {
        frame.cpus[cpu]
            .shares
            .iter()
            .filter(|s| {
                let o = &frame.owners[s.owner as usize];
                o.kind == kind && o.pid == pid
            })
            .map(|s| s.ns)
            .sum()
    }

    #[test]
    fn single_cpu_frames_sum_to_length() {
        let mut a = Accountant::new(1, P, 0);
        let p7 = app(&mut a, 7);
        a.switch(0, 1_000, u32::MAX, 0, IDLE); // origin; before it nothing is known
        a.switch(0, 1_000 + 100_000_000, 0, 70, p7);
        a.switch(0, 1_000 + 300_000_000, 70, 0, IDLE);
        a.observe(0, 1_000 + 2 * P);
        let frames = a.take_ready();
        assert_eq!(frames.len(), 2);
        for f in &frames {
            check_frame(f, 1).unwrap();
        }
        assert_eq!(share(&frames[0], 0, OwnerKind::Idle, 0), 100_000_000);
        assert_eq!(share(&frames[0], 0, OwnerKind::Application, 7), 150_000_000);
        assert_eq!(share(&frames[1], 0, OwnerKind::Application, 7), 50_000_000);
        assert_eq!(share(&frames[1], 0, OwnerKind::Idle, 0), 200_000_000);
        assert_eq!(frames[0].start_ns, 1_000);
        assert_eq!(frames[1].end_ns, 1_000 + 2 * P);
    }

    #[test]
    fn time_before_first_switch_is_unassigned_not_idle() {
        let mut a = Accountant::new(2, P, 0);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1); // origin 0, cpu0 known from 0
        a.switch(1, 50_000_000, 99, 0, IDLE); // cpu1 unknown until 50 ms
        a.observe(0, P);
        a.observe(1, P);
        let f = &a.take_ready()[0];
        check_frame(f, 2).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), P);
        assert_eq!(share(f, 1, OwnerKind::Unassigned, 0), 50_000_000);
        assert_eq!(share(f, 1, OwnerKind::Idle, 0), 200_000_000);
    }

    #[test]
    fn first_switch_attributes_time_since_origin_to_the_switched_out_thread() {
        let mut a = Accountant::new(2, P, 0);
        let p1 = app(&mut a, 1);
        let p2 = app(&mut a, 2);
        a.observe(0, 0); // origin
        assert!(a.is_fresh(1));
        a.switch_from(1, 100_000_000, 20, Some(p2), 0, IDLE); // p2 ran on CPU1 since before the origin
        a.switch_from(0, 50_000_000, 10, Some(p1), 0, IDLE);
        assert!(!a.is_fresh(1));
        a.observe(0, P);
        a.observe(1, P);
        let f = &a.take_ready()[0];
        check_frame(f, 2).unwrap();
        assert_eq!(share(f, 1, OwnerKind::Application, 2), 100_000_000);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 50_000_000);
        assert_eq!(share(f, 1, OwnerKind::Unassigned, 0), 0);
        // After a loss the CPU is no longer fresh: the switched-out thread's start is unknown.
        a.lost(1);
        assert!(!a.is_fresh(0));
    }

    #[test]
    fn silent_cpu_closes_by_slack_and_keeps_running_owner() {
        let mut a = Accountant::new(2, P, 100_000_000);
        let p1 = app(&mut a, 1);
        let p2 = app(&mut a, 2);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.switch(1, 0, u32::MAX, 20, p2);
        // cpu1 logs nothing more; cpu0 keeps going.
        a.switch(0, P + 50_000_000, 10, 10, p1);
        assert!(a.take_ready().is_empty(), "not yet past slack");
        a.switch(0, P + 100_000_000, 10, 10, p1);
        let frames = a.take_ready();
        assert_eq!(frames.len(), 1);
        check_frame(&frames[0], 2).unwrap();
        assert_eq!(share(&frames[0], 1, OwnerKind::Application, 2), P);
    }

    #[test]
    fn discontinuity_goes_to_unassigned() {
        let mut a = Accountant::new(1, P, 0);
        let p1 = app(&mut a, 1);
        let p2 = app(&mut a, 2);
        a.switch(0, 0, u32::MAX, 10, p1);
        // The CPU switches out tid 30, not the tid 10 we believed was running: a switch was missed.
        a.switch(0, 100_000_000, 30, 20, p2);
        a.observe(0, P);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(a.counters.discontinuities, 1);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 100_000_000);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 0);
        assert_eq!(share(f, 0, OwnerKind::Application, 2), 150_000_000);
    }

    #[test]
    fn lost_events_reduce_coverage_not_increase_idle() {
        let mut a = Accountant::new(1, P, 0);
        a.switch(0, 0, u32::MAX, 0, IDLE);
        a.observe(0, 100_000_000);
        a.lost(3);
        let p1 = app(&mut a, 1);
        a.switch(0, 200_000_000, 0, 10, p1); // unsynchronised: no discontinuity counted
        a.observe(0, P);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Idle, 0), 100_000_000);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 100_000_000);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 50_000_000);
        assert_eq!(f.lost_events, 3);
        assert_eq!(a.counters.discontinuities, 0);
    }

    #[test]
    fn dpc_interval_is_carved_out_of_the_running_thread() {
        let mut a = Accountant::new(1, P, 0);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.interval(0, 100_000_000, 120_000_000, DPC);
        a.interval(0, 130_000_000, 131_000_000, INTERRUPT);
        a.observe(0, P);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Dpc, 0), 20_000_000);
        assert_eq!(share(f, 0, OwnerKind::Interrupt, 0), 1_000_000);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), P - 21_000_000);
    }

    #[test]
    fn late_event_is_counted_and_never_rewrites_closed_time() {
        let mut a = Accountant::new(2, P, 0);
        let p1 = app(&mut a, 1);
        let p2 = app(&mut a, 2);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.switch(1, 0, u32::MAX, 20, p2);
        a.observe(1, 2 * P); // CPU1 alone pushes the watermark: frames 0 and 1 close, CPU0 kept running p1
        let closed = a.take_ready();
        assert_eq!(closed.len(), 2);
        assert_eq!(share(&closed[0], 0, OwnerKind::Application, 1), P);
        a.switch(0, P / 2, 10, 0, IDLE); // CPU0's delayed buffer: its frame is already closed
        assert_eq!(a.counters.late_events, 1);
        a.observe(0, 3 * P);
        a.observe(1, 3 * P);
        let f = &a.take_ready()[0];
        check_frame(f, 2).unwrap();
        // The late switch still updates who runs from now on.
        assert_eq!(share(f, 0, OwnerKind::Idle, 0), P);
    }

    #[test]
    fn pre_origin_event_from_another_cpu_sets_state_without_late_count() {
        let mut a = Accountant::new(2, P, 0);
        let p1 = app(&mut a, 1);
        a.switch(1, 1_000_000, u32::MAX, 0, IDLE); // origin = 1 ms (first delivered buffer)
        a.switch(0, 500_000, u32::MAX, 10, p1); // CPU0's buffer arrives later with an earlier event
        assert_eq!(a.counters.late_events, 0);
        a.observe(0, 1_000_000 + P);
        a.observe(1, 1_000_000 + P);
        let f = &a.take_ready()[0];
        check_frame(f, 2).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), P);
    }

    #[test]
    fn fuzz_interleaved_streams_keep_invariant() {
        // Deterministic LCG; per-CPU ordered streams merged in random order, like ETW real time.
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        let cpus = 8usize;
        let mut a = Accountant::new(cpus, P, 300_000_000);
        let owners: Vec<u32> = (1..20).map(|p| app(&mut a, p)).collect();
        let mut streams: Vec<Vec<(u64, u32, u32)>> = vec![Vec::new(); cpus];
        for (cpu, stream) in streams.iter_mut().enumerate() {
            let mut t = 1_000 + cpu as u64 * 7;
            let mut tid = 0u32;
            for _ in 0..2000 {
                t += 1 + next() % 3_000_000;
                let new_tid = (next() % 20) as u32;
                stream.push((t, tid, new_tid));
                tid = new_tid;
            }
        }
        let mut pos = vec![0usize; cpus];
        let mut frames = Vec::new();
        loop {
            // Real-time ETW lags per CPU by at most a flush period or two: model a 200 ms window.
            let heads: Vec<(usize, u64)> = (0..cpus)
                .filter(|&c| pos[c] < streams[c].len())
                .map(|c| (c, streams[c][pos[c]].0))
                .collect();
            let Some(oldest) = heads.iter().map(|h| h.1).min() else {
                break;
            };
            let live: Vec<usize> = heads
                .iter()
                .filter(|h| h.1 <= oldest + 200_000_000)
                .map(|h| h.0)
                .collect();
            let c = live[(next() as usize) % live.len()];
            let burst = 1 + (next() % 50) as usize;
            for _ in 0..burst {
                if pos[c] >= streams[c].len() {
                    break;
                }
                let (t, old, new) = streams[c][pos[c]];
                pos[c] += 1;
                let owner = if new == 0 {
                    IDLE
                } else {
                    owners[new as usize - 1]
                };
                a.switch(c as u32, t, old, new, owner);
            }
            frames.extend(a.take_ready());
        }
        assert!(frames.len() > 10);
        for (i, f) in frames.iter().enumerate() {
            check_frame(f, cpus).unwrap();
            assert_eq!(f.seq, i as u64);
            if i > 0 {
                assert_eq!(f.start_ns, frames[i - 1].end_ns, "frames are contiguous");
            }
        }
        assert_eq!(a.counters.discontinuities, 0);
        assert_eq!(a.counters.late_events, 0);
    }
}

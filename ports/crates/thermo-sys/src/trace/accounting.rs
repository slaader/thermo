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
//! * a loss is an attribution discontinuity of unknown position: all *thread* attribution still in
//!   open frames becomes Unassigned (closed frames are never rewritten), and so does every CPU's time
//!   until its next context switch — a delivered non-switch event proves nothing about who ran;
//! * DPC/ISR intervals are reported when they *end*, so a nested ISR arrives before its enclosing DPC.
//!   Intervals are overlays on the thread timeline: each claims the part of `[start, end)` that no
//!   earlier-reported (= more deeply nested) interval claimed, taken from the thread that ran then;
//! * frames carry their real `[start, end)` boundaries; a frame is closed when every CPU's event
//!   stream has passed its end with a non-interval event (only DPC/ISR events can be logged inside a
//!   still-open DPC), or when the newest event of any CPU is `slack` past it (an idle CPU that logged
//!   nothing simply kept running what it ran, which is exactly what we account);
//! * owner metadata is reclaimed once no CPU state, open frame or caller-pinned record references it
//!   ([`Accountant::collect_owners`]), so a long session does not keep every process ever seen.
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
/// Hard bound on remembered DPC/ISR overlays per CPU. Overlays are kept until no enclosing interval
/// can still refer to them — a later interval never starts before the CPU's newest non-interval
/// event (`settled`) or the closed-frame horizon — so normally only the completed children of the
/// DPC in progress are held. Beyond the bound the two oldest are coalesced and the gap between
/// them becomes Unassigned (counted in `overlay_overflows`), never silently re-claimable.
const MAX_OVERLAYS: usize = 1024;

#[derive(Debug, Clone, Copy)]
struct CpuState {
    running: u32,
    tid: u32,
    accounted: u64,
    last_ts: u64,
    /// Newest non-interval event (switch, thread/process event): no DPC/ISR reported later can
    /// start before it, because only interval events are logged inside a running DPC/ISR.
    settled: u64,
    /// Since `seg_start`, all base (thread) time accounted on this CPU went to `seg_owner`.
    seg_start: u64,
    seg_owner: u32,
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
    /// DPC/ISR overlays coalesced because a CPU exceeded `MAX_OVERLAYS` unresolved nested
    /// intervals; each made the gap between two coalesced intervals Unassigned.
    #[serde(default)]
    pub overlay_overflows: u64,
}

pub struct Accountant {
    period: u64,
    slack: u64,
    begin: Option<u64>,
    cpus: Vec<CpuState>,
    open: VecDeque<OpenFrame>,
    first_index: u64,
    /// Per CPU: disjoint, sorted `[start, end)` ranges already claimed by DPC/ISR intervals.
    overlays: Vec<Vec<(u64, u64)>>,
    owners: Vec<TraceOwner>,
    owner_ids: HashMap<(OwnerKind, u32, u64), u32>,
    /// Reclaimed owner ids, reused by [`Accountant::intern`].
    free_ids: Vec<u32>,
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
                    settled: 0,
                    seg_start: 0,
                    seg_owner: UNASSIGNED,
                    synced: false,
                    fresh: true
                };
                cpu_count
            ],
            open: VecDeque::new(),
            first_index: 0,
            overlays: vec![Vec::new(); cpu_count],
            owners: Vec::new(),
            owner_ids: HashMap::new(),
            free_ids: Vec::new(),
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
        let id = match self.free_ids.pop() {
            Some(id) => {
                self.owners[id as usize] = owner;
                id
            }
            None => {
                self.owners.push(owner);
                (self.owners.len() - 1) as u32
            }
        };
        self.owner_ids.insert(key, id);
        id
    }

    /// Reclaims every owner that no CPU state, open frame or `pinned` id references (the caller pins
    /// the owners of its live process records). Reclaimed ids are reused by later interns; closed
    /// frames carry their own copies of the owners, so nothing already emitted can change.
    /// Returns the number of owners reclaimed.
    pub fn collect_owners(&mut self, pinned: impl IntoIterator<Item = u32>) -> usize {
        let mut keep = vec![false; self.owners.len()];
        for k in keep.iter_mut().take(DPC as usize + 1) {
            *k = true;
        }
        let mut mark = |id: u32| {
            if let Some(k) = keep.get_mut(id as usize) {
                *k = true;
            }
        };
        for id in pinned {
            mark(id);
        }
        for c in &self.cpus {
            mark(c.running);
            mark(c.seg_owner);
        }
        for f in &self.open {
            for bucket in &f.cpus {
                for &(o, _) in bucket {
                    mark(o);
                }
            }
        }
        let mut freed = 0;
        for (id, k) in keep.iter().enumerate() {
            if *k {
                continue;
            }
            let o = &self.owners[id];
            let key = (o.kind, o.pid, o.birth);
            if self.owner_ids.get(&key) == Some(&(id as u32)) {
                self.owner_ids.remove(&key);
                self.owners[id] = special(OwnerKind::Unassigned, "");
                self.free_ids.push(id as u32);
                freed += 1;
            }
        }
        freed
    }

    /// Owners currently interned (live identities, not counting reclaimed slots).
    pub fn retained_owners(&self) -> usize {
        self.owner_ids.len()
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
            c.seg_start = ts;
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

    /// `settles`: false for DPC/ISR events, which may be nested in an interval not yet reported.
    fn observe_ts(&mut self, cpu: usize, ts: u64, settles: bool) {
        let c = &mut self.cpus[cpu];
        if ts > c.last_ts {
            c.last_ts = ts;
        }
        if settles && ts > c.settled {
            c.settled = ts;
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
            self.observe_ts(cpu, ts, true);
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
        self.observe_ts(cpu, ts, true);
        self.close_ready();
    }

    /// Start of the oldest open frame: time before it is closed and never re-attributed.
    fn horizon(&self) -> u64 {
        self.begin.unwrap_or(0) + self.first_index * self.period
    }

    /// An interval with known start and end on `cpu` (DPC or ISR events report their start time
    /// and are logged at their end, so nested intervals arrive innermost first). The interval claims
    /// the part of `[start, end)` not claimed by an earlier-reported interval, taken from the thread
    /// that was running; nothing is attributed irrevocably before the enclosing interval arrives.
    pub fn interval(&mut self, cpu: u32, start: u64, end: u64, owner: u32) {
        let cpu = cpu as usize;
        if !self.admit(cpu, end) || start > end {
            return;
        }
        let begin = self.begin.unwrap_or(0);
        let horizon = self.horizon();
        if horizon > begin && start < horizon {
            // Entirely or partly inside a frame that is already closed (an interval ending before
            // the origin is merely pre-origin, like a pre-origin switch, and not late).
            self.counters.late_events += 1;
        }
        if end > horizon {
            if end > self.cpus[cpu].accounted {
                self.account(cpu, end);
            }
            let c = self.cpus[cpu];
            let lo = start.max(horizon).max(c.seg_start);
            if lo < end {
                // Claim the gaps between earlier (more deeply nested) overlays; no allocation.
                let mut ov = std::mem::take(&mut self.overlays[cpu]);
                // No interval reported from now on starts before `settled` (only DPC/ISR events
                // are logged inside a running DPC/ISR): ranges ending there are done.
                let floor = c.settled.max(horizon);
                if ov.first().is_some_and(|&(_, e)| e <= floor) {
                    ov.retain(|&(_, e)| e > floor);
                }
                let mut at = lo;
                for &(s, e) in &ov {
                    if e <= at || s >= end {
                        continue;
                    }
                    if s > at {
                        self.transfer(cpu, at, s, c.seg_owner, owner);
                    }
                    at = at.max(e);
                }
                if at < end {
                    self.transfer(cpu, at, end, c.seg_owner, owner);
                }
                ov.retain(|&(s, e)| e < lo || s > end);
                let pos = ov.partition_point(|&(s, _)| s < lo);
                ov.insert(pos, (lo, end));
                if ov.len() > MAX_OVERLAYS {
                    // Coalesce the two oldest: the gap between them may belong to an enclosing
                    // interval not yet reported or to the thread — unknown, so Unassigned.
                    let (s0, e0) = ov[0];
                    let (s1, e1) = ov[1];
                    self.transfer(cpu, e0, s1, c.seg_owner, UNASSIGNED);
                    ov[1] = (s0, e1);
                    ov.remove(0);
                    self.counters.overlay_overflows += 1;
                }
                self.overlays[cpu] = ov;
            }
        }
        self.observe_ts(cpu, end, false);
        self.close_ready();
    }

    /// Moves `[a, b)` of `cpu` (inside open frames) from owner `from` to owner `to`. Moves only
    /// what `from` actually holds there, so the per-frame sum is preserved whatever happens.
    fn transfer(&mut self, cpu: usize, a: u64, b: u64, from: u32, to: u32) {
        if from == to {
            return;
        }
        let begin = self.begin.unwrap_or(0);
        let mut at = a.max(self.horizon());
        while at < b {
            let k = self.frame_index(at);
            let frame_end = begin + (k + 1) * self.period;
            let upto = b.min(frame_end);
            let want = upto - at;
            let frame = self.frame_mut(k);
            let bucket = &mut frame.cpus[cpu];
            let moved = match bucket.iter_mut().find(|(o, _)| *o == from) {
                Some(entry) => {
                    let m = want.min(entry.1);
                    entry.1 -= m;
                    m
                }
                None => 0,
            };
            if moved > 0 {
                match bucket.iter_mut().find(|(o, _)| *o == to) {
                    Some(entry) => entry.1 += moved,
                    None => bucket.push((to, moved)),
                }
            }
            at = upto;
        }
    }

    /// Any other event logged on `cpu` (thread start, process rundown…): advances that CPU's stream.
    pub fn observe(&mut self, cpu: u32, ts: u64) {
        let cpu = cpu as usize;
        if !self.admit(cpu, ts) {
            return;
        }
        self.observe_ts(cpu, ts, true);
        self.close_ready();
    }

    /// Events were lost (ETW lost-event notification or a session counter increase). Where in the
    /// stream the loss happened is unknown — a delivered non-switch event does not prove the old
    /// thread kept running — so every thread attribution still in open frames becomes Unassigned
    /// (DPC/ISR intervals are self-contained and stay), as does each CPU's time until its next
    /// context switch; never idle. Closed frames are never rewritten.
    pub fn lost(&mut self, count: u64) {
        self.counters.lost_events += count.max(1);
        if self.begin.is_none() {
            return;
        }
        for frame in &mut self.open {
            for bucket in &mut frame.cpus {
                let mut moved = 0;
                for (o, ns) in bucket.iter_mut() {
                    if !matches!(*o, UNASSIGNED | INTERRUPT | DPC) {
                        moved += std::mem::take(ns);
                    }
                }
                if moved > 0 {
                    match bucket.iter_mut().find(|(o, _)| *o == UNASSIGNED) {
                        Some(entry) => entry.1 += moved,
                        None => bucket.push((UNASSIGNED, moved)),
                    }
                }
            }
        }
        for c in &mut self.cpus {
            c.synced = false;
            c.fresh = false;
            c.running = UNASSIGNED;
            // The open part of the current segment is now Unassigned; intervals take from it.
            c.seg_owner = UNASSIGNED;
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
        let c = &mut self.cpus[cpu];
        if c.accounted < ts && owner != c.seg_owner {
            c.seg_start = c.accounted;
            c.seg_owner = owner;
            self.overlays[cpu].clear();
        }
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
            || self.cpus.iter().all(|c| c.settled >= end)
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
            for ov in &mut self.overlays {
                ov.retain(|&(_, e)| e > end);
            }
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
        // The observe at 100 ms does not prove idle kept running (review finding 4): the whole
        // uncertain stretch up to the next switch is Unassigned, none of it idle.
        assert_eq!(share(f, 0, OwnerKind::Idle, 0), 0);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 200_000_000);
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

    const MS: u64 = 1_000_000;

    /// Review phase 1, finding 3: an ISR nested in a DPC completes (and is delivered) first.
    #[test]
    fn nested_isr_inside_dpc_keeps_both_intervals_off_the_application() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.interval(0, 100 * MS, 110 * MS, INTERRUPT);
        a.interval(0, 50 * MS, 150 * MS, DPC);
        a.switch(0, P, 10, 10, p1);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 150 * MS);
        assert_eq!(share(f, 0, OwnerKind::Interrupt, 0), 10 * MS);
        assert_eq!(share(f, 0, OwnerKind::Dpc, 0), 90 * MS);
        assert_eq!(a.counters.late_events, 0);
    }

    /// Finding 3, across a frame boundary: the nested ISR's end passes the boundary, but the
    /// enclosing DPC that started before it has not been delivered yet — the frame must wait.
    #[test]
    fn nested_intervals_crossing_a_frame_boundary() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.interval(0, 240 * MS, 260 * MS, INTERRUPT);
        assert!(
            a.take_ready().is_empty(),
            "only an interval event passed the boundary: an enclosing DPC may still arrive"
        );
        a.interval(0, 200 * MS, 300 * MS, DPC);
        a.switch(0, 2 * P, 10, 10, p1);
        let frames = a.take_ready();
        assert_eq!(frames.len(), 2);
        for f in &frames {
            check_frame(f, 1).unwrap();
        }
        assert_eq!(share(&frames[0], 0, OwnerKind::Application, 1), 200 * MS);
        assert_eq!(share(&frames[0], 0, OwnerKind::Dpc, 0), 40 * MS);
        assert_eq!(share(&frames[0], 0, OwnerKind::Interrupt, 0), 10 * MS);
        assert_eq!(share(&frames[1], 0, OwnerKind::Interrupt, 0), 10 * MS);
        assert_eq!(share(&frames[1], 0, OwnerKind::Dpc, 0), 40 * MS);
        assert_eq!(share(&frames[1], 0, OwnerKind::Application, 1), 200 * MS);
        assert_eq!(a.counters.late_events, 0);
    }

    /// Two ISRs nested in one DPC, and two DPCs back to back: union semantics, nothing double counted.
    #[test]
    fn several_nested_intervals_are_claimed_once() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        a.interval(0, 20 * MS, 22 * MS, INTERRUPT);
        a.interval(0, 30 * MS, 31 * MS, INTERRUPT);
        a.interval(0, 10 * MS, 40 * MS, DPC);
        a.interval(0, 40 * MS, 45 * MS, DPC);
        a.switch(0, P, 10, 10, p1);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Interrupt, 0), 3 * MS);
        assert_eq!(share(f, 0, OwnerKind::Dpc, 0), 32 * MS);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), P - 35 * MS);
    }

    /// Round 2, finding 11 (executed sequence): 65 one-microsecond ISRs, then their enclosing DPC.
    /// A bounded overlay list must not forget an inner interval and let the DPC claim it again.
    #[test]
    fn sixty_five_nested_isrs_are_not_double_counted() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        for i in 0..65u64 {
            a.interval(0, 1_000_000 + i * 2_000, 1_001_000 + i * 2_000, INTERRUPT);
        }
        a.interval(0, 1_000_000, 1_200_000, DPC);
        a.switch(0, P, 10, 10, p1);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 249_800_000);
        assert_eq!(share(f, 0, OwnerKind::Interrupt, 0), 65_000);
        assert_eq!(share(f, 0, OwnerKind::Dpc, 0), 135_000);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 0);
        assert_eq!(a.counters.late_events, 0);
        assert_eq!(a.counters.overlay_overflows, 0);
    }

    /// Finding 11 across a frame boundary: 65 ISRs inside a DPC that straddles 250 ms.
    #[test]
    fn sixty_five_nested_isrs_across_a_frame_boundary() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        let d0 = P - 100_000; // DPC [249.9 ms, 250.1 ms)
        for i in 0..65u64 {
            a.interval(
                0,
                d0 + 20_000 + i * 2_500,
                d0 + 21_000 + i * 2_500,
                INTERRUPT,
            );
        }
        assert!(
            a.take_ready().is_empty(),
            "only interval events passed the boundary"
        );
        a.interval(0, d0, d0 + 200_000, DPC);
        a.switch(0, 2 * P, 10, 10, p1);
        let frames = a.take_ready();
        assert_eq!(frames.len(), 2);
        for f in &frames {
            check_frame(f, 1).unwrap();
        }
        // ISRs i = 0..=31 end before 250 ms (d0 + 21 000 + 31·2 500 = P − 1 500); i = 32 starts at
        // P + 0 and the rest follow: 32 µs of ISR in frame 0, 33 µs in frame 1.
        let isr: Vec<u64> = frames
            .iter()
            .map(|f| share(f, 0, OwnerKind::Interrupt, 0))
            .collect();
        let dpc: Vec<u64> = frames
            .iter()
            .map(|f| share(f, 0, OwnerKind::Dpc, 0))
            .collect();
        assert_eq!(isr, [32_000, 33_000]);
        assert_eq!(dpc, [100_000 - 32_000, 100_000 - 33_000]);
        assert_eq!(share(&frames[0], 0, OwnerKind::Application, 1), P - 100_000);
        assert_eq!(share(&frames[1], 0, OwnerKind::Application, 1), P - 100_000);
        assert_eq!(a.counters.late_events + a.counters.overlay_overflows, 0);
    }

    /// Beyond the hard per-CPU bound the uncertain gap between the coalesced inner intervals is
    /// made Unassigned and counted — never claimed twice, never silently given to the DPC.
    #[test]
    fn overlay_overflow_is_explicit_and_never_double_counts() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        let n = MAX_OVERLAYS as u64 + 100;
        let d0 = 1_000_000;
        for i in 0..n {
            a.interval(0, d0 + 1_000 + i * 2_000, d0 + 2_000 + i * 2_000, INTERRUPT);
        }
        let d1 = d0 + 1_000 + n * 2_000;
        a.interval(0, d0, d1, DPC);
        a.switch(0, P, 10, 10, p1);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        let (isr, dpc, un) = (
            share(f, 0, OwnerKind::Interrupt, 0),
            share(f, 0, OwnerKind::Dpc, 0),
            share(f, 0, OwnerKind::Unassigned, 0),
        );
        assert_eq!(isr, n * 1_000, "every ISR charged exactly once");
        assert_eq!(isr + dpc + un, d1 - d0, "the DPC's span, nothing more");
        assert!(un > 0 && a.counters.overlay_overflows > 0);
        assert_eq!(share(f, 0, OwnerKind::Application, 1), P - (d1 - d0));
    }

    /// Overlays are dropped once a non-interval event proves no enclosing interval can still come,
    /// so a long thread segment with many separate ISRs keeps the list tiny (no overflow).
    #[test]
    fn overlays_are_pruned_once_settled() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, p1);
        for i in 0..10_000u64 {
            let t = 1_000 + i * 20_000;
            a.interval(0, t, t + 1_000, INTERRUPT);
            a.observe(0, t + 10_000); // e.g. a thread event in thread context
            assert!(a.overlays[0].len() <= 1);
        }
        a.switch(0, 5 * P, 10, 10, p1);
        let frames = a.take_ready();
        let isr: u64 = frames
            .iter()
            .map(|f| share(f, 0, OwnerKind::Interrupt, 0))
            .sum();
        assert_eq!(isr, 10_000 * 1_000);
        assert_eq!(a.counters.overlay_overflows, 0);
    }

    /// Review phase 1, finding 4 (executed sequence): a non-switch event after a missed switch does
    /// not prove the old thread kept running, so the uncertain time is Unassigned, never A's.
    #[test]
    fn loss_does_not_extend_the_old_owner_to_an_unrelated_event() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let pa = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, pa);
        // switch A → B at 50 ms is lost
        a.observe(0, 100 * MS);
        a.lost(1);
        a.switch(0, 200 * MS, 20, 0, IDLE);
        a.observe(0, P);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 0);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 200 * MS);
        assert_eq!(share(f, 0, OwnerKind::Idle, 0), 50 * MS);
    }

    /// Finding 4: thread time already accounted into a still-open frame (here by a DPC) is uncertain
    /// once a loss is reported and becomes Unassigned; the DPC interval itself stays verified.
    #[test]
    fn loss_unassigns_thread_time_already_accounted_into_open_frames() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let pa = app(&mut a, 1);
        a.switch(0, 0, u32::MAX, 10, pa);
        a.interval(0, 100 * MS, 101 * MS, DPC);
        a.lost(1);
        a.switch(0, 200 * MS, 20, 0, IDLE);
        a.observe(0, P);
        let f = &a.take_ready()[0];
        check_frame(f, 1).unwrap();
        assert_eq!(share(f, 0, OwnerKind::Application, 1), 0);
        assert_eq!(share(f, 0, OwnerKind::Dpc, 0), MS);
        assert_eq!(share(f, 0, OwnerKind::Unassigned, 0), 199 * MS);
        assert_eq!(share(f, 0, OwnerKind::Idle, 0), 50 * MS);
    }

    /// Interleaved per-CPU streams with DPCs, nested ISRs and lone ISRs (delivered innermost first):
    /// the invariant holds, nothing is late, and the ISR/DPC totals equal exactly what was generated.
    #[test]
    fn fuzz_nested_intervals_keep_exact_totals() {
        let mut seed: u64 = 0x0bad_cafe_dead_beef;
        let mut next = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            seed >> 33
        };
        #[derive(Clone, Copy)]
        enum Ev {
            Sw(u64, u32, u32),
            Iv(u64, u64, u32),
        }
        let cpus = 6usize;
        let mut a = Accountant::new(cpus, P, 350 * MS);
        let owners: Vec<u32> = (1..10).map(|p| app(&mut a, p)).collect();
        let (mut isr_total, mut dpc_total) = (0u64, 0u64);
        let mut streams: Vec<Vec<Ev>> = vec![Vec::new(); cpus];
        for stream in streams.iter_mut() {
            let mut t = 1_000u64;
            let mut tid = 0u32;
            stream.push(Ev::Sw(t, 0, 0)); // common origin: no generated interval precedes it
            for _ in 0..1500 {
                t += 1 + next() % 2_000_000;
                let new_tid = (next() % 10) as u32;
                stream.push(Ev::Sw(t, tid, new_tid));
                tid = new_tid;
                match next() % 4 {
                    0 => {
                        // DPC with 0–80 nested ISRs (round 2, finding 11: more than the old
                        // 64-entry overlay bound), possibly straddling a frame boundary.
                        let d0 = t + 1 + next() % 500_000;
                        let mut at = d0;
                        let mut nested = 0;
                        for _ in 0..next() % 81 {
                            let i0 = at + 1 + next() % 5_000;
                            let i1 = i0 + 1 + next() % 2_000;
                            stream.push(Ev::Iv(i0, i1, INTERRUPT));
                            isr_total += i1 - i0;
                            nested += i1 - i0;
                            at = i1;
                        }
                        let d1 = at + 1 + next() % 100_000;
                        stream.push(Ev::Iv(d0, d1, DPC));
                        dpc_total += (d1 - d0) - nested;
                        t = d1;
                    }
                    1 => {
                        let i0 = t + 1 + next() % 500_000;
                        let i1 = i0 + 1 + next() % 20_000;
                        stream.push(Ev::Iv(i0, i1, INTERRUPT));
                        isr_total += i1 - i0;
                        t = i1;
                    }
                    _ => {}
                }
            }
            // A final switch past every interval so all of them land in frames that close.
            t += 1;
            stream.push(Ev::Sw(t, tid, 0));
        }
        let end_of = |e: &Ev| match *e {
            Ev::Sw(t, ..) => t,
            Ev::Iv(_, e, _) => e,
        };
        let horizon = streams
            .iter()
            .map(|s| end_of(s.last().unwrap()))
            .max()
            .unwrap();
        let mut pos = vec![0usize; cpus];
        let mut frames = Vec::new();
        loop {
            let heads: Vec<(usize, u64)> = (0..cpus)
                .filter(|&c| pos[c] < streams[c].len())
                .map(|c| (c, end_of(&streams[c][pos[c]])))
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
            for _ in 0..1 + (next() % 30) as usize {
                let Some(&e) = streams[c].get(pos[c]) else {
                    break;
                };
                pos[c] += 1;
                match e {
                    Ev::Sw(t, old, new) => {
                        let o = if new == 0 {
                            IDLE
                        } else {
                            owners[new as usize - 1]
                        };
                        a.switch(c as u32, t, old, new, o);
                    }
                    Ev::Iv(s0, e0, o) => a.interval(c as u32, s0, e0, o),
                }
            }
            frames.extend(a.take_ready());
        }
        for c in 0..cpus {
            a.observe(c as u32, horizon + 2 * P);
        }
        frames.extend(a.take_ready());
        let (mut isr, mut dpc) = (0u64, 0u64);
        for f in &frames {
            check_frame(f, cpus).unwrap();
            for cpu in &f.cpus {
                for sh in &cpu.shares {
                    match f.owners[sh.owner as usize].kind {
                        OwnerKind::Interrupt => isr += sh.ns,
                        OwnerKind::Dpc => dpc += sh.ns,
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(a.counters.late_events, 0);
        assert_eq!(a.counters.discontinuities, 0);
        assert_eq!(isr, isr_total);
        assert_eq!(dpc, dpc_total);
    }

    /// Finding 10, accountant half: an owner is reclaimed only once nothing open references it, its
    /// id is then reused for a new identity, and an already-built frame keeps its own copy.
    #[test]
    fn owner_ids_are_reclaimed_only_when_unreferenced() {
        let mut a = Accountant::new(1, P, 350 * MS);
        let p1 = app(&mut a, 1);
        let p2 = app(&mut a, 2);
        assert_eq!(a.collect_owners([]), 2, "never used: both reclaimable");
        let p1 = {
            let id = app(&mut a, 1);
            assert!(id == p1 || id == p2, "a reclaimed id is reused");
            id
        };
        a.switch(0, 0, u32::MAX, 10, p1);
        assert_eq!(a.collect_owners([]), 0, "running");
        a.switch(0, 100 * MS, 10, 0, IDLE);
        assert_eq!(a.collect_owners([]), 0, "still in the open frame");
        a.switch(0, P, 0, 0, IDLE);
        let closed = a.take_ready();
        assert_eq!(a.collect_owners([]), 1);
        assert_eq!(a.retained_owners(), 4);
        let p9 = app(&mut a, 9);
        assert_eq!(p9, p1, "the freed id now names p9");
        a.switch(0, P + 10 * MS, 0, 90, p9);
        a.switch(0, 2 * P, 90, 0, IDLE);
        let next = a.take_ready();
        assert_eq!(share(&closed[0], 0, OwnerKind::Application, 1), 100 * MS);
        assert_eq!(share(&next[0], 0, OwnerKind::Application, 9), 240 * MS);
        assert_eq!(share(&next[0], 0, OwnerKind::Application, 1), 0);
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

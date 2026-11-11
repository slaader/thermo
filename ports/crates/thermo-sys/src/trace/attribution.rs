//! OS-neutral half of the scheduler-trace consumer: decoded kernel events → thread/process identity →
//! [`Accountant`]. The ETW back end (`crate::windows::trace`) only decodes `EVENT_RECORD`s into
//! [`Event`]s and supplies a [`Kernel`] for live lookups, so identity handling is unit-tested on
//! every OS with a fake kernel.
//!
//! Identity rules:
//! * a thread maps to a process by PID; a process maps to an owner `(pid, birth)`, where birth is
//!   the kernel's creation time — so a reused PID is a different owner;
//! * the caches are seeded from one snapshot before the session starts and kept current from
//!   thread/process start/end events; a thread or process the caches do not know is asked of the
//!   live kernel (its start event may still sit in another CPU's undelivered buffer);
//! * **a loss invalidates the caches** (review phase 1, finding 4): lost thread end/start events
//!   during TID or PID reuse would otherwise keep resolving a new thread through the old cached
//!   identity indefinitely. After a loss every identity is re-verified from the live kernel on
//!   first use;
//! * ended processes are retired (after a short grace for switches still in other CPUs' buffers)
//!   and owners nobody references are reclaimed (review phase 1, finding 10).

use super::accounting::{Accountant, DPC, IDLE, INTERRUPT, UNASSIGNED};
use crate::model::{OwnerKind, TraceFrame, TraceOwner};
use std::collections::{HashMap, HashSet, VecDeque};

/// A decoded kernel trace event. `cpu` is the dense logical CPU index, timestamps are ns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Switch {
        cpu: u32,
        ts: u64,
        old_tid: u32,
        new_tid: u32,
    },
    ThreadStart {
        cpu: u32,
        ts: u64,
        pid: u32,
        tid: u32,
    },
    ThreadEnd {
        cpu: u32,
        ts: u64,
        tid: u32,
    },
    /// `rundown`: a DCStart (process alive at session start) rather than a real start.
    ProcessStart {
        cpu: u32,
        ts: u64,
        pid: u32,
        image: String,
        rundown: bool,
    },
    ProcessEnd {
        cpu: u32,
        ts: u64,
        pid: u32,
    },
    /// A DPC or ISR that ran on `cpu` over `[start, end)` (reported at its end).
    Interval {
        cpu: u32,
        start: u64,
        end: u64,
        isr: bool,
    },
    /// A real-time lost-event/buffer notification.
    Lost,
    /// Any other event logged on `cpu` (advances that CPU's stream).
    Other {
        cpu: u32,
        ts: u64,
    },
}

/// Live kernel lookups (Windows: `OpenThread`/`GetProcessIdOfThread`, `GetProcessTimes`,
/// `QueryFullProcessImageNameW`).
pub trait Kernel {
    /// Process of a live thread, `None` if the thread no longer exists.
    fn thread_pid(&mut self, tid: u32) -> Option<u32>;
    /// Birth (creation time, Unix µs) of a live process, `None` if it no longer exists.
    fn process_birth(&mut self, pid: u32) -> Option<u64>;
    /// Image name of a live process with exactly this birth (PID-reuse guarded).
    fn process_name(&mut self, pid: u32, birth: u64) -> Option<String>;
}

/// One process of the pre-start snapshot.
#[derive(Debug, Clone)]
pub struct SeedProcess {
    pub pid: u32,
    pub birth: u64,
    pub name: String,
    pub threads: Vec<u32>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AttributionStats {
    pub resolves: u64,
    pub resolve_failures: u64,
    /// Identity-cache invalidations after a loss.
    pub cache_resets: u64,
    pub processes_retired: u64,
    pub owners_reclaimed: u64,
}

/// How long (trace time) an ended process's owner stays resolvable for switches of its last
/// threads that are still in other CPUs' buffers. Above the frame slack (350 ms by default), which
/// already bounds how far behind another CPU's delivered events can be.
const ENDED_GRACE_NS: u64 = 500_000_000;
/// Bound on remembered unresolvable thread ids (each costs one failed OpenThread when forgotten).
const MAX_UNRESOLVABLE: usize = 16_384;

pub struct Attributor {
    pub acct: Accountant,
    threads: HashMap<u32, u32>,
    procs: HashMap<u32, u32>,
    ended: VecDeque<(u64, u32, u32)>,
    unresolvable: HashSet<u32>,
    system_owner: u32,
    dpc_isr: bool,
    lost_seen: u64,
    pub stats: AttributionStats,
}

impl Attributor {
    pub fn new(mut acct: Accountant, seed: &[SeedProcess], dpc_isr: bool) -> Self {
        let mut threads = HashMap::new();
        let mut procs = HashMap::new();
        let mut system_owner = None;
        for p in seed {
            if p.pid == 0 {
                continue;
            }
            for &t in &p.threads {
                threads.insert(t, p.pid);
            }
            let kind = if p.pid == 4 {
                OwnerKind::System
            } else {
                OwnerKind::Application
            };
            let name = if p.pid == 4 {
                "System".to_string()
            } else {
                p.name.clone()
            };
            let owner = acct.intern(TraceOwner {
                kind,
                pid: p.pid,
                birth: p.birth,
                name,
            });
            if p.pid == 4 {
                system_owner = Some(owner);
            } else {
                procs.insert(p.pid, owner);
            }
        }
        let system_owner = system_owner.unwrap_or_else(|| {
            acct.intern(TraceOwner {
                kind: OwnerKind::System,
                pid: 4,
                birth: 0,
                name: "System".into(),
            })
        });
        Attributor {
            acct,
            threads,
            procs,
            ended: VecDeque::new(),
            unresolvable: HashSet::new(),
            system_owner,
            dpc_isr,
            lost_seen: 0,
            stats: AttributionStats::default(),
        }
    }

    fn app_owner(&mut self, pid: u32, birth: u64, name: String) -> u32 {
        self.acct.intern(TraceOwner {
            kind: OwnerKind::Application,
            pid,
            birth,
            name,
        })
    }

    fn owner_for_pid(&mut self, pid: u32, k: &mut dyn Kernel) -> u32 {
        match pid {
            0 => return IDLE,
            4 => return self.system_owner,
            _ => {}
        }
        if let Some(&o) = self.procs.get(&pid) {
            return o;
        }
        if let Some(&(_, _, o)) = self.ended.iter().rev().find(|e| e.1 == pid) {
            return o;
        }
        // A process we have not seen (started between snapshot and session, events reordered, or
        // the caches were invalidated by a loss): verified identity from the live kernel.
        let birth = k.process_birth(pid).unwrap_or(0);
        let name = (birth != 0)
            .then(|| k.process_name(pid, birth))
            .flatten()
            .unwrap_or_else(|| format!("pid {pid}"));
        let owner = self.app_owner(pid, birth, name);
        self.procs.insert(pid, owner);
        owner
    }

    fn owner_for_tid(&mut self, tid: u32, k: &mut dyn Kernel) -> u32 {
        if tid == 0 {
            return IDLE;
        }
        if let Some(&pid) = self.threads.get(&tid) {
            return self.owner_for_pid(pid, k);
        }
        if !self.unresolvable.contains(&tid) {
            // The thread-start event may sit in another CPU's not-yet-delivered buffer: ask the kernel.
            self.stats.resolves += 1;
            if let Some(pid) = k.thread_pid(tid).filter(|&p| p != 0) {
                self.threads.insert(tid, pid);
                return self.owner_for_pid(pid, k);
            }
            self.stats.resolve_failures += 1;
            if self.unresolvable.len() >= MAX_UNRESOLVABLE {
                self.unresolvable.clear();
            }
            self.unresolvable.insert(tid);
        }
        self.acct.note_unknown_thread();
        UNASSIGNED
    }

    /// A loss of unknown position: accounting discontinuity plus identity-cache invalidation.
    fn on_lost(&mut self, count: u64) {
        self.acct.lost(count);
        self.threads.clear();
        self.procs.clear();
        self.ended.clear();
        self.unresolvable.clear();
        self.stats.cache_resets += 1;
    }

    /// The session's cumulative lost counters (events lost + real-time buffers lost) as last
    /// queried; an increase is a loss.
    pub fn session_lost(&mut self, total: u64) {
        if total > self.lost_seen {
            let n = total - self.lost_seen;
            self.lost_seen = total;
            self.on_lost(n);
        }
    }

    pub fn handle(&mut self, ev: Event, k: &mut dyn Kernel) {
        match ev {
            Event::Switch {
                cpu,
                ts,
                old_tid,
                new_tid,
            } => {
                let old = if self.acct.is_fresh(cpu) {
                    Some(self.owner_for_tid(old_tid, k))
                } else {
                    None
                };
                let owner = self.owner_for_tid(new_tid, k);
                self.acct.switch_from(cpu, ts, old_tid, old, new_tid, owner);
            }
            Event::ThreadStart { cpu, ts, pid, tid } => {
                self.threads.insert(tid, pid);
                self.unresolvable.remove(&tid);
                self.acct.observe(cpu, ts);
            }
            Event::ThreadEnd { cpu, ts, tid } => {
                self.threads.remove(&tid);
                self.unresolvable.remove(&tid);
                self.acct.observe(cpu, ts);
            }
            Event::ProcessStart {
                cpu,
                ts,
                pid,
                image,
                rundown,
            } => {
                let known = rundown && self.procs.contains_key(&pid);
                if !known && pid > 4 {
                    // A new process (or a PID reused): identity from the kernel's creation time.
                    let birth = k.process_birth(pid).unwrap_or(0);
                    let owner = self.app_owner(pid, birth, image);
                    self.procs.insert(pid, owner);
                }
                self.acct.observe(cpu, ts);
            }
            Event::ProcessEnd { cpu, ts, pid } => {
                if let Some(owner) = self.procs.remove(&pid) {
                    self.ended.push_back((ts, pid, owner));
                    self.stats.processes_retired += 1;
                }
                self.acct.observe(cpu, ts);
            }
            Event::Interval {
                cpu,
                start,
                end,
                isr,
            } => {
                if self.dpc_isr {
                    let owner = if isr { INTERRUPT } else { DPC };
                    self.acct.interval(cpu, start, end, owner);
                } else {
                    self.acct.observe(cpu, end);
                }
            }
            Event::Lost => self.on_lost(1),
            Event::Other { cpu, ts } => self.acct.observe(cpu, ts),
        }
    }

    /// Frames closed since the last call. Also retires ended processes past their grace and
    /// reclaims owners that nothing references any more.
    pub fn take_ready(&mut self) -> Vec<TraceFrame> {
        let frames = self.acct.take_ready();
        if !frames.is_empty() {
            let now = self.acct.watermark();
            while self
                .ended
                .front()
                .is_some_and(|e| e.0.saturating_add(ENDED_GRACE_NS) < now)
            {
                self.ended.pop_front();
            }
            let pinned = self
                .procs
                .values()
                .copied()
                .chain(self.ended.iter().map(|e| e.2))
                .chain(std::iter::once(self.system_owner))
                .collect::<Vec<_>>();
            self.stats.owners_reclaimed += self.acct.collect_owners(pinned) as u64;
        }
        frames
    }

    /// Live process records (tests and diagnostics).
    pub fn process_records(&self) -> usize {
        self.procs.len() + self.ended.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::check_frame;

    const P: u64 = 250_000_000;
    const MS: u64 = 1_000_000;

    #[derive(Default)]
    struct FakeKernel {
        threads: HashMap<u32, u32>,
        births: HashMap<u32, u64>,
        names: HashMap<u32, String>,
        thread_lookups: u64,
    }

    impl Kernel for FakeKernel {
        fn thread_pid(&mut self, tid: u32) -> Option<u32> {
            self.thread_lookups += 1;
            self.threads.get(&tid).copied()
        }
        fn process_birth(&mut self, pid: u32) -> Option<u64> {
            self.births.get(&pid).copied()
        }
        fn process_name(&mut self, pid: u32, birth: u64) -> Option<String> {
            (self.births.get(&pid) == Some(&birth))
                .then(|| self.names.get(&pid).cloned())
                .flatten()
        }
    }

    fn seed(pid: u32, birth: u64, name: &str, threads: &[u32]) -> SeedProcess {
        SeedProcess {
            pid,
            birth,
            name: name.into(),
            threads: threads.to_vec(),
        }
    }

    fn owner_ns(frames: &[TraceFrame], pid: u32, birth: u64) -> u64 {
        frames
            .iter()
            .flat_map(|f| {
                f.cpus.iter().flat_map(move |c| {
                    c.shares.iter().filter_map(move |s| {
                        let o = &f.owners[s.owner as usize];
                        (o.pid == pid && o.birth == birth && o.kind == OwnerKind::Application)
                            .then_some(s.ns)
                    })
                })
            })
            .sum()
    }

    fn kind_ns(frames: &[TraceFrame], kind: OwnerKind) -> u64 {
        frames
            .iter()
            .flat_map(|f| {
                f.cpus.iter().flat_map(move |c| {
                    c.shares
                        .iter()
                        .filter(move |s| f.owners[s.owner as usize].kind == kind)
                        .map(|s| s.ns)
                })
            })
            .sum()
    }

    fn sw(cpu: u32, ts: u64, old_tid: u32, new_tid: u32) -> Event {
        Event::Switch {
            cpu,
            ts,
            old_tid,
            new_tid,
        }
    }

    /// Review phase 1, finding 4 (consumer half): TID 100 belonged to A; its end and B's start are
    /// lost and the TID is reused for B. Uncertain time is Unassigned and everything after the loss
    /// resolves through B's verified birth — for both loss signals.
    fn tid_reuse_after_loss(signal: impl Fn(&mut Attributor)) {
        let mut k = FakeKernel::default();
        k.threads.insert(100, 20); // the live kernel now: TID 100 is B's (pid 20)
        k.births.insert(20, 2_000);
        k.names.insert(20, "b.exe".into());
        let acct = Accountant::new(1, P, 350 * MS);
        let mut at = Attributor::new(acct, &[seed(10, 1_000, "a.exe", &[100])], false);
        at.handle(sw(0, 0, u32::MAX, 100), &mut k); // A runs
        at.handle(sw(0, 50 * MS, 100, 0), &mut k);
        // lost: ThreadEnd(100 of A), ProcessEnd(A), ProcessStart(B, pid 20), ThreadStart(100 of B)
        at.handle(
            Event::Other {
                cpu: 0,
                ts: 60 * MS,
            },
            &mut k,
        );
        signal(&mut at);
        at.handle(sw(0, 100 * MS, 0, 100), &mut k); // B's thread 100
        at.handle(sw(0, 200 * MS, 100, 0), &mut k);
        at.handle(sw(0, 3 * P, 0, 0), &mut k);
        let frames = at.take_ready();
        assert!(frames.len() >= 3);
        for f in &frames {
            check_frame(f, 1).unwrap();
        }
        assert_eq!(
            owner_ns(&frames, 10, 1_000),
            0,
            "A's time in the open frame is uncertain"
        );
        assert_eq!(owner_ns(&frames, 20, 2_000), 100 * MS, "B, with B's birth");
        assert_eq!(kind_ns(&frames, OwnerKind::Unassigned), 100 * MS);
        assert_eq!(at.stats.cache_resets, 1);
    }

    #[test]
    fn rt_loss_notification_invalidates_identity_caches() {
        tid_reuse_after_loss(|at| {
            let mut k = FakeKernel::default();
            at.handle(Event::Lost, &mut k)
        });
    }

    #[test]
    fn session_loss_counter_increase_invalidates_identity_caches() {
        tid_reuse_after_loss(|at| {
            at.session_lost(0); // no increase: nothing happens
            assert_eq!(at.stats.cache_resets, 0);
            at.session_lost(3);
            at.session_lost(3); // same total again: not a new loss
        });
    }

    /// Review phase 1, finding 10: tens of thousands of short-lived processes over many frames with a
    /// small fixed live population; retained owners return to a fixed bound and survivors keep their
    /// identity.
    #[test]
    fn process_churn_keeps_owner_metadata_bounded() {
        let mut k = FakeKernel::default();
        let acct = Accountant::new(2, P, 350 * MS);
        let live: Vec<SeedProcess> = (0..8)
            .map(|i| {
                seed(
                    1000 + i,
                    50_000 + i as u64,
                    &format!("live{i}"),
                    &[5000 + i],
                )
            })
            .collect();
        let mut at = Attributor::new(acct, &live, false);
        let mut ts = 0u64;
        let mut frames = Vec::new();
        let mut peak_after_gc = 0usize;
        let mut tid_running = [u32::MAX, u32::MAX];
        for n in 0..30_000u32 {
            // A unique process (PIDs reused every 500 with a new birth) runs briefly and exits.
            let pid = 10_000 + (n % 500) * 4;
            let birth = 1_000_000 + n as u64;
            let tid = 200_000 + n;
            k.births.insert(pid, birth);
            let cpu = n % 2;
            ts += MS; // 1 000 processes/s → 30 000 processes ≈ 120 frames
            at.handle(
                Event::ProcessStart {
                    cpu,
                    ts,
                    pid,
                    image: format!("tmp{n}.exe"),
                    rundown: false,
                },
                &mut k,
            );
            at.handle(Event::ThreadStart { cpu, ts, pid, tid }, &mut k);
            at.handle(sw(cpu, ts + 1, tid_running[cpu as usize], tid), &mut k);
            let live_tid = 5000 + (n % 8);
            at.handle(sw(cpu, ts + 50_000, tid, live_tid), &mut k);
            tid_running[cpu as usize] = live_tid;
            at.handle(
                Event::ThreadEnd {
                    cpu,
                    ts: ts + 60_000,
                    tid,
                },
                &mut k,
            );
            at.handle(
                Event::ProcessEnd {
                    cpu,
                    ts: ts + 60_000,
                    pid,
                },
                &mut k,
            );
            let got = at.take_ready();
            if !got.is_empty() {
                peak_after_gc = peak_after_gc.max(at.acct.retained_owners());
            }
            frames.extend(got);
        }
        // Run on with only the live population for longer than the ended-process grace.
        for i in 0..40u64 {
            let t = ts + 1 + i * 100 * MS;
            for cpu in 0..2u32 {
                let tid = 5000 + ((i as u32 + cpu) % 8);
                at.handle(sw(cpu, t, tid_running[cpu as usize], tid), &mut k);
                tid_running[cpu as usize] = tid;
            }
            frames.extend(at.take_ready());
        }
        assert!(frames.len() > 20);
        for f in &frames {
            check_frame(f, 2).unwrap();
        }
        // 4 specials + System + 8 live processes.
        assert_eq!(at.acct.retained_owners(), 4 + 1 + 8);
        assert_eq!(at.process_records(), 8);
        // While churning, retention is bounded by what one grace window of ends (500) plus the
        // open frames can hold, not by the 30 000 identities seen.
        assert!(peak_after_gc < 1_500, "peak retained {peak_after_gc}");
        assert!(at.stats.owners_reclaimed >= 29_000);
        // The survivors keep their own (pid, birth) and accumulate their time correctly.
        let before = frames.len();
        for i in 0..8u64 {
            let t = ts + 1 + (40 + i) * 100 * MS;
            at.handle(sw(0, t, tid_running[0], 5003), &mut k);
            tid_running[0] = 5003;
            at.handle(sw(1, t, tid_running[1], 5004), &mut k);
            tid_running[1] = 5004;
            frames.extend(at.take_ready());
        }
        let tail = &frames[before..];
        assert!(!tail.is_empty());
        for f in tail {
            for o in &f.owners {
                if o.kind == OwnerKind::Application {
                    assert!((1000..1008).contains(&o.pid), "{o:?}");
                    assert_eq!(o.birth, 50_000 + (o.pid - 1000) as u64);
                    assert_eq!(o.name, format!("live{}", o.pid - 1000));
                }
            }
        }
        assert!(owner_ns(tail, 1003, 50_003) > 0 && owner_ns(tail, 1004, 50_004) > 0);
    }

    /// A switch of an ended process's last thread that is delivered after the ProcessEnd (from
    /// another CPU's buffer) still resolves to the right owner during the grace period.
    #[test]
    fn ended_process_stays_resolvable_for_reordered_switches() {
        let mut k = FakeKernel::default();
        let acct = Accountant::new(2, P, 350 * MS);
        let mut at = Attributor::new(acct, &[seed(10, 1_000, "a.exe", &[100, 101])], false);
        at.handle(sw(0, 0, 0, 0), &mut k);
        at.handle(sw(1, 0, 0, 0), &mut k);
        at.handle(
            Event::ProcessEnd {
                cpu: 0,
                ts: 10 * MS,
                pid: 10,
            },
            &mut k,
        );
        at.handle(sw(1, 5 * MS, 0, 101), &mut k); // CPU1's older buffer
        at.handle(sw(1, 8 * MS, 101, 0), &mut k);
        at.handle(sw(0, P, 0, 0), &mut k);
        at.handle(sw(1, P, 0, 0), &mut k);
        let frames = at.take_ready();
        check_frame(&frames[0], 2).unwrap();
        assert_eq!(owner_ns(&frames, 10, 1_000), 3 * MS);
        assert_eq!(k.thread_lookups, 0);
    }
}

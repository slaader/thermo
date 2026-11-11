//! thermo-probe — prints what the Windows collectors see, as JSON.
//!
//! ```text
//! thermo-probe                      one document: topology, source diagnostics, one sample (after a 1 s baseline)
//! thermo-probe --watch [--hz 4] [--count N]     one compact JSON sample per line
//! thermo-probe --bench SECONDS [--hz 4] [--no-processes] [--processes-ms 1000] [--no-serialize]
//!                                   pacing jitter, per-part cost, collector CPU and memory
//! thermo-probe --trace SECONDS [--dpc] [--watch-pid PID] [--frames] [--flush-ms 250] [--slack-ms 750]
//!                                   ETW scheduler attribution summary (needs an elevated console)
//! ```

#[cfg(not(windows))]
fn main() {
    eprintln!("thermo-probe: the collectors are implemented for Windows only in phase 1");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    if let Err(e) = win::main() {
        eprintln!("thermo-probe: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod win {
    use serde_json::{json, Value};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use thermo_sys::model::*;
    use thermo_sys::pacing::{distribution, Pacer};
    use thermo_sys::windows::nt::NtReader;
    use thermo_sys::windows::trace::{install_cleanup, SchedulerTrace, TraceConfig};
    use thermo_sys::windows::util::self_usage;
    use thermo_sys::windows::WindowsCollector;

    static STOP: AtomicBool = AtomicBool::new(false);

    struct Args(Vec<String>);
    impl Args {
        fn flag(&self, f: &str) -> bool {
            self.0.iter().any(|a| a == f)
        }
        fn value<T: std::str::FromStr>(&self, f: &str) -> Option<T> {
            self.0
                .iter()
                .position(|a| a == f)
                .and_then(|i| self.0.get(i + 1))
                .and_then(|v| v.parse().ok())
        }
    }

    pub fn main() -> Result<(), String> {
        let args = Args(std::env::args().skip(1).collect());
        install_cleanup(&STOP);
        if let Some(seconds) = args.value::<f64>("--trace") {
            return trace(&args, seconds);
        }
        if let Some(seconds) = args.value::<f64>("--bench") {
            return bench(&args, seconds);
        }
        let mut c = WindowsCollector::new()?;
        if args.flag("--watch") {
            let hz = args.value::<f64>("--hz").unwrap_or(4.0);
            let count = args.value::<u64>("--count").unwrap_or(u64::MAX);
            let mut pacer = Pacer::new(hz);
            let mut n = 0;
            while n < count && !STOP.load(Ordering::SeqCst) {
                pacer.wait();
                let s = c.sample();
                println!("{}", serde_json::to_string(&s).map_err(|e| e.to_string())?);
                n += 1;
            }
            eprintln!("{}", serde_json::to_string(&pacer.report()).unwrap());
            return Ok(());
        }
        let _baseline = c.sample();
        std::thread::sleep(Duration::from_secs(1));
        let s = c.sample();
        let doc = json!({
            "topology": c.topology(),
            "diagnostics": c.diagnostics(),
            "sample": s,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap());
        Ok(())
    }

    fn bench(args: &Args, seconds: f64) -> Result<(), String> {
        let hz = args.value::<f64>("--hz").unwrap_or(4.0);
        let serialize = !args.flag("--no-serialize");
        let t0 = Instant::now();
        let mut c = WindowsCollector::new()?;
        let init_ms = t0.elapsed().as_secs_f64() * 1e3;
        c.set_options(SampleOptions {
            processes: !args.flag("--no-processes"),
            processes_every_ms: args
                .value("--processes-ms")
                .unwrap_or(SampleOptions::default().processes_every_ms),
            ..Default::default()
        });
        let _ = c.sample();
        std::thread::sleep(Duration::from_millis(300));
        let u0 = self_usage();
        let w0 = Instant::now();
        let mut pacer = Pacer::new(hz);
        let mut parts: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        let mut sample_us = Vec::new();
        let mut bytes = Vec::new();
        let mut processes = 0usize;
        while w0.elapsed().as_secs_f64() < seconds && !STOP.load(Ordering::SeqCst) {
            pacer.wait();
            let t = Instant::now();
            let s = c.sample();
            if serialize {
                bytes.push(serde_json::to_vec(&s).map(|v| v.len()).unwrap_or(0) as f64);
            }
            sample_us.push(t.elapsed().as_secs_f64() * 1e6);
            for (k, v) in &s.timing_us {
                parts.entry(k.clone()).or_default().push(*v);
            }
            if let Avail::Ok(p) = &s.processes {
                processes = p.len();
            }
        }
        let wall = w0.elapsed().as_secs_f64();
        let u1 = self_usage();
        let cpu_ms = u1.best_cpu_ns().saturating_sub(u0.best_cpu_ns()) as f64 / 1e6;
        let tick_cpu_ms = u1.cpu_ns.saturating_sub(u0.cpu_ns) as f64 / 1e6;
        let doc = json!({
            "hz": hz,
            "seconds": wall,
            "init_ms": init_ms,
            "init_parts_ms": c.init_ms,
            "pacing": pacer.report(),
            "sample_wall_us": distribution(&sample_us),
            "parts_us": parts.iter().map(|(k, v)| (k.clone(), distribution(v))).collect::<BTreeMap<_, _>>(),
            "json_bytes": distribution(&bytes),
            "processes": processes,
            "self_cpu_ms": cpu_ms,
            "self_cpu_tick_based_ms": tick_cpu_ms,
            "tsc_hz": thermo_sys::windows::util::tsc_hz(),
            "self_cpu_percent_one_core": cpu_ms / 1e3 / wall * 100.0,
            "self_cpu_percent_machine": cpu_ms / 1e3 / wall * 100.0 / c.topology().logical_cpus as f64,
            "working_set_bytes": u1.working_set,
            "private_bytes": u1.private_bytes,
            "peak_working_set_bytes": u1.peak_working_set,
        });
        println!("{}", serde_json::to_string_pretty(&doc).unwrap());
        Ok(())
    }

    fn trace(args: &Args, seconds: f64) -> Result<(), String> {
        let topo = thermo_sys::windows::topology::read_topology()?;
        let ncpu = topo.logical_cpus as usize;
        let config = TraceConfig {
            dpc_isr: args.flag("--dpc"),
            flush_ms: args
                .value("--flush-ms")
                .unwrap_or(TraceConfig::default().flush_ms),
            slack_ms: args
                .value("--slack-ms")
                .unwrap_or(TraceConfig::default().slack_ms),
            kick: !args.flag("--no-kick"),
            // Its own session (and GUID), so a probe can run while the collector traces.
            session_name: args
                .value("--session")
                .unwrap_or_else(|| "Thermo Probe Trace".to_string()),
            ..Default::default()
        };
        let dump = args.flag("--frames");
        let watch_pid: Option<u32> = args.value("--watch-pid");
        let frames: Arc<Mutex<Vec<TraceFrame>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_frames = frames.clone();

        let mut nt = NtReader::new(topo.processor_groups as usize);
        let cpu_before = nt.cpu_times()?;
        let procs_before = nt.processes(false)?;
        let t_before = thermo_sys::windows::util::now_ns();

        let mut session = SchedulerTrace::start(
            config,
            ncpu,
            Box::new(move |f| {
                if dump {
                    println!("{}", serde_json::to_string(&f).unwrap());
                }
                if let Ok(mut v) = sink_frames.lock() {
                    v.push(f);
                }
            }),
        )?;
        let w = Instant::now();
        while w.elapsed().as_secs_f64() < seconds && !STOP.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let summary = session.stop();
        let t_after = thermo_sys::windows::util::now_ns();
        let cpu_after = nt.cpu_times()?;
        let procs_after = nt.processes(false)?;
        let frames = std::mem::take(&mut *frames.lock().unwrap());
        let doc = analyse(
            &topo,
            &frames,
            &summary,
            watch_pid,
            (&cpu_before, &cpu_after, t_after - t_before),
            (&procs_before, &procs_after),
        );
        let mut out = json!({"summary": summary});
        if let (Value::Object(a), Value::Object(b)) = (&mut out, doc) {
            a.extend(b);
        }
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        Ok(())
    }

    type OwnerTotals = HashMap<(OwnerKind, u32, u64), (String, u64)>;
    type Counters<'a> = (&'a [CpuTimes], &'a [CpuTimes], u64);
    type Procs<'a> = (
        &'a [thermo_sys::ntinfo::RawProcess],
        &'a [thermo_sys::ntinfo::RawProcess],
    );

    fn analyse(
        topo: &HostTopology,
        frames: &[TraceFrame],
        summary: &thermo_sys::windows::trace::TraceSummary,
        watch_pid: Option<u32>,
        counters: Counters,
        procs: Procs,
    ) -> Value {
        let ncpu = topo.logical_cpus as usize;
        let mut violations = Vec::new();
        let mut per_cpu: Vec<OwnerTotals> = vec![HashMap::new(); ncpu];
        let mut per_owner: OwnerTotals = HashMap::new();
        for f in frames {
            if let Err(e) = thermo_sys::trace::check_frame(f, ncpu) {
                violations.push(e);
            }
            for (c, cpu) in f.cpus.iter().enumerate() {
                for s in &cpu.shares {
                    let o = &f.owners[s.owner as usize];
                    let k = (o.kind, o.pid, o.birth);
                    per_cpu[c].entry(k).or_insert_with(|| (o.name.clone(), 0)).1 += s.ns;
                    per_owner.entry(k).or_insert_with(|| (o.name.clone(), 0)).1 += s.ns;
                }
            }
        }
        let span = frames.iter().map(|f| f.length_ns()).sum::<u64>().max(1);
        let pct = |ns: u64| ns as f64 * 100.0 / span as f64;
        let kind_sum = |m: &OwnerTotals, k: OwnerKind| {
            m.iter()
                .filter(|(key, _)| key.0 == k)
                .map(|(_, v)| v.1)
                .sum::<u64>()
        };
        // Counter-based per-CPU busy over (almost) the same window, for comparison.
        let load = thermo_sys::ntinfo::cpu_load(counters.0, counters.1);
        let cpus: Vec<Value> = per_cpu
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut top: Vec<_> = m.iter().filter(|(k, _)| matches!(k.0, OwnerKind::Application | OwnerKind::System)).collect();
                top.sort_by_key(|e| std::cmp::Reverse(e.1 .1));
                let idle = kind_sum(m, OwnerKind::Idle);
                let unassigned = kind_sum(m, OwnerKind::Unassigned);
                json!({
                    "cpu": i,
                    "busy_percent": pct(span - idle - unassigned),
                    "idle_percent": pct(idle),
                    "system_percent": pct(kind_sum(m, OwnerKind::System)),
                    "dpc_isr_percent": pct(kind_sum(m, OwnerKind::Dpc) + kind_sum(m, OwnerKind::Interrupt)),
                    "unassigned_percent": pct(unassigned),
                    "counter_busy_percent": load.as_ref().map(|l| l.cores[i].busy),
                    "watched_percent": watch_pid.map(|p| pct(m.iter().filter(|(k, _)| k.1 == p && k.0 == OwnerKind::Application).map(|(_, v)| v.1).sum())),
                    "top": top.iter().take(3).map(|(k, v)| json!({"pid": k.1, "name": v.0, "percent": pct(v.1)})).collect::<Vec<_>>(),
                })
            })
            .collect();
        // Per-process: trace total vs counter delta (user+kernel), both in % of one CPU over their window.
        let before: HashMap<(u32, u64), (u64, u64)> = procs
            .0
            .iter()
            .map(|p| {
                (
                    (p.pid, p.create_time),
                    ((p.user_100ns + p.kernel_100ns) * 100, p.cycle_time),
                )
            })
            .collect();
        let tsc = thermo_sys::windows::util::tsc_hz();
        let window_ns = counters.2.max(1) as f64;
        let mut cmp: Vec<Value> = Vec::new();
        let mut owners: Vec<_> = per_owner
            .iter()
            .filter(|(k, _)| k.0 == OwnerKind::Application || k.0 == OwnerKind::System)
            .collect();
        owners.sort_by_key(|e| std::cmp::Reverse(e.1 .1));
        for (k, v) in owners.iter().take(15) {
            let delta = procs
                .1
                .iter()
                .find(|p| {
                    p.pid == k.1 && thermo_sys::ntinfo::filetime_to_unix_us(p.create_time) == k.2
                })
                .and_then(|p| {
                    before.get(&(p.pid, p.create_time)).map(|b| {
                        (
                            ((p.user_100ns + p.kernel_100ns) * 100).saturating_sub(b.0),
                            p.cycle_time.saturating_sub(b.1),
                        )
                    })
                });
            let counter = delta.map(|d| d.0);
            let cycles = delta.and_then(|d| tsc.map(|hz| d.1 as f64 / hz * 1e9));
            cmp.push(json!({
                "pid": k.1,
                "name": v.0,
                "trace_cpu_percent_one_core": v.1 as f64 * 100.0 / span as f64,
                "trace_core_equivalents": v.1 as f64 / span as f64,
                "counter_core_equivalents": counter.map(|c| c as f64 / window_ns),
                "cycle_core_equivalents": cycles.map(|c| c / window_ns),
            }));
        }
        let mut gaps = 0u64;
        for w in frames.windows(2) {
            if w[1].start_ns != w[0].end_ns {
                gaps += 1;
            }
        }
        let total_all: u64 = per_owner.values().map(|v| v.1).sum();
        let unassigned_total: u64 = per_owner
            .iter()
            .filter(|(k, _)| k.0 == OwnerKind::Unassigned)
            .map(|(_, v)| v.1)
            .sum();
        let (mut u, mut t) = (0u64, 0u64);
        for f in frames.iter().skip(1) {
            for c in &f.cpus {
                for s in &c.shares {
                    t += s.ns;
                    if f.owners[s.owner as usize].kind == OwnerKind::Unassigned {
                        u += s.ns;
                    }
                }
            }
        }
        let unassigned_after_first = u as f64 * 100.0 / t.max(1) as f64;
        let idle_total: u64 = per_owner
            .iter()
            .filter(|(k, _)| k.0 == OwnerKind::Idle)
            .map(|(_, v)| v.1)
            .sum();
        let trace_busy =
            (total_all - idle_total - unassigned_total) as f64 * 100.0 / total_all.max(1) as f64;
        json!({
            "frames": frames.len(),
            "frame_span_s": span as f64 / 1e9,
            "frame_gaps": gaps,
            "invariant_violations": violations.len(),
            "first_violation": violations.first(),
            "unassigned_percent_all_cpus": unassigned_total as f64 * 100.0 / total_all.max(1) as f64,
            "unassigned_percent_excluding_first_frame": unassigned_after_first,
            "counter_total_busy_percent": load.as_ref().map(|l| l.total.busy),
            "trace_total_busy_percent": trace_busy,
            "cpus": cpus,
            "processes": cmp,
            "events_per_s": summary.events_per_s,
        })
    }
}

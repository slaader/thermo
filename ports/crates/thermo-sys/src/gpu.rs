//! GPU counters: PDH instance-name parsing and the Task-Manager aggregation. OS-neutral.
//!
//! Instance names (`\GPU Engine(*)\Utilization Percentage`):
//! `pid_1860_luid_0x00000000_0x00012AF9_phys_0_eng_0_engtype_3D` — the engine-type text may contain
//! spaces ("High Priority 3D", "Video Decode 1") or be empty.
//!
//! Aggregation (what Task Manager shows, documented here because it is a choice):
//! * one *engine* = (adapter LUID, phys, eng index). Its utilisation is the **sum over processes**
//!   of their instance values — processes time-share an engine, so their busy times add up;
//! * adapter utilisation = **max over its engines** (capped at 100): engines run in parallel, so
//!   adding them would exceed 100 % while one saturated engine already means "the GPU is busy";
//! * total GPU = max over adapters (one value for the menu bar, like the Mac's single GPU);
//! * per process: max over engines of that process's own value (Task Manager's "GPU" column), plus
//!   per engine type the max over that type's engines.
//!   Raw instance values are kept (a value marginally above 100 is reported as such per process).

use crate::model::{GpuAdapter, GpuProcess};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EngineInstance {
    pub pid: u32,
    pub luid: String,
    pub phys: u32,
    pub eng: u32,
    pub engtype: String,
}

fn take_num<'a>(s: &'a str, prefix: &str) -> Option<(u32, &'a str)> {
    let rest = s.strip_prefix(prefix)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some((rest[..end].parse().ok()?, &rest[end..]))
}

/// "luid_0x00000000_0x00012AF9" → ("0x00000000_0x00012AF9", rest)
fn take_luid(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix("luid_")?;
    let ok = |p: &str| {
        p.len() == 10 && p.starts_with("0x") && p[2..].chars().all(|c| c.is_ascii_hexdigit())
    };
    let (hi, tail) = rest.split_at_checked(10)?;
    let tail = tail.strip_prefix('_')?;
    let (lo, tail) = tail.split_at_checked(10)?;
    if !ok(hi) || !ok(lo) {
        return None;
    }
    Some((
        format!("{}_{}", hi.to_ascii_lowercase(), lo.to_ascii_lowercase()),
        tail,
    ))
}

pub fn parse_engine_instance(name: &str) -> Option<EngineInstance> {
    let (pid, rest) = take_num(name, "pid_")?;
    let (luid, rest) = take_luid(rest.strip_prefix('_')?)?;
    let (phys, rest) = take_num(rest, "_phys_")?;
    let (eng, rest) = take_num(rest, "_eng_")?;
    let engtype = rest.strip_prefix("_engtype_")?.to_string();
    Some(EngineInstance {
        pid,
        luid,
        phys,
        eng,
        engtype,
    })
}

/// `GPU Adapter Memory` / `GPU Local Adapter Memory`: "luid_…_phys_0" (optionally "_part_N").
pub fn parse_adapter_instance(name: &str) -> Option<(String, u32)> {
    let (luid, rest) = take_luid(name)?;
    let (phys, _) = take_num(rest, "_phys_")?;
    Some((luid, phys))
}

/// `GPU Process Memory`: "pid_1860_luid_…_phys_0".
pub fn parse_process_memory_instance(name: &str) -> Option<(u32, String, u32)> {
    let (pid, rest) = take_num(name, "pid_")?;
    let (luid, phys) = parse_adapter_instance(rest.strip_prefix('_')?)?;
    Some((pid, luid, phys))
}

/// LUID as PDH writes it, from the DXGI/D3DKMT (HighPart, LowPart) pair.
pub fn luid_string(high: i32, low: u32) -> String {
    format!("0x{:08x}_0x{:08x}", high as u32, low)
}

/// (luid, phys)
pub type AdapterKey = (String, u32);
/// (utilisation %, busiest engine label or empty, per engine type max)
pub type AdapterUse = (f64, String, BTreeMap<String, f64>);
/// (luid, phys, eng)
type EngineKey = (String, u32, u32);

#[derive(Debug, Default)]
pub struct EngineAggregate {
    pub adapters: BTreeMap<AdapterKey, AdapterUse>,
    pub processes: Vec<GpuProcess>,
}

fn engine_label(engtype: &str, eng: u32) -> String {
    if engtype.is_empty() {
        format!("engine {eng}")
    } else {
        format!("{engtype} (engine {eng})")
    }
}

pub fn aggregate_engines(samples: &[(EngineInstance, f64)]) -> EngineAggregate {
    // engine key → (sum over processes, engtype)
    let mut engines: HashMap<EngineKey, (f64, String)> = HashMap::new();
    // pid → engine key → value
    let mut per_pid: HashMap<u32, HashMap<EngineKey, (f64, String)>> = HashMap::new();
    for (inst, value) in samples {
        if !value.is_finite() || *value < 0.0 {
            continue;
        }
        let key = (inst.luid.clone(), inst.phys, inst.eng);
        let e = engines
            .entry(key.clone())
            .or_insert((0.0, inst.engtype.clone()));
        e.0 += value;
        let p = per_pid
            .entry(inst.pid)
            .or_default()
            .entry(key)
            .or_insert((0.0, inst.engtype.clone()));
        p.0 += value;
    }
    let mut out = EngineAggregate::default();
    for ((luid, phys, eng), (sum, engtype)) in &engines {
        let entry = out.adapters.entry((luid.clone(), *phys)).or_insert((
            0.0,
            String::new(),
            BTreeMap::new(),
        ));
        let v = sum.min(100.0);
        if v > entry.0 {
            entry.0 = v;
            entry.1 = engine_label(engtype, *eng);
        }
        let t = entry
            .2
            .entry(if engtype.is_empty() {
                "other".into()
            } else {
                engtype.clone()
            })
            .or_insert(0.0);
        *t = t.max(v);
    }
    for (pid, engs) in per_pid {
        if pid == 0 {
            continue;
        }
        let mut proc_ = GpuProcess {
            pid,
            ..Default::default()
        };
        let mut best = 0.0;
        for ((_, _, eng), (v, engtype)) in &engs {
            if *v > best {
                best = *v;
                proc_.busiest_engine = Some(engine_label(engtype, *eng));
            }
            let t = proc_
                .engine_types
                .entry(if engtype.is_empty() {
                    "other".into()
                } else {
                    engtype.clone()
                })
                .or_insert(0.0);
            *t = t.max(*v);
        }
        proc_.percent = best;
        out.processes.push(proc_);
    }
    out.processes.sort_by(|a, b| {
        b.percent
            .partial_cmp(&a.percent)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.pid.cmp(&b.pid))
    });
    out
}

/// Fills adapters from the engine aggregate; adapters without engine data keep `utilization: None`.
pub fn apply_aggregate(adapters: &mut [GpuAdapter], agg: &EngineAggregate) {
    for a in adapters.iter_mut() {
        if let Some((u, busiest, types)) = agg.adapters.get(&(a.luid.clone(), a.phys)) {
            a.utilization = Some(*u);
            a.busiest_engine = (!busiest.is_empty()).then(|| busiest.clone());
            a.engine_types = types.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_instance_names() {
        let e = parse_engine_instance(
            "pid_1860_luid_0x00000000_0x00012AF9_phys_0_eng_10_engtype_High Priority 3D",
        )
        .unwrap();
        assert_eq!(
            e,
            EngineInstance {
                pid: 1860,
                luid: "0x00000000_0x00012af9".into(),
                phys: 0,
                eng: 10,
                engtype: "High Priority 3D".into()
            }
        );
        let e = parse_engine_instance("pid_4_luid_0x00000001_0x0000ABCD_phys_1_eng_3_engtype_")
            .unwrap();
        assert_eq!((e.phys, e.eng, e.engtype.as_str()), (1, 3, ""));
        assert!(
            parse_engine_instance("pid_x_luid_0x00000000_0x00012AF9_phys_0_eng_0_engtype_3D")
                .is_none()
        );
        assert!(
            parse_engine_instance("pid_1_luid_0x0000_0x00012AF9_phys_0_eng_0_engtype_3D").is_none()
        );
        assert!(parse_engine_instance("_Total").is_none());
    }

    #[test]
    fn adapter_and_process_memory_names() {
        assert_eq!(
            parse_adapter_instance("luid_0x00000000_0x00012AF9_phys_0"),
            Some(("0x00000000_0x00012af9".into(), 0))
        );
        assert_eq!(
            parse_adapter_instance("luid_0x00000000_0x00015A21_phys_0_part_0"),
            Some(("0x00000000_0x00015a21".into(), 0))
        );
        assert_eq!(
            parse_process_memory_instance("pid_2320_luid_0x00000000_0x00012AF9_phys_0"),
            Some((2320, "0x00000000_0x00012af9".into(), 0))
        );
        assert_eq!(luid_string(0, 0x12AF9), "0x00000000_0x00012af9");
    }

    fn inst(pid: u32, eng: u32, t: &str) -> EngineInstance {
        EngineInstance {
            pid,
            luid: "0x00000000_0x00000001".into(),
            phys: 0,
            eng,
            engtype: t.into(),
        }
    }

    #[test]
    fn task_manager_formula() {
        let s = vec![
            (inst(10, 0, "3D"), 30.0),
            (inst(11, 0, "3D"), 25.0),   // engine 0 = 55
            (inst(10, 1, "Copy"), 70.0), // engine 1 = 70 → adapter 70, not 125
            (inst(12, 2, "Video Decode"), 5.0),
            (inst(12, 0, "3D"), 0.0),
        ];
        let agg = aggregate_engines(&s);
        let (u, busiest, types) = &agg.adapters[&("0x00000000_0x00000001".to_string(), 0)];
        assert!((u - 70.0).abs() < 1e-9);
        assert_eq!(busiest, "Copy (engine 1)");
        assert!((types["3D"] - 55.0).abs() < 1e-9);
        assert_eq!(agg.processes[0].pid, 10);
        assert!((agg.processes[0].percent - 70.0).abs() < 1e-9);
        assert!((agg.processes[0].engine_types["3D"] - 30.0).abs() < 1e-9);
        assert_eq!(agg.processes.last().unwrap().pid, 12);
    }

    #[test]
    fn engine_sum_capped_at_100_for_adapter() {
        let s = vec![(inst(1, 0, "3D"), 60.0), (inst(2, 0, "3D"), 60.0)];
        let agg = aggregate_engines(&s);
        assert_eq!(agg.adapters.values().next().unwrap().0, 100.0);
    }

    #[test]
    fn idle_gpu_names_no_busiest_engine() {
        let agg = aggregate_engines(&[(inst(1, 0, "3D"), 0.0), (inst(1, 1, "Copy"), 0.0)]);
        assert!(agg.adapters.values().next().unwrap().1.is_empty());
        assert_eq!(agg.processes[0].busiest_engine, None);
    }
}

//! GPU utilisation and memory from the WDDM performance counters (PDH), adapter names and memory
//! sizes from DXGI. The engine counters are rate counters: the first collection is a baseline.

use super::pdh::PdhQuery;
use crate::gpu::{
    aggregate_engines, apply_aggregate, luid_string, parse_adapter_instance, parse_engine_instance,
    parse_process_memory_instance,
};
use crate::model::{GpuAdapter, GpuSection};
use std::collections::HashMap;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};

pub const FORMULA: &str = "engine = sum over processes of `GPU Engine(pid_*_luid_*_phys_*_eng_N_engtype_*)\\Utilization Percentage`; \
adapter = max over its engines (capped at 100); total = max over adapters; process = max over engines of its own value";

#[derive(Debug, Clone)]
pub struct DxgiAdapter {
    pub luid: String,
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated: u64,
    pub shared: u64,
    pub software: bool,
}

pub fn dxgi_adapters() -> Result<Vec<DxgiAdapter>, String> {
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
        let mut out = Vec::new();
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            out.push(DxgiAdapter {
                luid: luid_string(d.AdapterLuid.HighPart, d.AdapterLuid.LowPart),
                name: super::util::from_wide(&d.Description),
                vendor_id: d.VendorId,
                device_id: d.DeviceId,
                dedicated: d.DedicatedVideoMemory as u64,
                shared: d.SharedSystemMemory as u64,
                software: d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
            });
        }
        Ok(out)
    }
}

pub struct GpuReader {
    pdh: PdhQuery,
    engine: usize,
    adapter_dedicated: Option<usize>,
    adapter_shared: Option<usize>,
    process_dedicated: Option<usize>,
    process_shared: Option<usize>,
    pub dxgi: Vec<DxgiAdapter>,
    last_collect_ns: Option<u64>,
    pub last_collect_cost_us: f64,
}

impl GpuReader {
    pub fn new() -> Result<Self, String> {
        let mut pdh = PdhQuery::open()?;
        let engine = pdh.add(r"\GPU Engine(*)\Utilization Percentage")?;
        let adapter_dedicated = pdh.add(r"\GPU Adapter Memory(*)\Dedicated Usage").ok();
        let adapter_shared = pdh.add(r"\GPU Adapter Memory(*)\Shared Usage").ok();
        let process_dedicated = pdh.add(r"\GPU Process Memory(*)\Dedicated Usage").ok();
        let process_shared = pdh.add(r"\GPU Process Memory(*)\Shared Usage").ok();
        let dxgi = dxgi_adapters().unwrap_or_default();
        let mut r = GpuReader {
            pdh,
            engine,
            adapter_dedicated,
            adapter_shared,
            process_dedicated,
            process_shared,
            dxgi,
            last_collect_ns: None,
            last_collect_cost_us: 0.0,
        };
        r.collect()?; // baseline for the rate counter
        r.last_collect_ns = Some(super::util::now_ns());
        Ok(r)
    }

    fn collect(&mut self) -> Result<(), String> {
        let t = std::time::Instant::now();
        let r = self.pdh.collect();
        self.last_collect_cost_us = t.elapsed().as_secs_f64() * 1e6;
        r
    }

    /// Collects once more and computes everything for the interval since the previous collection.
    /// `names` maps pid → (birth, name) from the latest process snapshot.
    pub fn sample(&mut self, names: &HashMap<u32, (u64, String)>) -> Result<GpuSection, String> {
        let now = super::util::now_ns();
        self.collect()?;
        let interval_ms = self
            .last_collect_ns
            .map(|p| (now.saturating_sub(p)) as f64 / 1e6);
        self.last_collect_ns = Some(now);
        let engines = self.pdh.array(self.engine)?;
        let parsed: Vec<_> = engines
            .iter()
            .filter_map(|(n, v)| parse_engine_instance(n).map(|i| (i, *v)))
            .collect();
        let agg = aggregate_engines(&parsed);

        let mut adapters: Vec<GpuAdapter> = Vec::new();
        let mut adapter_index: HashMap<(String, u32), usize> = HashMap::new();
        let mut adapter = |luid: &str, phys: u32, adapters: &mut Vec<GpuAdapter>| -> usize {
            *adapter_index
                .entry((luid.to_string(), phys))
                .or_insert_with(|| {
                    let d = self.dxgi.iter().find(|d| d.luid == luid);
                    adapters.push(GpuAdapter {
                        luid: luid.to_string(),
                        phys,
                        name: d.map(|d| d.name.clone()),
                        vendor_id: d.map(|d| d.vendor_id),
                        device_id: d.map(|d| d.device_id),
                        software: d.map(|d| d.software).unwrap_or(false),
                        dedicated_total: d.map(|d| d.dedicated).filter(|&v| v > 0),
                        shared_total: d.map(|d| d.shared).filter(|&v| v > 0),
                        ..Default::default()
                    });
                    adapters.len() - 1
                })
        };
        for (luid, phys) in agg.adapters.keys() {
            adapter(luid, *phys, &mut adapters);
        }
        for (idx, dedicated) in [(self.adapter_dedicated, true), (self.adapter_shared, false)] {
            let Some(idx) = idx else { continue };
            for (name, v) in self.pdh.array(idx).unwrap_or_default() {
                if let Some((luid, phys)) = parse_adapter_instance(&name) {
                    let i = adapter(&luid, phys, &mut adapters);
                    let slot = if dedicated {
                        &mut adapters[i].dedicated_used
                    } else {
                        &mut adapters[i].shared_used
                    };
                    *slot = Some(slot.unwrap_or(0) + v.max(0.0) as u64);
                }
            }
        }
        // Only report the primary rate measurement after the baseline collection.
        if self.pdh.collections() >= 2 {
            apply_aggregate(&mut adapters, &agg);
        }
        let mut processes = if self.pdh.collections() >= 2 {
            agg.processes
        } else {
            Vec::new()
        };
        let mut mem: HashMap<u32, (u64, u64)> = HashMap::new();
        for (idx, dedicated) in [(self.process_dedicated, true), (self.process_shared, false)] {
            let Some(idx) = idx else { continue };
            for (name, v) in self.pdh.array(idx).unwrap_or_default() {
                if let Some((pid, _, _)) = parse_process_memory_instance(&name) {
                    let e = mem.entry(pid).or_default();
                    if dedicated {
                        e.0 += v.max(0.0) as u64;
                    } else {
                        e.1 += v.max(0.0) as u64;
                    }
                }
            }
        }
        for p in processes.iter_mut() {
            if let Some((d, s)) = mem.remove(&p.pid) {
                p.dedicated_bytes = Some(d);
                p.shared_bytes = Some(s);
            }
        }
        for (pid, (d, s)) in mem {
            if pid != 0 && (d > 0 || s > 0) {
                processes.push(crate::model::GpuProcess {
                    pid,
                    dedicated_bytes: Some(d),
                    shared_bytes: Some(s),
                    ..Default::default()
                });
            }
        }
        for p in processes.iter_mut() {
            if let Some((birth, name)) = names.get(&p.pid) {
                p.birth = Some(*birth);
                p.name = Some(name.clone());
            }
        }
        adapters.sort_by(|a, b| a.software.cmp(&b.software).then(a.luid.cmp(&b.luid)));
        let total_percent = adapters
            .iter()
            .filter_map(|a| a.utilization)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        Ok(GpuSection {
            total_percent,
            adapters,
            processes,
            interval_ms,
            source: "PDH GPU Engine / GPU Adapter Memory / GPU Process Memory (WDDM counters)"
                .into(),
            formula: FORMULA.into(),
        })
    }
}

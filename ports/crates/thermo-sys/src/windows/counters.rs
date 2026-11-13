//! The per-sample PDH query (cheap, instantaneous counters): memory page lists, RAPL energy meter
//! (CPU package power) and ACPI thermal zones. One long-lived query, collected once per sample.

use super::pdh::PdhQuery;
use crate::model::{Avail, Memory, PowerReading};
use crate::ntinfo::PageFile;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

pub struct FastCounters {
    pdh: PdhQuery,
    modified: Option<usize>,
    standby: Vec<usize>,
    free_zero: Option<usize>,
    pool_paged: Option<usize>,
    pool_nonpaged: Option<usize>,
    energy_power: Option<usize>,
    thermal: Option<usize>,
    pub errors: Vec<String>,
}

impl FastCounters {
    pub fn new() -> Result<Self, String> {
        let mut pdh = PdhQuery::open()?;
        let mut errors = Vec::new();
        let mut add = |pdh: &mut PdhQuery, p: &str| match pdh.add(p) {
            Ok(i) => Some(i),
            Err(e) => {
                errors.push(e);
                None
            }
        };
        let modified = add(&mut pdh, r"\Memory\Modified Page List Bytes");
        let standby = [
            r"\Memory\Standby Cache Reserve Bytes",
            r"\Memory\Standby Cache Normal Priority Bytes",
            r"\Memory\Standby Cache Core Bytes",
        ]
        .iter()
        .filter_map(|p| add(&mut pdh, p))
        .collect::<Vec<_>>();
        let free_zero = add(&mut pdh, r"\Memory\Free & Zero Page List Bytes");
        let pool_paged = add(&mut pdh, r"\Memory\Pool Paged Bytes");
        let pool_nonpaged = add(&mut pdh, r"\Memory\Pool Nonpaged Bytes");
        let energy_power = add(&mut pdh, r"\Energy Meter(*)\Power");
        let thermal = add(
            &mut pdh,
            r"\Thermal Zone Information(*)\High Precision Temperature",
        );
        let mut f = FastCounters {
            pdh,
            modified,
            standby,
            free_zero,
            pool_paged,
            pool_nonpaged,
            energy_power,
            thermal,
            errors,
        };
        let _ = f.pdh.collect();
        Ok(f)
    }

    pub fn collect(&mut self) -> Result<(), String> {
        self.pdh.collect()
    }

    fn get(&self, i: Option<usize>) -> Option<u64> {
        self.pdh
            .value(i?)
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v as u64)
    }

    pub fn memory(
        &self,
        pagefiles: &Result<Vec<PageFile>, String>,
        compressed: Option<u64>,
        page_size: u64,
    ) -> Avail<Memory> {
        // GlobalMemoryStatusEx only: GetPerformanceInfo walks every process for its handle/thread
        // totals (~0.5 ms), which this sampler does not need.
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if let Err(e) = GlobalMemoryStatusEx(&mut ms) {
                return Avail::unavailable(format!("GlobalMemoryStatusEx: {e}"));
            }
        }
        let modified = self.get(self.modified);
        let standby = if self.standby.is_empty() {
            None
        } else {
            self.standby
                .iter()
                .map(|&i| self.get(Some(i)))
                .sum::<Option<u64>>()
        };
        let free = self.get(self.free_zero);
        let total = ms.ullTotalPhys;
        let available = ms.ullAvailPhys;
        let (pf_total, pf_used) = match pagefiles {
            Ok(p) => (
                Some(p.iter().map(|f| f.total_pages * page_size).sum()),
                Some(p.iter().map(|f| f.in_use_pages * page_size).sum()),
            ),
            Err(_) => (None, None),
        };
        Avail::Ok(Memory {
            total,
            available,
            in_use: modified.map(|m| total.saturating_sub(available).saturating_sub(m)),
            modified,
            standby,
            free,
            cached: match (standby, modified) {
                (Some(s), Some(m)) => Some(s + m),
                _ => None,
            },
            compressed,
            // ullTotalPageFile is the commit limit; the available part of it is what is not committed.
            committed: ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile),
            commit_limit: ms.ullTotalPageFile,
            page_file_total: pf_total,
            page_file_used: pf_used,
            kernel_paged: self.get(self.pool_paged).unwrap_or(0),
            kernel_nonpaged: self.get(self.pool_nonpaged).unwrap_or(0),
            load_percent: ms.dwMemoryLoad,
        })
    }

    /// CPU package power from the Windows Energy Meter Interface (RAPL). `Power` is in mW.
    pub fn cpu_power(&mut self) -> (Avail<PowerReading>, Vec<PowerReading>) {
        let Some(i) = self.energy_power else {
            return (
                Avail::unavailable(
                    "no \\Energy Meter counters (no EMI/RAPL provider on this machine)",
                ),
                Vec::new(),
            );
        };
        if self.pdh.collections() < 2 {
            return (
                Avail::unavailable("baseline (energy meter needs two reads)"),
                Vec::new(),
            );
        }
        let items = match self.pdh.array(i) {
            Ok(v) => v,
            Err(e) => return (Avail::unavailable(e), Vec::new()),
        };
        let mut pkg = None;
        let mut extra = Vec::new();
        for (name, mw) in items {
            if !mw.is_finite() || mw < 0.0 || name == "_Total" {
                continue;
            }
            let r = PowerReading {
                watts: mw / 1000.0,
                label: name.clone(),
                source: "PDH Energy Meter (RAPL via EMI)".into(),
            };
            if name.ends_with("_PKG") && pkg.is_none() {
                pkg = Some(r);
            } else {
                extra.push(r);
            }
        }
        extra.sort_by(|a, b| a.label.cmp(&b.label));
        match pkg {
            Some(p) => (Avail::Ok(p), extra),
            None => (
                Avail::unavailable("Energy Meter present but no *_PKG instance"),
                extra,
            ),
        }
    }

    /// ACPI thermal zones (tenths of Kelvin). Usually not wired to the CPU sensor on desktop boards.
    pub fn thermal_zones(&mut self) -> Result<Vec<(String, f64)>, String> {
        let i = self
            .thermal
            .ok_or("no Thermal Zone Information counter set")?;
        let v = self.pdh.array(i)?;
        Ok(v.into_iter()
            .filter(|(_, t)| *t > 0.0)
            .map(|(n, t)| (n, t / 10.0 - 273.15))
            .collect())
    }
}

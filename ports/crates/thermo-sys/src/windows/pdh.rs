//! Long-lived PDH queries (one open query, collected per sample; no process spawn, no re-expansion
//! of paths). Wildcard instances (`(*)`) are read with `PdhGetFormattedCounterArrayW`, which reflects
//! the instances present at each collection (new GPU processes appear without re-adding counters).

use super::util::wide;
use windows::core::PCWSTR;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA,
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER,
    PDH_HQUERY, PDH_MORE_DATA,
};

/// PDH_FMT_NOCAP100: rate counters may exceed 100 (multi-instance sums); keep the raw value.
const NOCAP100: u32 = 0x0000_8000;
const FORMAT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | NOCAP100);

pub fn pdh_error(code: u32) -> String {
    let name = match code {
        0xC0000BB8 => "PDH_CSTATUS_NO_OBJECT",
        0xC0000BB9 => "PDH_CSTATUS_NO_COUNTER",
        0xC0000BC6 => "PDH_INVALID_DATA",
        0x800007D5 => "PDH_NO_DATA",
        0xC0000BBA => "PDH_CSTATUS_INVALID_DATA",
        0x800007D0 => "PDH_CSTATUS_NO_MACHINE",
        0xC0000BC0 => "PDH_CSTATUS_BAD_COUNTERNAME",
        0x800007D2 => "PDH_MORE_DATA",
        _ => "PDH error",
    };
    format!("{name} (0x{code:08X})")
}

pub struct PdhQuery {
    query: PDH_HQUERY,
    counters: Vec<(String, PDH_HCOUNTER)>,
    collections: u64,
    items: Vec<u64>,
}

// SAFETY: a PDH query handle may be used from any single thread at a time; the collector owns it.
unsafe impl Send for PdhQuery {}

impl PdhQuery {
    pub fn open() -> Result<Self, String> {
        let mut q = PDH_HQUERY::default();
        let r = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) };
        if r != 0 {
            return Err(format!("PdhOpenQueryW: {}", pdh_error(r)));
        }
        Ok(PdhQuery {
            query: q,
            counters: Vec::new(),
            collections: 0,
            items: Vec::new(),
        })
    }

    /// Adds an English counter path; returns its index.
    pub fn add(&mut self, path: &str) -> Result<usize, String> {
        let w = wide(path);
        let mut c = PDH_HCOUNTER::default();
        let r = unsafe { PdhAddEnglishCounterW(self.query, PCWSTR(w.as_ptr()), 0, &mut c) };
        if r != 0 {
            return Err(format!("{path}: {}", pdh_error(r)));
        }
        self.counters.push((path.to_string(), c));
        Ok(self.counters.len() - 1)
    }

    pub fn collect(&mut self) -> Result<(), String> {
        let r = unsafe { PdhCollectQueryData(self.query) };
        if r != 0 {
            return Err(format!("PdhCollectQueryData: {}", pdh_error(r)));
        }
        self.collections += 1;
        Ok(())
    }

    /// Rate counters need two collections.
    pub fn collections(&self) -> u64 {
        self.collections
    }

    pub fn value(&self, index: usize) -> Result<f64, String> {
        let (path, c) = &self.counters[index];
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let r = unsafe { PdhGetFormattedCounterValue(*c, FORMAT, None, &mut v) };
        if r != 0 {
            return Err(format!("{path}: {}", pdh_error(r)));
        }
        if v.CStatus != PDH_CSTATUS_VALID_DATA && v.CStatus != PDH_CSTATUS_NEW_DATA {
            return Err(format!("{path}: {}", pdh_error(v.CStatus)));
        }
        Ok(unsafe { v.Anonymous.doubleValue })
    }

    /// All instances of a wildcard counter: (instance name, value). Invalid instances are skipped.
    pub fn array(&mut self, index: usize) -> Result<Vec<(String, f64)>, String> {
        let c = self.counters[index].1;
        let mut size = 0u32;
        let mut count = 0u32;
        let r = unsafe { PdhGetFormattedCounterArrayW(c, FORMAT, &mut size, &mut count, None) };
        if r != PDH_MORE_DATA && r != 0 {
            return Err(format!("{}: {}", self.counters[index].0, pdh_error(r)));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        // The instance strings live in the same buffer after the item array.
        let words = (size as usize).div_ceil(8) + 1;
        if self.items.len() < words {
            self.items.resize(words, 0);
        }
        let r = unsafe {
            PdhGetFormattedCounterArrayW(
                c,
                FORMAT,
                &mut size,
                &mut count,
                Some(self.items.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
            )
        };
        if r != 0 {
            return Err(format!("{}: {}", self.counters[index].0, pdh_error(r)));
        }
        let items = unsafe {
            std::slice::from_raw_parts(
                self.items.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                count as usize,
            )
        };
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            if it.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
                && it.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
            {
                continue;
            }
            let name = unsafe { it.szName.to_string() }.unwrap_or_default();
            out.push((name, unsafe { it.FmtValue.Anonymous.doubleValue }));
        }
        Ok(out)
    }
}

impl Drop for PdhQuery {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

//! AMD Display Library, loaded dynamically from System32 only (`atiadlxx.dll` ships with the AMD
//! driver; no extra driver, nothing installed). Overdrive 8 GPUs (RDNA, e.g. RX 6900 XT) report
//! temperatures, fan and power through `ADL2_New_QueryPMLogData_Get`.

use super::util::wide;
use crate::model::SensorKind;
use crate::sensors::{parse_pmlog, pmlog_sensor, PmLogUnit, ADL_PMLOG_MAX_SENSORS};
use std::ffi::c_void;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const ADL_OK: i32 = 0;
const ADAPTER_INFO_SIZE: usize = 1572;

type MallocCb = unsafe extern "system" fn(i32) -> *mut c_void;
type MainControlCreate = unsafe extern "C" fn(MallocCb, i32, *mut *mut c_void) -> i32;
type MainControlDestroy = unsafe extern "C" fn(*mut c_void) -> i32;
type NumberOfAdapters = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type AdapterInfoGet = unsafe extern "C" fn(*mut c_void, *mut u8, i32) -> i32;
type AdapterActiveGet = unsafe extern "C" fn(*mut c_void, i32, *mut i32) -> i32;
type OverdriveCaps = unsafe extern "C" fn(*mut c_void, i32, *mut i32, *mut i32, *mut i32) -> i32;
type PmLogGet = unsafe extern "C" fn(*mut c_void, i32, *mut u8) -> i32;
type OdnTemperatureGet = unsafe extern "C" fn(*mut c_void, i32, i32, *mut i32) -> i32;

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

unsafe extern "system" fn adl_malloc(size: i32) -> *mut c_void {
    // ADL hands ownership of these blocks to the caller; the calls used here never allocate.
    unsafe { malloc(size.max(1) as usize) }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AdlAdapter {
    pub index: i32,
    pub name: String,
    pub bus: i32,
    pub device: i32,
    pub function: i32,
    pub pnp: String,
    pub overdrive_version: Option<i32>,
}

pub struct Adl {
    lib: HMODULE,
    ctx: *mut c_void,
    destroy: MainControlDestroy,
    pmlog: Option<PmLogGet>,
    odn_temperature: Option<OdnTemperatureGet>,
    pub adapters: Vec<AdlAdapter>,
    /// Load-time notes and every raw AdapterInfo row (index, vendor, bus, present, exist, active, name).
    pub notes: Vec<String>,
}

// SAFETY: the ADL2 context is used only by the thread that owns the collector.
unsafe impl Send for Adl {}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AdlReading {
    pub adapter: String,
    pub index: i32,
    pub temperatures: Vec<(String, String, SensorKind, f64)>,
    pub fan_rpm: Option<f64>,
    pub fan_percent: Option<f64>,
    pub asic_power_w: Option<f64>,
    pub activity_percent: Option<f64>,
    /// Every supported PMLog sensor (index, value) for diagnostics and validation.
    pub raw: Vec<(usize, i32)>,
}

fn c_str(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = std::ffi::CString::new(name).ok()?;
    let p = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr() as *const u8)) }?;
    Some(unsafe { std::mem::transmute_copy::<_, T>(&p) })
}

impl Adl {
    pub fn load() -> Result<Adl, String> {
        let name = wide("atiadlxx.dll");
        let lib =
            unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map_err(|_| "atiadlxx.dll not in System32 (no AMD display driver)".to_string())?;
        unsafe {
            let fail = |msg: String| -> Result<Adl, String> {
                let _ = FreeLibrary(lib);
                Err(msg)
            };
            let (Some(create), Some(destroy), Some(count), Some(info)) = (
                sym::<MainControlCreate>(lib, "ADL2_Main_Control_Create"),
                sym::<MainControlDestroy>(lib, "ADL2_Main_Control_Destroy"),
                sym::<NumberOfAdapters>(lib, "ADL2_Adapter_NumberOfAdapters_Get"),
                sym::<AdapterInfoGet>(lib, "ADL2_Adapter_AdapterInfo_Get"),
            ) else {
                return fail("atiadlxx.dll lacks the ADL2 entry points".into());
            };
            let mut ctx: *mut c_void = std::ptr::null_mut();
            let r = create(adl_malloc, 1, &mut ctx);
            if r != ADL_OK || ctx.is_null() {
                return fail(format!("ADL2_Main_Control_Create failed ({r})"));
            }
            let mut adl = Adl {
                lib,
                ctx,
                destroy,
                pmlog: sym(lib, "ADL2_New_QueryPMLogData_Get"),
                odn_temperature: sym(lib, "ADL2_OverdriveN_Temperature_Get"),
                adapters: Vec::new(),
                notes: Vec::new(),
            };
            let active: Option<AdapterActiveGet> = sym(lib, "ADL2_Adapter_Active_Get");
            let caps: Option<OverdriveCaps> = sym(lib, "ADL2_Overdrive_Caps");
            let mut n = 0i32;
            let rc = count(ctx, &mut n);
            adl.notes.push(format!("NumberOfAdapters_Get={rc} n={n}"));
            if rc != ADL_OK || n <= 0 || n > 256 {
                return Ok(adl);
            }
            let mut buf = vec![0u8; ADAPTER_INFO_SIZE * n as usize];
            for i in 0..n as usize {
                buf[i * ADAPTER_INFO_SIZE..i * ADAPTER_INFO_SIZE + 4]
                    .copy_from_slice(&(ADAPTER_INFO_SIZE as i32).to_le_bytes());
            }
            let rc = info(ctx, buf.as_mut_ptr(), buf.len() as i32);
            if rc != ADL_OK {
                adl.notes.push(format!("AdapterInfo_Get={rc}"));
                return Ok(adl);
            }
            let i32_at = |b: &[u8], o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
            let mut seen = std::collections::HashSet::new();
            for i in 0..n as usize {
                let e = &buf[i * ADAPTER_INFO_SIZE..(i + 1) * ADAPTER_INFO_SIZE];
                let index = i32_at(e, 4);
                let (bus, device, function, vendor) = (
                    i32_at(e, 264),
                    i32_at(e, 268),
                    i32_at(e, 272),
                    i32_at(e, 276),
                );
                let mut is_active = -1;
                if let Some(active) = active {
                    let mut a = 0;
                    if active(ctx, index, &mut a) == ADL_OK {
                        is_active = a;
                    }
                }
                adl.notes.push(format!(
                    "adapter index={index} vendor={vendor} bus={bus} dev={device} fn={function} present={} exist={} active={is_active} name={}",
                    i32_at(e, 792),
                    i32_at(e, 796),
                    c_str(&e[280..536])
                ));
                // ADL writes the PCI vendor as the decimal number 1002 (0x1002 accepted too). "Active" only
                // means a desktop is attached to that display index (all 0 headless / over SSH), so it is
                // not a filter: one entry per PCI location is kept.
                if (vendor != 0x1002 && vendor != 1002) || !seen.insert((bus, device, function)) {
                    continue;
                }
                let overdrive_version = caps.and_then(|caps| {
                    let (mut s, mut en, mut v) = (0, 0, 0);
                    (caps(ctx, index, &mut s, &mut en, &mut v) == ADL_OK).then_some(v)
                });
                adl.adapters.push(AdlAdapter {
                    index,
                    name: c_str(&e[280..536]),
                    bus,
                    device,
                    function,
                    pnp: c_str(&e[1312..1568]),
                    overdrive_version,
                });
            }
            Ok(adl)
        }
    }

    pub fn read(&self, a: &AdlAdapter) -> Result<AdlReading, String> {
        let mut r = AdlReading {
            adapter: a.name.clone(),
            index: a.index,
            temperatures: Vec::new(),
            fan_rpm: None,
            fan_percent: None,
            asic_power_w: None,
            activity_percent: None,
            raw: Vec::new(),
        };
        if let Some(pmlog) = self.pmlog {
            let mut out = vec![0u8; 4 + ADL_PMLOG_MAX_SENSORS * 8];
            let size = out.len() as i32;
            out[0..4].copy_from_slice(&size.to_le_bytes());
            let code = unsafe { pmlog(self.ctx, a.index, out.as_mut_ptr()) };
            if code == ADL_OK {
                r.raw = parse_pmlog(&out);
                for &(i, v) in &r.raw {
                    let Some((id, label, unit)) = pmlog_sensor(i) else {
                        continue;
                    };
                    let v = v as f64;
                    match unit {
                        // 0 °C on a powered GPU means "not populated" on boards without that sensor.
                        PmLogUnit::Celsius(kind) if v > 0.0 && v < 150.0 => {
                            r.temperatures.push((id.into(), label.into(), kind, v))
                        }
                        PmLogUnit::Rpm if i == 14 => r.fan_rpm = Some(v),
                        PmLogUnit::Percent if i == 15 => r.fan_percent = Some(v),
                        PmLogUnit::Percent if i == 19 => r.activity_percent = Some(v),
                        PmLogUnit::Watts if i == 23 && v > 0.0 => r.asic_power_w = Some(v),
                        _ => {}
                    }
                }
                return Ok(r);
            }
            if self.odn_temperature.is_none() {
                return Err(format!("ADL2_New_QueryPMLogData_Get failed ({code})"));
            }
        }
        if let Some(t) = self.odn_temperature {
            let mut milli = 0;
            let code = unsafe { t(self.ctx, a.index, 1, &mut milli) };
            if code == ADL_OK && milli > 0 {
                r.temperatures.push((
                    "temp_edge".into(),
                    "GPU edge".into(),
                    SensorKind::Gpu,
                    milli as f64 / 1000.0,
                ));
                return Ok(r);
            }
            return Err(format!("ADL2_OverdriveN_Temperature_Get failed ({code})"));
        }
        Err("no ADL sensor entry point (PMLog / OverdriveN) available".into())
    }
}

impl Drop for Adl {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.ctx);
            let _ = FreeLibrary(self.lib);
        }
    }
}

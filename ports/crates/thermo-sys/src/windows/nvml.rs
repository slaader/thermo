//! NVIDIA NVML, loaded dynamically from System32 (`nvml.dll` ships with the NVIDIA driver). Absent on
//! the AMD test PC: loading fails cleanly with a reason and nothing else happens.

use super::util::wide;
use std::ffi::{c_char, c_void};
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

type Init = unsafe extern "C" fn() -> i32;
type Shutdown = unsafe extern "C" fn() -> i32;
type Count = unsafe extern "C" fn(*mut u32) -> i32;
type Handle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
type Temperature = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
type PowerUsage = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type FanSpeed = unsafe extern "C" fn(*mut c_void, *mut u32) -> i32;
type Name = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;

const NVML_SUCCESS: i32 = 0;
const NVML_TEMPERATURE_GPU: u32 = 0;

pub struct Nvml {
    lib: HMODULE,
    shutdown: Shutdown,
    devices: Vec<(*mut c_void, String)>,
    temperature: Option<Temperature>,
    power: Option<PowerUsage>,
    fan: Option<FanSpeed>,
}

// SAFETY: NVML is thread-safe; device handles are plain pointers owned by the library.
unsafe impl Send for Nvml {}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NvmlReading {
    pub name: String,
    pub index: u32,
    pub celsius: Option<f64>,
    pub power_w: Option<f64>,
    pub fan_percent: Option<f64>,
}

unsafe fn sym<T: Copy>(lib: HMODULE, name: &str) -> Option<T> {
    let c = std::ffi::CString::new(name).ok()?;
    let p = unsafe { GetProcAddress(lib, PCSTR(c.as_ptr() as *const u8)) }?;
    Some(unsafe { std::mem::transmute_copy::<_, T>(&p) })
}

impl Nvml {
    pub fn load() -> Result<Nvml, String> {
        let name = wide("nvml.dll");
        let lib =
            unsafe { LoadLibraryExW(PCWSTR(name.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map_err(|_| "nvml.dll not in System32 (no NVIDIA driver)".to_string())?;
        unsafe {
            let (Some(init), Some(shutdown), Some(count), Some(handle)) = (
                sym::<Init>(lib, "nvmlInit_v2"),
                sym::<Shutdown>(lib, "nvmlShutdown"),
                sym::<Count>(lib, "nvmlDeviceGetCount_v2"),
                sym::<Handle>(lib, "nvmlDeviceGetHandleByIndex_v2"),
            ) else {
                let _ = FreeLibrary(lib);
                return Err("nvml.dll lacks the v2 entry points".into());
            };
            let r = init();
            if r != NVML_SUCCESS {
                let _ = FreeLibrary(lib);
                return Err(format!("nvmlInit_v2 failed ({r})"));
            }
            let name_fn: Option<Name> = sym(lib, "nvmlDeviceGetName");
            let mut n = 0u32;
            let mut devices = Vec::new();
            if count(&mut n) == NVML_SUCCESS {
                for i in 0..n.min(64) {
                    let mut h = std::ptr::null_mut();
                    if handle(i, &mut h) == NVML_SUCCESS {
                        let mut buf = [0 as c_char; 96];
                        let name = match name_fn {
                            Some(f) if f(h, buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS => {
                                std::ffi::CStr::from_ptr(buf.as_ptr())
                                    .to_string_lossy()
                                    .into_owned()
                            }
                            _ => format!("NVIDIA GPU {i}"),
                        };
                        devices.push((h, name));
                    }
                }
            }
            Ok(Nvml {
                lib,
                shutdown,
                devices,
                temperature: sym(lib, "nvmlDeviceGetTemperature"),
                power: sym(lib, "nvmlDeviceGetPowerUsage"),
                fan: sym(lib, "nvmlDeviceGetFanSpeed"),
            })
        }
    }

    pub fn read(&self) -> Vec<NvmlReading> {
        self.devices
            .iter()
            .enumerate()
            .map(|(i, (h, name))| unsafe {
                let mut v = 0u32;
                NvmlReading {
                    name: name.clone(),
                    index: i as u32,
                    celsius: self.temperature.and_then(|f| {
                        (f(*h, NVML_TEMPERATURE_GPU, &mut v) == NVML_SUCCESS).then_some(v as f64)
                    }),
                    power_w: self
                        .power
                        .and_then(|f| (f(*h, &mut v) == NVML_SUCCESS).then_some(v as f64 / 1000.0)),
                    fan_percent: self
                        .fan
                        .and_then(|f| (f(*h, &mut v) == NVML_SUCCESS).then_some(v as f64)),
                }
            })
            .collect()
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
            let _ = FreeLibrary(self.lib);
        }
    }
}

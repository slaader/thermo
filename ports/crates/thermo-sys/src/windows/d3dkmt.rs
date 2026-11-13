//! WDDM 2.4+ adapter performance data (`D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)`): the
//! vendor-neutral source Task Manager uses for "GPU temperature". Used as a cross-check and as the
//! GPU temperature fallback when no vendor library is present.

use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTER_PERFDATA,
    D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
    KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Win32::Foundation::LUID;

#[derive(Debug, Clone, serde::Serialize)]
pub struct PerfData {
    pub celsius: Option<f64>,
    pub fan_rpm: Option<f64>,
    /// Driver-reported power as percent of the board limit (0–100), not watts.
    pub power_percent: Option<f64>,
    pub memory_frequency_hz: u64,
}

pub fn perf_data(high: i32, low: u32) -> Result<PerfData, String> {
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: LUID {
                LowPart: low,
                HighPart: high,
            },
            hAdapter: 0,
        };
        let s = D3DKMTOpenAdapterFromLuid(&mut open);
        if s.0 < 0 {
            return Err(format!("D3DKMTOpenAdapterFromLuid: 0x{:08X}", s.0 as u32));
        }
        let mut data = D3DKMT_ADAPTER_PERFDATA {
            PhysicalAdapterIndex: 0,
            ..Default::default()
        };
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: &mut data as *mut _ as *mut _,
            PrivateDriverDataSize: std::mem::size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        let s = D3DKMTQueryAdapterInfo(&mut q);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        });
        if s.0 < 0 {
            return Err(format!("KMTQAITYPE_ADAPTERPERFDATA: 0x{:08X}", s.0 as u32));
        }
        Ok(PerfData {
            celsius: (data.Temperature > 0 && data.Temperature < 1500)
                .then_some(data.Temperature as f64 / 10.0),
            fan_rpm: (data.FanRPM > 0).then_some(data.FanRPM as f64),
            power_percent: (data.Power > 0 && data.Power <= 1000)
                .then_some(data.Power as f64 / 10.0),
            memory_frequency_hz: data.MemoryFrequency,
        })
    }
}

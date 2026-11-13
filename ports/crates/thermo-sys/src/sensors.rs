//! OS-neutral decoding for the sensor sources: storage descriptors (NVMe temperature, model) and the
//! AMD ADL PMLog sensor table. The Windows back end performs the IOCTL / DLL calls.

use crate::model::SensorKind;
use crate::ntinfo::{u16_at, u32_at};

// ---------------------------------------------------------------------------------------------
// IOCTL_STORAGE_QUERY_PROPERTY results
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StorageDevice {
    pub vendor: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub bus: Option<String>,
}

fn c_string_at(b: &[u8], offset: u32) -> Option<String> {
    if offset == 0 {
        return None;
    }
    let rest = b.get(offset as usize..)?;
    let end = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
    let s = String::from_utf8_lossy(&rest[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// STORAGE_BUS_TYPE names.
pub fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        2 => "ATAPI",
        3 => "ATA",
        4 => "IEEE1394",
        5 => "SSA",
        6 => "Fibre",
        7 => "USB",
        8 => "RAID",
        9 => "iSCSI",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "FileBackedVirtual",
        16 => "Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => "Unknown",
    }
}

/// STORAGE_DEVICE_DESCRIPTOR: Version, Size, DeviceType u8, DeviceTypeModifier u8, RemovableMedia,
/// CommandQueueing, VendorIdOffset u32 @12, ProductIdOffset @16, ProductRevisionOffset @20,
/// SerialNumberOffset @24, BusType u32 @28.
pub fn parse_device_descriptor(b: &[u8]) -> Option<StorageDevice> {
    if b.len() < 36 {
        return None;
    }
    Some(StorageDevice {
        vendor: c_string_at(b, u32_at(b, 12)?),
        product: c_string_at(b, u32_at(b, 16)?),
        serial: c_string_at(b, u32_at(b, 24)?),
        bus: Some(bus_name(u32_at(b, 28)?).to_string()),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct StorageTemperature {
    pub index: u16,
    pub celsius: f64,
    pub warning: Option<f64>,
    pub critical: Option<f64>,
}

/// STORAGE_TEMPERATURE_DATA_DESCRIPTOR: Version, Size, CriticalTemperature i16 @8, Warning @10,
/// InfoCount u16 @12, Reserved, Reserved1[2] → TemperatureInfo[] @24, 16 bytes each
/// {Index u16, Temperature i16, OverThreshold i16, UnderThreshold i16, …}.
pub fn parse_temperature_descriptor(b: &[u8]) -> Vec<StorageTemperature> {
    let Some(count) = u16_at(b, 12) else {
        return Vec::new();
    };
    let crit = u16_at(b, 8).map(|v| v as i16);
    let warn = u16_at(b, 10).map(|v| v as i16);
    let plausible = |c: i16| (-40..=150).contains(&c);
    (0..count as usize)
        .filter_map(|i| {
            let o = 24 + i * 16;
            let index = u16_at(b, o)?;
            let t = u16_at(b, o + 2)? as i16;
            // 0 is what some bridges return for "not reported"; Kelvin-like values are rejected too.
            if !plausible(t) || t == 0 {
                return None;
            }
            Some(StorageTemperature {
                index,
                celsius: t as f64,
                warning: warn.filter(|w| plausible(*w) && *w > 0).map(|w| w as f64),
                critical: crit.filter(|w| plausible(*w) && *w > 0).map(|w| w as f64),
            })
        })
        .collect()
}

/// VOLUME_DISK_EXTENTS: NumberOfDiskExtents u32, pad, DISK_EXTENT[] {DiskNumber u32, pad, Start i64, Length i64}.
pub fn parse_disk_extents(b: &[u8]) -> Vec<u32> {
    let Some(n) = u32_at(b, 0) else {
        return Vec::new();
    };
    (0..n as usize)
        .filter_map(|i| u32_at(b, 8 + i * 24))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// AMD ADL PMLog (ADL2_New_QueryPMLogData_Get): ADLPMLogDataOutput { int size; {int supported; int value;}[256] }
// ---------------------------------------------------------------------------------------------

pub const ADL_PMLOG_MAX_SENSORS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PmLogUnit {
    Celsius(SensorKind),
    Rpm,
    Percent,
    Watts,
    Mhz,
    Millivolts,
    Other,
}

/// ADL_PMLOG_SENSORS enum (adl_defines.h, ADL SDK 17.x). Only identifiers verified against the SDK
/// header are named; everything else is reported raw by index in diagnostics.
pub fn pmlog_sensor(index: usize) -> Option<(&'static str, &'static str, PmLogUnit)> {
    use PmLogUnit::*;
    use SensorKind as K;
    Some(match index {
        1 => ("gfxclk", "GPU clock", Mhz),
        2 => ("memclk", "Memory clock", Mhz),
        3 => ("socclk", "SoC clock", Mhz),
        8 => ("temp_edge", "GPU edge", Celsius(K::Gpu)),
        9 => ("temp_mem", "GPU memory (VRAM)", Celsius(K::GpuMemory)),
        10 => ("temp_vrvddc", "GPU VR (VDDC)", Celsius(K::GpuVrm)),
        11 => ("temp_vrmvdd", "GPU VR (MVDD)", Celsius(K::GpuVrm)),
        12 => ("temp_liquid", "GPU liquid", Celsius(K::Liquid)),
        13 => ("temp_plx", "GPU PLX", Celsius(K::Other)),
        14 => ("fan_rpm", "GPU fan", Rpm),
        15 => ("fan_percent", "GPU fan duty", Percent),
        16 => ("soc_voltage", "SoC voltage", Millivolts),
        17 => ("soc_power", "SoC power", Watts),
        19 => ("activity_gfx", "GPU activity", Percent),
        20 => ("activity_mem", "Memory controller activity", Percent),
        21 => ("gfx_voltage", "GFX voltage", Millivolts),
        22 => ("mem_voltage", "Memory voltage", Millivolts),
        23 => ("asic_power", "GPU ASIC power", Watts),
        24 => ("temp_vrsoc", "GPU VR (SoC)", Celsius(K::GpuVrm)),
        25 => ("temp_vrmvdd0", "GPU VR (MVDD0)", Celsius(K::GpuVrm)),
        26 => ("temp_vrmvdd1", "GPU VR (MVDD1)", Celsius(K::GpuVrm)),
        27 => (
            "temp_hotspot",
            "GPU hotspot (junction)",
            Celsius(K::GpuHotspot),
        ),
        28 => ("temp_gfx", "GPU GFX", Celsius(K::Gpu)),
        29 => ("temp_soc", "GPU SoC", Celsius(K::Gpu)),
        30 => ("gfx_power", "GFX power", Watts),
        42 => ("temp_liquid0", "GPU liquid 0", Celsius(K::Liquid)),
        43 => ("temp_liquid1", "GPU liquid 1", Celsius(K::Liquid)),
        44 => ("fclk", "Fabric clock", Mhz),
        _ => return None,
    })
}

/// (index, value) of every supported PMLog sensor.
pub fn parse_pmlog(b: &[u8]) -> Vec<(usize, i32)> {
    (0..ADL_PMLOG_MAX_SENSORS)
        .filter_map(|i| {
            let o = 4 + i * 8;
            let supported = u32_at(b, o)?;
            let value = u32_at(b, o + 4)? as i32;
            (supported != 0).then_some((i, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_descriptor() {
        let mut b = vec![0u8; 24 + 2 * 16];
        b[8..10].copy_from_slice(&84i16.to_le_bytes());
        b[10..12].copy_from_slice(&80i16.to_le_bytes());
        b[12..14].copy_from_slice(&2u16.to_le_bytes());
        b[24..26].copy_from_slice(&0u16.to_le_bytes());
        b[26..28].copy_from_slice(&41i16.to_le_bytes());
        b[40..42].copy_from_slice(&1u16.to_le_bytes());
        b[42..44].copy_from_slice(&(-273i16).to_le_bytes()); // implausible → dropped
        let t = parse_temperature_descriptor(&b);
        assert_eq!(
            t,
            vec![StorageTemperature {
                index: 0,
                celsius: 41.0,
                warning: Some(80.0),
                critical: Some(84.0)
            }]
        );
    }

    #[test]
    fn device_descriptor() {
        let mut b = vec![0u8; 64];
        b[16..20].copy_from_slice(&40u32.to_le_bytes());
        b[28..32].copy_from_slice(&17u32.to_le_bytes());
        b[40..56].copy_from_slice(b"Samsung SSD 980\0");
        let d = parse_device_descriptor(&b).unwrap();
        assert_eq!(d.product.as_deref(), Some("Samsung SSD 980"));
        assert_eq!(d.bus.as_deref(), Some("NVMe"));
        assert_eq!(d.vendor, None);
    }

    #[test]
    fn disk_extents() {
        let mut b = vec![0u8; 8 + 48];
        b[0..4].copy_from_slice(&2u32.to_le_bytes());
        b[8..12].copy_from_slice(&1u32.to_le_bytes());
        b[32..36].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_disk_extents(&b), vec![1, 3]);
    }

    #[test]
    fn pmlog_table() {
        let mut b = vec![0u8; 4 + 256 * 8];
        let set = |b: &mut Vec<u8>, i: usize, v: i32| {
            b[4 + i * 8..8 + i * 8].copy_from_slice(&1u32.to_le_bytes());
            b[8 + i * 8..12 + i * 8].copy_from_slice(&v.to_le_bytes());
        };
        set(&mut b, 8, 45);
        set(&mut b, 27, 61);
        assert_eq!(parse_pmlog(&b), vec![(8, 45), (27, 61)]);
        assert!(matches!(
            pmlog_sensor(27),
            Some((_, _, PmLogUnit::Celsius(SensorKind::GpuHotspot)))
        ));
    }
}

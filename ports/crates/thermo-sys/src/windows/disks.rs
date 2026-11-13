//! Fixed volumes (capacity) and physical disks (model, bus, NVMe temperature via
//! `IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceTemperatureProperty)` — no driver, no SMART tool).

use super::util::{from_wide, wide, OwnedHandle};
use crate::model::Disk;
use crate::sensors::{
    parse_device_descriptor, parse_disk_extents, parse_temperature_descriptor, StorageDevice,
    StorageTemperature,
};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
    GetVolumeInformationW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceTemperatureProperty,
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY,
};
use windows::Win32::System::IO::DeviceIoControl;

const DRIVE_FIXED: u32 = 3;

fn open_device(path: &str) -> Option<OwnedHandle> {
    let w = wide(path);
    unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()
        .map(OwnedHandle)
    }
}

fn ioctl(h: &OwnedHandle, code: u32, input: &[u8], out_len: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; out_len];
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h.raw(),
            code,
            Some(input.as_ptr() as *const _),
            input.len() as u32,
            Some(out.as_mut_ptr() as *mut _),
            out.len() as u32,
            Some(&mut ret),
            None,
        )
        .map_err(|e| e.message().to_string())?;
    }
    out.truncate(ret as usize);
    Ok(out)
}

fn query_property(
    h: &OwnedHandle,
    id: STORAGE_PROPERTY_ID,
    out_len: usize,
) -> Result<Vec<u8>, String> {
    let q = STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let bytes = unsafe {
        std::slice::from_raw_parts(
            &q as *const _ as *const u8,
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>(),
        )
    };
    ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, bytes, out_len)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PhysicalDisk {
    pub number: u32,
    pub product: Option<String>,
    pub vendor: Option<String>,
    pub bus: Option<String>,
    pub temperatures: Vec<(u16, f64)>,
    pub warning: Option<f64>,
    pub critical: Option<f64>,
    pub temperature_error: Option<String>,
}

pub fn physical_disks(read_temperature: bool) -> Vec<PhysicalDisk> {
    let mut out = Vec::new();
    for n in 0..32u32 {
        let Some(h) = open_device(&format!(r"\\.\PhysicalDrive{n}")) else {
            continue;
        };
        let dev: StorageDevice = query_property(&h, StorageDeviceProperty, 1024)
            .ok()
            .and_then(|b| parse_device_descriptor(&b))
            .unwrap_or_default();
        let mut d = PhysicalDisk {
            number: n,
            product: dev.product,
            vendor: dev.vendor,
            bus: dev.bus,
            temperatures: Vec::new(),
            warning: None,
            critical: None,
            temperature_error: None,
        };
        if read_temperature {
            match query_property(&h, StorageDeviceTemperatureProperty, 512) {
                Ok(b) => {
                    let t: Vec<StorageTemperature> = parse_temperature_descriptor(&b);
                    if t.is_empty() {
                        d.temperature_error =
                            Some("device reported no plausible temperature".into());
                    }
                    d.warning = t.first().and_then(|x| x.warning);
                    d.critical = t.first().and_then(|x| x.critical);
                    d.temperatures = t.into_iter().map(|x| (x.index, x.celsius)).collect();
                }
                Err(e) => {
                    d.temperature_error = Some(format!("StorageDeviceTemperatureProperty: {e}"))
                }
            }
        }
        out.push(d);
    }
    out
}

pub fn volumes() -> Result<Vec<Disk>, String> {
    let mut buf = vec![0u16; 512];
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return Err("GetLogicalDriveStringsW failed".into());
    }
    let mut out = Vec::new();
    for root in buf[..n].split(|&c| c == 0).filter(|s| !s.is_empty()) {
        let mount = String::from_utf16_lossy(root);
        let w = wide(&mount);
        let p = PCWSTR(w.as_ptr());
        if unsafe { GetDriveTypeW(p) } != DRIVE_FIXED {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        unsafe {
            let _ = GetVolumeInformationW(p, Some(&mut label), None, None, None, Some(&mut fs));
            if GetDiskFreeSpaceExW(p, Some(&mut avail), Some(&mut total), Some(&mut free)).is_err()
            {
                continue;
            }
        }
        let letter = mount.trim_end_matches('\\').to_string();
        let physical = open_device(&format!(r"\\.\{letter}"))
            .and_then(|h| ioctl(&h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 8).ok())
            .map(|b| parse_disk_extents(&b))
            .and_then(|v| v.first().copied());
        out.push(Disk {
            mount,
            label: from_wide(&label),
            fs: from_wide(&fs),
            total,
            free,
            used: total.saturating_sub(free),
            physical_disk: physical,
            physical_name: None,
            device: None,
            bus: None,
            temperature: None,
        });
    }
    Ok(out)
}

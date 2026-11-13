//! Collector values (`thermo_sys::model`) → wire rows. **One** definition shared by the app (shared
//! snapshot, Home Hub pull API, minute rows) and the CLI (`thermo disks`, `thermo sensors`), so the
//! same disk or memory reads identically through every interface (phase 2 review, finding 8).
//!
//! Policies (Windows):
//! * Linux: `physicalDevice` = the whole-disk block device (`nvme0n1`), the name the drive model,
//!   else the zfs dataset / device-mapper volume, else the mount point (one row per file system).
//! * **Disk name** = the Mac `DiskSampler` rule — drive model, else volume label, else mount
//!   (`model ?? volume ?? device`, at most 128 characters, control characters removed). Windows
//!   reports one row per fixed volume (`C:\`, `D:\`), so two volumes of one drive share the name and
//!   are told apart by `mount`; `physicalDevice` = `PhysicalDriveN` (the backing disk, like the Mac's
//!   BSD device) and the NVMe temperature is that disk's own sensor. Rows that fail validation or
//!   have no size are dropped; at most 32.
//! * **Memory used** = Task Manager "In use" (total − available − modified), else total − available.
//! * **Memory breakdown**: `swapUsed` = page file in use, `compressed`, `cached` (standby +
//!   modified), `free`. No `pressure` (Windows has no level; never guessed), no `wired` (the
//!   non-paged pool is only a part of what the Mac calls wired; the app shows it locally), no GPU
//!   split by default (dedicated VRAM is not system memory). The WDDM shared-segment fields are an
//!   explicit opt-in ([`memory_breakdown_with_gpu`], extended sources).

use thermo_sys::model::{Disk, Memory};
use thermo_wire::{DiskSpace, MemoryBreakdown};

/// One volume as Home Hub receives it; None = invalid or empty.
pub fn disk_space(d: &Disk) -> Option<DiskSpace> {
    let name = [d.device.as_deref(), Some(d.label.as_str())]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(d.mount.as_str());
    let name: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    let fs: String = d.fs.chars().filter(|c| !c.is_control()).take(32).collect();
    let mut row = DiskSpace::new(&name, &d.mount, &fs, d.total, d.free);
    row.physical_device = d
        .physical_name
        .as_deref()
        .map(|n| n.chars().filter(|c| !c.is_control()).take(128).collect())
        .or_else(|| d.physical_disk.map(|n| format!("PhysicalDrive{n}")));
    row.temperature = d
        .temperature
        .filter(|t| row.physical_device.is_some() && t.is_finite() && (-30.0..=150.0).contains(t));
    (row.total > 0 && row.validate().is_ok()).then_some(row)
}

/// All volumes (valid rows only, at most 32).
pub fn disk_spaces(disks: &[Disk]) -> Vec<DiskSpace> {
    disks.iter().filter_map(disk_space).take(32).collect()
}

/// "Memory used" as the Mac means it (see the module docs).
pub fn mem_used(m: &Memory) -> u64 {
    m.in_use
        .unwrap_or(m.total.saturating_sub(m.available))
        .min(m.total)
}

/// `MemoryBreakdown` without GPU fields; None when the total is unknown or a value is invalid.
pub fn memory_breakdown(m: &Memory) -> Option<MemoryBreakdown> {
    memory_breakdown_with_gpu(m, None)
}

/// [`memory_breakdown`] plus the system RAM the GPUs hold and their budget for it (WDDM shared
/// segment, `gpuLimitSource: "wddm"`), for viewers that accept extended sources (Mac 0.15+).
pub fn memory_breakdown_with_gpu(m: &Memory, wddm: Option<(u64, u64)>) -> Option<MemoryBreakdown> {
    if m.total == 0 {
        return None;
    }
    let mut b = MemoryBreakdown::new(m.total, mem_used(m));
    b.swap_used = m.page_file_used;
    b.compressed = m.compressed.filter(|c| *c <= m.total);
    b.cached = m.cached.filter(|c| *c <= m.total);
    b.free = m.free.filter(|c| *c <= m.total);
    if let Some((held, limit)) = wddm.filter(|(_, limit)| *limit > 0) {
        b.gpu_held = Some(held.min(m.total));
        b.gpu_limit = Some(limit.min(m.total));
        b.gpu_limit_source = Some("wddm".into());
    }
    b.validate().ok().map(|_| b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(mount: &str, label: &str, device: Option<&str>, n: Option<u32>) -> Disk {
        Disk {
            mount: mount.into(),
            label: label.into(),
            fs: "NTFS".into(),
            total: 1_000,
            free: 400,
            used: 600,
            physical_disk: n,
            device: device.map(str::to_string),
            temperature: Some(41.0),
            ..Default::default()
        }
    }

    #[test]
    fn disk_naming_and_filters() {
        let r = disk_space(&disk("D:\\", "Data", Some("Samsung SSD"), Some(1))).unwrap();
        assert_eq!((r.name.as_str(), r.mount.as_str()), ("Samsung SSD", "D:\\"));
        assert_eq!(r.physical_device.as_deref(), Some("PhysicalDrive1"));
        assert_eq!(r.temperature, Some(41.0));
        let r = disk_space(&disk("E:\\", " Data ", None, None)).unwrap();
        assert_eq!(r.name, "Data");
        assert!(
            r.temperature.is_none(),
            "no physical disk, no disk temperature"
        );
        assert_eq!(
            disk_space(&disk("F:\\", "", Some("  "), None))
                .unwrap()
                .name,
            "F:\\"
        );
        let mut empty = disk("G:\\", "x", None, None);
        empty.total = 0;
        assert!(disk_space(&empty).is_none());
    }

    #[test]
    fn memory_rules() {
        let m = Memory {
            total: 64 << 30,
            available: 40 << 30,
            in_use: Some(23 << 30),
            cached: Some(30 << 30),
            free: Some(2 << 30),
            compressed: Some(1 << 28),
            kernel_nonpaged: 1 << 30,
            page_file_used: Some(5),
            ..Default::default()
        };
        let b = memory_breakdown(&m).unwrap();
        assert_eq!(b.used, 23 << 30);
        assert!(b.wired.is_none() && b.pressure.is_none() && b.gpu_limit_source.is_none());
        let g = memory_breakdown_with_gpu(&m, Some((1 << 30, 32 << 30))).unwrap();
        assert_eq!(g.gpu_limit_source.as_deref(), Some("wddm"));
        let mut no_in_use = m.clone();
        no_in_use.in_use = None;
        assert_eq!(mem_used(&no_in_use), 24 << 30);
        assert!(memory_breakdown(&Memory::default()).is_none());
    }
}

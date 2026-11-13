//! GPUs from DRM sysfs. v1 reads **amdgpu** (`/sys/class/drm/cardN/device`):
//!
//! * `gpu_busy_percent` — the SMU's graphics-engine activity, the same value `amdgpu_top` and
//!   `radeontop` show; `vcn_busy_percent` (video) where present;
//! * `mem_info_vram_used/_total` (dedicated; on an APU the BIOS carve-out) and `mem_info_gtt_*`
//!   (system memory the GPU maps);
//! * `gpu_metrics` header: format revision 1 = discrete GPU, 2 or 3 = APU. That decides whether the
//!   hwmon `power1` (PPT) is GPU power or the whole APU package (see [`super::power`]).
//!
//! No per-process GPU source in v1 (DRM fdinfo needs ptrace access to other users' processes).
//! NVIDIA (NVML) and Intel are not read yet: such a GPU is listed as unavailable with the reason.

use super::{read_trim, read_u64};
use crate::model::{GpuAdapter, GpuSection};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// `card0`
    pub card: String,
    pub device: PathBuf,
    pub driver: String,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub pci: String,
    pub name: String,
    /// `gpu_metrics` format revision (1 dGPU, 2/3 APU); None = not readable.
    pub metrics_revision: Option<u8>,
    /// The hwmon directory of this GPU (`device/hwmon/hwmonN`).
    pub hwmon: Option<PathBuf>,
}

impl Card {
    pub fn integrated(&self) -> Option<bool> {
        self.metrics_revision.map(|r| r >= 2)
    }
}

fn hex(s: Option<String>) -> Option<u32> {
    u32::from_str_radix(s?.trim().trim_start_matches("0x"), 16).ok()
}

/// "AMD Radeon RX 6900 XT" from `product_name` (dGPU), else the pci.ids name, else the ids.
fn name_of(
    device: &Path,
    vendor: Option<u32>,
    dev: Option<u32>,
    integrated: bool,
    share: &Path,
) -> String {
    if let Some(p) = read_trim(&device.join("product_name")).filter(|s| !s.is_empty()) {
        return p;
    }
    if let (Some(v), Some(d)) = (vendor, dev) {
        if let Some(n) = pci_ids_name(share, v, d) {
            return n;
        }
        // No pci.ids (hwdata not installed): AMD's integrated GPUs are all sold as "Radeon
        // Graphics"; anything else keeps its ids.
        if v == 0x1002 && integrated {
            return format!("AMD Radeon Graphics [{v:04x}:{d:04x}]");
        }
        return format!("GPU [{v:04x}:{d:04x}]");
    }
    "GPU".into()
}

/// Device name from `<share>/misc/pci.ids` or `<share>/hwdata/pci.ids`, read once at discovery.
pub fn pci_ids_name(share: &Path, vendor: u32, device: u32) -> Option<String> {
    let text = ["misc/pci.ids", "hwdata/pci.ids"]
        .iter()
        .find_map(|p| std::fs::read(share.join(p)).ok())?;
    let text = String::from_utf8_lossy(&text);
    let v = format!("{vendor:04x}");
    let d = format!("\t{device:04x}");
    let mut in_vendor = false;
    let mut vendor_name = None;
    for line in text.lines() {
        if !line.starts_with('\t') && !line.starts_with('#') {
            in_vendor = line.starts_with(&v);
            if in_vendor {
                vendor_name = line.get(4..).map(|s| s.trim().to_string());
            }
            continue;
        }
        if in_vendor && line.starts_with(&d) && !line.starts_with("\t\t") {
            let n = line[d.len()..].trim();
            let vendor_short = match vendor {
                0x1002 => "AMD".to_string(),
                0x10de => "NVIDIA".to_string(),
                0x8086 => "Intel".to_string(),
                _ => vendor_name.unwrap_or_default(),
            };
            return Some(format!("{vendor_short} {n}").trim().to_string());
        }
    }
    None
}

/// The DRM cards (`cardN`, not connectors) and their driver.
pub fn discover(sys: &Path, share: &Path) -> Vec<Card> {
    let mut cards: Vec<Card> = std::fs::read_dir(sys.join("class/drm"))
        .map(|r| {
            r.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| {
                    n.strip_prefix("card")
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter()
        .map(|card| {
            let link = sys.join("class/drm").join(&card).join("device");
            let device = std::fs::canonicalize(&link).unwrap_or(link);
            let driver = std::fs::read_link(device.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            let vendor_id = hex(read_trim(&device.join("vendor")));
            let device_id = hex(read_trim(&device.join("device")));
            let metrics_revision = std::fs::read(device.join("gpu_metrics"))
                .ok()
                .filter(|b| b.len() >= 4)
                .map(|b| b[2]);
            let hwmon = std::fs::read_dir(device.join("hwmon"))
                .ok()
                .and_then(|mut r| r.find_map(|e| e.ok().map(|e| e.path())));
            let integrated = metrics_revision.is_some_and(|r| r >= 2);
            Card {
                pci: device
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                name: name_of(&device, vendor_id, device_id, integrated, share),
                card,
                device,
                driver,
                vendor_id,
                device_id,
                metrics_revision,
                hwmon,
            }
        })
        .collect();
    cards.sort_by(|a, b| a.card.cmp(&b.card));
    cards.dedup_by(|a, b| a.device == b.device);
    cards
}

/// One GPU pass. `interval_ms` = time since the previous pass (the busy value is the SMU's
/// short-term average at read time, held until the next pass).
pub fn read(cards: &[Card], interval_ms: Option<f64>) -> GpuSection {
    let mut adapters = vec![];
    for c in cards.iter().filter(|c| c.driver == "amdgpu") {
        let busy = read_u64(&c.device.join("gpu_busy_percent")).map(|v| v.min(100) as f64);
        let mut engines = BTreeMap::new();
        if let Some(b) = busy {
            engines.insert("gfx".to_string(), b);
        }
        if let Some(v) = read_u64(&c.device.join("vcn_busy_percent")) {
            engines.insert("video".to_string(), v.min(100) as f64);
        }
        let busiest_engine = engines
            .iter()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(k, _)| k.clone());
        adapters.push(GpuAdapter {
            luid: c.pci.clone(),
            phys: adapters.len() as u32,
            name: Some(c.name.clone()),
            vendor_id: c.vendor_id,
            device_id: c.device_id,
            software: false,
            utilization: busy,
            busiest_engine,
            engine_types: engines,
            dedicated_used: read_u64(&c.device.join("mem_info_vram_used")),
            dedicated_total: read_u64(&c.device.join("mem_info_vram_total")),
            shared_used: read_u64(&c.device.join("mem_info_gtt_used")),
            shared_total: read_u64(&c.device.join("mem_info_gtt_total")),
        });
    }
    let total_percent = adapters
        .iter()
        .filter_map(|a| a.utilization)
        .reduce(f64::max);
    GpuSection {
        total_percent,
        adapters,
        processes: vec![],
        interval_ms,
        source: "amdgpu sysfs gpu_busy_percent".into(),
        formula: "max over amdgpu adapters of gpu_busy_percent (SMU graphics activity)".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::collector::tests::fixture;

    #[test]
    fn apu_from_the_test_container() {
        let (dir, roots) = fixture("gpu");
        let cards = discover(&roots.sys, &roots.share);
        assert_eq!(cards.len(), 1);
        let c = &cards[0];
        assert_eq!(c.driver, "amdgpu");
        assert_eq!(c.integrated(), Some(true));
        assert_eq!(c.name, "AMD Raphael");
        let g = read(&cards, Some(1000.0));
        assert_eq!(g.total_percent, Some(7.0));
        assert_eq!(g.adapters[0].dedicated_total, Some(536870912));
        assert_eq!(g.adapters[0].shared_used, Some(14139392));
        drop(dir);
    }
}

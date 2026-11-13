//! hwmon (`/sys/class/hwmon/hwmon*`): temperatures and fans, classified by driver.
//!
//! | Driver | Sensor | Kind | Read every |
//! | --- | --- | --- | --- |
//! | `k10temp`, `zenpower` | Tctl (AMD's control temperature, what Ryzen Master shows) | Cpu | sensors cadence |
//! | | Tdie, Tccd1… | CpuDie | sensors cadence |
//! | `coretemp` | Package id N | Cpu; Core N = CpuDie | sensors cadence |
//! | `cpu_thermal`, `soc_thermal` (ARM) | temp1 | Cpu | sensors cadence |
//! | `amdgpu` | edge / junction / mem | Gpu / GpuHotspot / GpuMemory | sensors cadence |
//! | `nvme` | Composite (other sensors = Other) | Disk, bound to `nvmeXnY` | 5 s |
//! | `drivetemp` | temp1 | Disk, bound to `sdX` | 60 s (an ATA command per read) |
//! | `spd5118`, `jc42` | DIMM | Dram | 5 s (SMBus) |
//! | anything else (NIC PHYs, `acpitz`, SuperIO) | | Board / Other | sensors cadence |
//!
//! Values are millidegrees Celsius (`tempN_input`), RPM (`fanN_input`). A sensor whose file reads
//! an error (e.g. `-ENODATA` from a sleeping device) is skipped for that pass, never zero-filled.

use super::{read_i64, read_trim};
use crate::model::{Fan, Sensor, SensorKind};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cadence {
    /// The sample's sensors cadence (CPU, GPU, board).
    Fast,
    /// NVMe and DIMM: every `nvme_every_ms`.
    Slow,
    /// SATA drives (drivetemp issues an ATA command per read): once a minute.
    Drive,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub file: PathBuf,
    pub id: String,
    pub label: String,
    pub kind: SensorKind,
    pub cadence: Cadence,
    /// Block device the sensor belongs to (`nvme0n1`, `sda`).
    pub disk: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FanInput {
    pub file: PathBuf,
    pub id: String,
    pub label: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inventory {
    pub temps: Vec<Input>,
    pub fans: Vec<FanInput>,
    /// One line per chip, for diagnostics.
    pub chips: Vec<String>,
}

/// Kind and display label of one temperature input.
pub fn classify(chip: &str, label: Option<&str>, index: u32) -> (SensorKind, String, Cadence) {
    let l = label.unwrap_or("").trim();
    let low = l.to_ascii_lowercase();
    use SensorKind::*;
    match chip {
        "k10temp" | "zenpower" => match low.as_str() {
            "tctl" => (Cpu, "CPU Tctl".into(), Cadence::Fast),
            "tdie" => (CpuDie, "CPU Tdie".into(), Cadence::Fast),
            s if s.starts_with("tccd") => (CpuDie, format!("CPU {l}"), Cadence::Fast),
            "" if index == 1 => (Cpu, "CPU Tctl".into(), Cadence::Fast),
            _ => (
                CpuDie,
                format!("CPU {}", if l.is_empty() { "temp" } else { l }),
                Cadence::Fast,
            ),
        },
        "coretemp" => {
            if low.starts_with("package id") {
                (Cpu, format!("CPU {l}"), Cadence::Fast)
            } else {
                (
                    CpuDie,
                    format!("CPU {}", if l.is_empty() { "core" } else { l }),
                    Cadence::Fast,
                )
            }
        }
        "cpu_thermal" | "soc_thermal" | "cpu-thermal" => (Cpu, "CPU".into(), Cadence::Fast),
        "amdgpu" | "radeon" => match low.as_str() {
            "edge" | "" => (Gpu, "GPU edge".into(), Cadence::Fast),
            "junction" => (GpuHotspot, "GPU junction".into(), Cadence::Fast),
            "mem" => (GpuMemory, "GPU memory".into(), Cadence::Fast),
            _ => (Other, format!("GPU {l}"), Cadence::Fast),
        },
        "nvme" => {
            if low == "composite" || (l.is_empty() && index == 1) {
                (Disk, "NVMe composite".into(), Cadence::Slow)
            } else {
                (
                    Other,
                    format!("NVMe {}", if l.is_empty() { "sensor" } else { l }),
                    Cadence::Slow,
                )
            }
        }
        "drivetemp" => (Disk, "Drive".into(), Cadence::Drive),
        "spd5118" | "jc42" | "ee1004" => (Dram, "DIMM".into(), Cadence::Slow),
        "acpitz" | "nct6775" | "nct6683" | "it87" | "asus_ec_sensors" | "asus_wmi_sensors" => (
            Board,
            format!(
                "{chip} {}",
                if l.is_empty() {
                    format!("temp{index}")
                } else {
                    l.to_string()
                }
            ),
            Cadence::Fast,
        ),
        _ => (
            Other,
            format!(
                "{chip} {}",
                if l.is_empty() {
                    format!("temp{index}")
                } else {
                    l.to_string()
                }
            ),
            Cadence::Fast,
        ),
    }
}

/// Numeric indices of `<prefix>N_input` files in a hwmon directory.
fn indices(files: &[String], prefix: &str) -> Vec<u32> {
    let mut v: Vec<u32> = files
        .iter()
        .filter_map(|f| f.strip_prefix(prefix)?.strip_suffix("_input")?.parse().ok())
        .collect();
    v.sort_unstable();
    v
}

/// The block device a storage sensor belongs to: `…/nvme/nvme0` → first namespace `nvme0n1`;
/// a SCSI device directory (drivetemp) → its `block/sdX`.
fn disk_of(sys: &Path, chip: &str, device: &Path) -> Option<String> {
    match chip {
        "nvme" => {
            let ctrl = device.file_name()?.to_str()?.to_string();
            let mut names: Vec<String> = std::fs::read_dir(sys.join("block"))
                .ok()?
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| {
                    n.strip_prefix(&ctrl)
                        .and_then(|r| r.strip_prefix('n'))
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                })
                .collect();
            names.sort();
            names.into_iter().next()
        }
        "drivetemp" => {
            let mut names: Vec<String> = std::fs::read_dir(device.join("block"))
                .ok()?
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect();
            names.sort();
            names.into_iter().next()
        }
        _ => None,
    }
}

/// Short, stable id part of a device path (PCI address, `nvme0`, `0:0:0:0`).
fn dev_tag(device: Option<&Path>) -> String {
    device
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("-")
        .to_string()
}

/// Walks `<sys>/class/hwmon`.
pub fn discover(sys: &Path) -> Inventory {
    let mut inv = Inventory::default();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(sys.join("class/hwmon"))
        .map(|r| r.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    dirs.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("hwmon"))
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    for dir in dirs {
        let Some(chip) = read_trim(&dir.join("name")) else {
            continue;
        };
        let device = std::fs::canonicalize(dir.join("device")).ok();
        let files: Vec<String> = std::fs::read_dir(&dir)
            .map(|r| {
                r.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        let tag = dev_tag(device.as_deref());
        let disk = device.as_deref().and_then(|d| disk_of(sys, &chip, d));
        let temps = indices(&files, "temp");
        let fans = indices(&files, "fan");
        inv.chips.push(format!(
            "{} {chip} ({tag}{}): {} temp, {} fan",
            dir.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            disk.as_deref()
                .map(|d| format!(", {d}"))
                .unwrap_or_default(),
            temps.len(),
            fans.len()
        ));
        for i in temps {
            let label = read_trim(&dir.join(format!("temp{i}_label")));
            let (kind, mut text, cadence) = classify(&chip, label.as_deref(), i);
            let bound = if kind == SensorKind::Disk {
                disk.clone()
            } else {
                None
            };
            if let Some(d) = disk.as_deref() {
                text = format!("{text} ({d})");
            }
            inv.temps.push(Input {
                file: dir.join(format!("temp{i}_input")),
                id: format!("{chip}.{tag}.temp{i}"),
                label: text,
                kind,
                cadence,
                disk: bound,
                source: format!("hwmon {chip}"),
            });
        }
        for i in fans {
            let label =
                read_trim(&dir.join(format!("fan{i}_label"))).unwrap_or_else(|| format!("fan{i}"));
            let label = if chip == "amdgpu" {
                "GPU fan".to_string()
            } else {
                format!("{chip} {label}")
            };
            inv.fans.push(FanInput {
                file: dir.join(format!("fan{i}_input")),
                id: format!("{chip}.{tag}.fan{i}"),
                label,
                source: format!("hwmon {chip}"),
            });
        }
    }
    inv
}

/// One temperature, °C. None for an unreadable or implausible value.
pub fn read_temp(i: &Input) -> Option<Sensor> {
    let milli = read_i64(&i.file)?;
    let c = milli as f64 / 1000.0;
    // Exactly 0 is what several drivers report for "no reading"; never a measurement here.
    (milli != 0 && (-40.0..=200.0).contains(&c)).then(|| Sensor {
        id: i.id.clone(),
        label: i.label.clone(),
        kind: i.kind,
        celsius: c,
        source: i.source.clone(),
    })
}

pub fn read_fan(f: &FanInput) -> Option<Fan> {
    let rpm = read_i64(&f.file)?;
    (0..=50_000).contains(&rpm).then(|| Fan {
        id: f.id.clone(),
        label: f.label.clone(),
        rpm: Some(rpm as f64),
        percent: None,
        source: f.source.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::collector::tests::fixture;

    #[test]
    fn classification_table() {
        use SensorKind::*;
        assert_eq!(classify("k10temp", Some("Tctl"), 1).0, Cpu);
        assert_eq!(
            classify("k10temp", Some("Tccd2"), 4),
            (CpuDie, "CPU Tccd2".into(), Cadence::Fast)
        );
        assert_eq!(classify("coretemp", Some("Package id 0"), 1).0, Cpu);
        assert_eq!(classify("coretemp", Some("Core 3"), 5).0, CpuDie);
        assert_eq!(classify("amdgpu", Some("junction"), 2).0, GpuHotspot);
        assert_eq!(
            classify("nvme", Some("Composite"), 1),
            (Disk, "NVMe composite".into(), Cadence::Slow)
        );
        assert_eq!(classify("nvme", Some("Sensor 2"), 3).0, Other);
        assert_eq!(classify("drivetemp", None, 1).2, Cadence::Drive);
        assert_eq!(classify("spd5118", None, 1).0, Dram);
        assert_eq!(classify("r8169_0_100:00", None, 1).0, Other);
    }

    #[test]
    fn discovers_the_test_container_chips() {
        let (dir, roots) = fixture("hwmon");
        let inv = discover(&roots.sys);
        let find = |id: &str| inv.temps.iter().find(|t| t.id == id).unwrap();
        let tctl = find("k10temp.0000:00:18.3.temp1");
        assert_eq!(
            (tctl.kind, tctl.label.as_str()),
            (SensorKind::Cpu, "CPU Tctl")
        );
        assert_eq!(read_temp(tctl).unwrap().celsius, 54.375);
        let nvme = find("nvme.nvme0.temp1");
        assert_eq!(nvme.disk.as_deref(), Some("nvme0n1"));
        assert_eq!(nvme.label, "NVMe composite (nvme0n1)");
        let sata = find("drivetemp.0:0:0:0.temp1");
        assert_eq!(sata.disk.as_deref(), Some("sda"));
        assert_eq!(read_temp(sata).unwrap().celsius, 33.0);
        assert_eq!(find("amdgpu.0000:10:00.0.temp1").kind, SensorKind::Gpu);
        assert_eq!(find("spd5118.0-0050.temp1").kind, SensorKind::Dram);
        assert!(inv.chips.len() >= 5);
        drop(dir);
    }
}

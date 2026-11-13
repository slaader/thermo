//! Power, only where a measured source is readable, with an honest label:
//!
//! * **CPU package: RAPL** (`/sys/class/powercap/intel-rapl:N/energy_uj` named `package-N`, Intel
//!   and AMD Zen), a cumulative µJ counter → watts over the real interval (wrap at
//!   `max_energy_range_uj`), summed over packages. `psys` (platform) and the child zones (core,
//!   uncore, dram) are extra readings, never added to it. Since
//!   Linux 5.10 the counter is root-only (0400, the PLATYPUS side-channel mitigation,
//!   CVE-2020-8694); the daemon does not run as root and does not loosen that, so on current
//!   kernels CPU power is "unavailable" with exactly that reason.
//! * **GPU: amdgpu hwmon `power1_average`** (older kernels) or **`power1_input`** (µW). On a
//!   **discrete** GPU it is the GPU's own power (PPT). On an **APU** (gpu_metrics revision ≥ 2) the
//!   same sensor reports the whole package (CPU + GPU + SoC), so it is kept as an extra reading
//!   "APU package (PPT)" and the GPU value stays unavailable — never passed off as GPU power.

use super::gpu::Card;
use super::{read_i64, read_text, read_u64};
use crate::model::{Avail, PowerReading};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
struct Domain {
    energy: PathBuf,
    name: String,
    range: u64,
    /// A CPU package zone: top level (`intel-rapl:N`) **and** named `package-N`. The top-level
    /// `psys` (platform) zone and the child zones (core, uncore, dram) overlap with it and are
    /// separate readings (review round 1, finding 7).
    package: bool,
}

#[derive(Debug, Default)]
pub struct Rapl {
    domains: Vec<Domain>,
    prev: Option<(u64, Vec<Option<u64>>)>,
    /// Why the package counter cannot be read (None while readable).
    pub problem: Option<String>,
}

impl Rapl {
    pub fn discover(sys: &Path) -> Rapl {
        let base = sys.join("class/powercap");
        let mut names: Vec<String> = std::fs::read_dir(&base)
            .map(|r| {
                r.filter_map(|e| e.ok()?.file_name().into_string().ok())
                    .filter(|n| n.starts_with("intel-rapl:"))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        let domains: Vec<Domain> = names
            .iter()
            .map(|n| {
                let d = base.join(n);
                let name = super::read_trim(&d.join("name")).unwrap_or_else(|| n.clone());
                Domain {
                    energy: d.join("energy_uj"),
                    package: n.matches(':').count() == 1 && name.starts_with("package-"),
                    name,
                    range: read_u64(&d.join("max_energy_range_uj")).unwrap_or(0),
                }
            })
            .collect();
        let mut r = Rapl {
            domains,
            prev: None,
            problem: None,
        };
        if r.domains.is_empty() {
            r.problem = Some("no RAPL powercap zone (intel-rapl) on this kernel".into());
        }
        r
    }

    /// Package watts (sum of the top-level zones) and the sub-zones as extras. The first read is
    /// the baseline.
    pub fn read(&mut self, t_ns: u64) -> (Avail<PowerReading>, Vec<PowerReading>) {
        if self.domains.is_empty() {
            return (
                Avail::unavailable(self.problem.clone().unwrap_or_default()),
                vec![],
            );
        }
        let mut now = Vec::with_capacity(self.domains.len());
        for d in &self.domains {
            match read_text(&d.energy) {
                Ok(s) => now.push(s.parse::<u64>().ok()),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    self.problem = Some("the RAPL energy counter is readable by root only (Linux ≥ 5.10, PLATYPUS mitigation CVE-2020-8694); Thermo does not read it as an unprivileged service".into());
                    return (Avail::unavailable(self.problem.clone().unwrap()), vec![]);
                }
                Err(e) => {
                    self.problem = Some(format!("RAPL {}: {e}", d.energy.display()));
                    return (Avail::unavailable(self.problem.clone().unwrap()), vec![]);
                }
            }
        }
        self.problem = None;
        let prev = self.prev.replace((t_ns, now.clone()));
        let Some((pt, pv)) = prev else {
            return (Avail::unavailable("baseline (first RAPL read)"), vec![]);
        };
        let dt = t_ns.saturating_sub(pt) as f64 / 1e9;
        if dt <= 0.01 {
            return (Avail::unavailable("RAPL interval too short"), vec![]);
        }
        let mut total = 0.0;
        let mut any_top = false;
        let mut extra = vec![];
        for (i, d) in self.domains.iter().enumerate() {
            let (Some(a), Some(b)) = (pv.get(i).copied().flatten(), now[i]) else {
                continue;
            };
            let delta = if b >= a {
                b - a
            } else if d.range > a {
                d.range - a + b
            } else {
                continue;
            };
            let w = delta as f64 / 1e6 / dt;
            if !(0.0..=2000.0).contains(&w) {
                continue;
            }
            if d.package {
                total += w;
                any_top = true;
            } else {
                extra.push(PowerReading {
                    watts: w,
                    label: if d.name == "psys" {
                        "RAPL psys (platform)".to_string()
                    } else {
                        format!("RAPL {}", d.name)
                    },
                    source: "rapl".into(),
                });
            }
        }
        if !any_top {
            return (Avail::unavailable("no RAPL package zone read"), extra);
        }
        (
            Avail::Ok(PowerReading {
                watts: total,
                label: "CPU package (RAPL)".into(),
                source: "rapl".into(),
            }),
            extra,
        )
    }
}

/// GPU power of the amdgpu cards: (GPU-only power of discrete cards, extras such as the APU
/// package). µW in hwmon.
pub fn amdgpu(cards: &[Card]) -> (Avail<PowerReading>, Vec<PowerReading>) {
    let mut gpu: Option<f64> = None;
    let mut extra = vec![];
    let mut reason = None;
    for c in cards.iter().filter(|c| c.driver == "amdgpu") {
        let Some(h) = &c.hwmon else { continue };
        let uw = read_i64(&h.join("power1_average"))
            .filter(|v| *v > 0)
            .or_else(|| read_i64(&h.join("power1_input")));
        let Some(w) = uw
            .map(|v| v as f64 / 1e6)
            .filter(|w| (0.0..=1500.0).contains(w))
        else {
            continue;
        };
        match c.integrated() {
            Some(false) => *gpu.get_or_insert(0.0) += w,
            Some(true) => {
                extra.push(PowerReading {
                    watts: w,
                    label: "APU package (PPT)".into(),
                    source: "amdgpu".into(),
                });
                reason = Some("integrated GPU: amdgpu's PPT is the whole APU package (CPU + GPU + SoC), not GPU power");
            }
            None => {
                extra.push(PowerReading {
                    watts: w,
                    label: format!("{} PPT (scope unknown)", c.name),
                    source: "amdgpu".into(),
                });
                reason = Some(
                    "amdgpu gpu_metrics not readable: cannot tell GPU power from APU package power",
                );
            }
        }
    }
    match gpu {
        Some(w) => (
            Avail::Ok(PowerReading {
                watts: w,
                label: "GPU (PPT)".into(),
                source: "amdgpu".into(),
            }),
            extra,
        ),
        None => (
            Avail::unavailable(reason.unwrap_or("no GPU power sensor (amdgpu hwmon power1)")),
            extra,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::collector::tests::fixture;

    #[test]
    fn rapl_rate_wrap_and_permission() {
        let (dir, roots) = fixture("rapl");
        let z = roots.sys.join("class/powercap/intel-rapl:0");
        let mut r = Rapl::discover(&roots.sys);
        std::fs::write(z.join("energy_uj"), "1000000\n").unwrap();
        assert!(r
            .read(1_000_000_000)
            .0
            .reason()
            .unwrap()
            .contains("baseline"));
        std::fs::write(z.join("energy_uj"), "51000000\n").unwrap();
        let (p, _) = r.read(2_000_000_000);
        assert!((p.ok().unwrap().watts - 50.0).abs() < 1e-9);
        // Wrap at max_energy_range_uj (100 J): 99 J → 1 J over 1 s = 2 W.
        std::fs::write(z.join("energy_uj"), "99000000\n").unwrap();
        r.read(3_000_000_000);
        std::fs::write(z.join("energy_uj"), "1000000\n").unwrap();
        let (p, _) = r.read(4_000_000_000);
        assert!((p.ok().unwrap().watts - 2.0).abs() < 1e-9);
        // Root-only counter (0400 since Linux 5.10): unavailable with that reason, never 0 W.
        if unsafe { libc::geteuid() } != 0 {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(z.join("energy_uj"), std::fs::Permissions::from_mode(0o000))
                .unwrap();
            let (p, _) = r.read(5_000_000_000);
            assert!(p.reason().unwrap().contains("root only"), "{p:?}");
        }
        drop(dir);
    }

    /// Review round 1, finding 7: only `package-N` zones are CPU-package energy; the top-level
    /// `psys` platform zone and child zones are separate readings, never summed into it.
    #[test]
    fn psys_and_children_are_not_cpu_package_power() {
        let (dir, roots) = fixture("rapl-psys");
        let base = roots.sys.join("class/powercap");
        let zone = |n: &str, name: &str| {
            let z = base.join(n);
            std::fs::create_dir_all(&z).unwrap();
            std::fs::write(z.join("name"), format!("{name}\n")).unwrap();
            std::fs::write(z.join("max_energy_range_uj"), "1000000000\n").unwrap();
            std::fs::write(z.join("energy_uj"), "0\n").unwrap();
            z
        };
        // The fixture already has intel-rapl:0 = package-0.
        let p0 = base.join("intel-rapl:0");
        let p1 = zone("intel-rapl:1", "package-1");
        let psys = zone("intel-rapl:2", "psys");
        let core = zone("intel-rapl:0:0", "core");
        let mut r = Rapl::discover(&roots.sys);
        assert!(r
            .read(1_000_000_000)
            .0
            .reason()
            .unwrap()
            .contains("baseline"));
        for (z, uj) in [
            (&p0, 50_000_000),
            (&p1, 30_000_000),
            (&psys, 75_000_000),
            (&core, 10_000_000),
        ] {
            std::fs::write(z.join("energy_uj"), format!("{uj}\n")).unwrap();
        }
        let (cpu, extra) = r.read(2_000_000_000);
        let cpu = cpu.ok().expect("package power");
        assert!(
            (cpu.watts - 80.0).abs() < 1e-9,
            "package-0 + package-1 only: {cpu:?}"
        );
        let find = |l: &str| extra.iter().find(|x| x.label.contains(l)).map(|x| x.watts);
        assert_eq!(find("psys").map(|w| w.round()), Some(75.0), "{extra:?}");
        assert_eq!(find("core").map(|w| w.round()), Some(10.0), "{extra:?}");
        drop(dir);
    }

    #[test]
    fn apu_ppt_is_never_gpu_power() {
        let (dir, roots) = fixture("apu-power");
        let cards = crate::linux::gpu::discover(&roots.sys, &roots.share);
        let (gpu, extra) = amdgpu(&cards);
        assert!(gpu.reason().unwrap().contains("whole APU package"));
        assert_eq!(extra.len(), 1);
        assert!((extra[0].watts - 53.086).abs() < 1e-9);
        drop(dir);
    }
}

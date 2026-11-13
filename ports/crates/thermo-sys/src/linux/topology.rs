//! Host description from sysfs/procfs: CPUs measured in `/proc/stat` (dense ids in kernel order),
//! their cores, SMT siblings and L3 domains (one display group per CCD on Ryzen), hybrid
//! performance/efficiency classes (Intel `cpu_core`/`cpu_atom`), machine model, OS name.
//!
//! In an LXC/Incus container lxcfs shows only the CPUs the container may use (e.g. `cpu0 cpu6 cpu11
//! cpu21` of a 24-thread host): the dense ids are positions in that list, the groups still come from
//! each CPU's own L3 list, so the four CPUs of the test container form "CCD 0" (cpu0) and "CCD 1"
//! (cpu6, cpu11, cpu21).

use super::parse::{cpu_list, cpuinfo, os_release};
use super::{read_trim, Roots};
use crate::model::{CoreGroup, HostTopology, LogicalCpu};
use std::collections::{BTreeMap, BTreeSet};

/// Extra facts for diagnostics and `thermo status`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostExtra {
    pub kernel: Option<String>,
    pub os_id: Option<String>,
    pub os_version_id: Option<String>,
    /// Kernel CPU number of each dense id.
    pub kernel_ids: Vec<u32>,
    /// `/sys/devices/system/cpu/possible` count (the host's CPUs; more than measured in a container).
    pub possible_cpus: Option<u32>,
}

fn junk(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    l.is_empty()
        || l.contains("to be filled")
        || l == "system product name"
        || l == "system manufacturer"
        || l == "default string"
        || l == "not applicable"
        || l == "o.e.m."
        || l == "none"
}

fn dmi(roots: &Roots, a: &str, b: &str) -> Option<String> {
    let d = roots.sys.join("class/dmi/id");
    let parts: Vec<String> = [a, b]
        .iter()
        .filter_map(|f| read_trim(&d.join(f)))
        .filter(|s| !junk(s))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// `size` of a cache index ("32768K", "1M") in bytes.
fn cache_bytes(s: &str) -> Option<u64> {
    let s = s.trim();
    let (n, mul) = match s.chars().last()? {
        'K' => (&s[..s.len() - 1], 1024),
        'M' => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s, 1),
    };
    n.parse::<u64>().ok().map(|v| v * mul)
}

/// L3 of one kernel CPU: (shared kernel CPU list, size).
fn l3(roots: &Roots, k: u32) -> Option<(Vec<u32>, Option<u64>)> {
    let base = roots.sys.join(format!("devices/system/cpu/cpu{k}/cache"));
    for i in 0..8 {
        let idx = base.join(format!("index{i}"));
        if read_trim(&idx.join("level")).as_deref() == Some("3") {
            let list = cpu_list(&read_trim(&idx.join("shared_cpu_list"))?);
            return Some((
                list,
                read_trim(&idx.join("size")).and_then(|s| cache_bytes(&s)),
            ));
        }
    }
    None
}

pub fn host_name(roots: &Roots) -> String {
    read_trim(&roots.proc_.join("sys/kernel/hostname"))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let mut buf = [0u8; 256];
            (unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0)
                .then(|| {
                    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
                    String::from_utf8_lossy(&buf[..n]).into_owned()
                })
        })
        .unwrap_or_else(|| "linux".into())
}

/// "Debian GNU/Linux 13 (trixie)" (`PRETTY_NAME`), so a Mac classifies the host as Linux
/// (`HostPlatform.classify` looks for "linux").
pub fn os_name(roots: &Roots) -> (String, BTreeMap<String, String>) {
    let text = std::fs::read_to_string(roots.etc.join("os-release"))
        .or_else(|_| std::fs::read_to_string(roots.etc.join("../usr/lib/os-release")))
        .unwrap_or_default();
    let o = os_release(&text);
    let mut name = o
        .get("PRETTY_NAME")
        .cloned()
        .or_else(|| o.get("NAME").cloned())
        .unwrap_or_else(|| "Linux".into());
    if !name.to_ascii_lowercase().contains("linux") {
        // e.g. "Ubuntu 24.04.1 LTS": keep the distribution's wording, say it is Linux.
        name = format!("{name} (Linux)");
    }
    (name.chars().take(160).collect(), o)
}

/// Topology of the measured CPUs (`kernel_ids`, ascending, as in `/proc/stat`).
pub fn read(roots: &Roots, kernel_ids: &[u32]) -> (HostTopology, HostExtra) {
    let cpu_dir = roots.sys.join("devices/system/cpu");
    let dense: BTreeMap<u32, u32> = kernel_ids
        .iter()
        .enumerate()
        .map(|(i, k)| (*k, i as u32))
        .collect();
    // Hybrid classes (Intel): the PMU device lists of the performance and efficiency cores.
    let p_cores = read_trim(&roots.sys.join("devices/cpu_core/cpus")).map(|s| cpu_list(&s));
    let e_cores = read_trim(&roots.sys.join("devices/cpu_atom/cpus")).map(|s| cpu_list(&s));
    let hybrid =
        matches!((&p_cores, &e_cores), (Some(p), Some(e)) if !p.is_empty() && !e.is_empty());
    // L3 domains, ordered by their lowest kernel CPU.
    let mut l3s: Vec<(Vec<u32>, Option<u64>)> = vec![];
    let mut l3_of: BTreeMap<u32, usize> = BTreeMap::new();
    for &k in kernel_ids {
        if let Some((list, size)) = l3(roots, k) {
            let idx = match l3s.iter().position(|(l, _)| *l == list) {
                Some(i) => i,
                None => {
                    l3s.push((list, size));
                    l3s.len() - 1
                }
            };
            l3_of.insert(k, idx);
        }
    }
    let mut order: Vec<usize> = (0..l3s.len()).collect();
    order.sort_by_key(|i| l3s[*i].0.first().copied().unwrap_or(u32::MAX));
    let rank: BTreeMap<usize, u32> = order
        .iter()
        .enumerate()
        .map(|(r, i)| (*i, r as u32))
        .collect();
    let mut cores: BTreeMap<(i64, i64), u32> = BTreeMap::new();
    let mut cpus = Vec::with_capacity(kernel_ids.len());
    for (i, &k) in kernel_ids.iter().enumerate() {
        let t = cpu_dir.join(format!("cpu{k}/topology"));
        let core_id = read_trim(&t.join("core_id"))
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(k as i64);
        let pkg = read_trim(&t.join("physical_package_id"))
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let n = cores.len() as u32;
        let core = *cores.entry((pkg, core_id)).or_insert(n);
        let mut siblings: Vec<u32> = read_trim(&t.join("thread_siblings_list"))
            .or_else(|| read_trim(&t.join("core_cpus_list")))
            .map(|s| cpu_list(&s))
            .unwrap_or_else(|| vec![k])
            .into_iter()
            .filter_map(|s| dense.get(&s).copied())
            .collect();
        if !siblings.contains(&(i as u32)) {
            siblings.push(i as u32);
        }
        siblings.sort_unstable();
        let efficiency_class = if hybrid {
            u8::from(p_cores.as_ref().is_some_and(|p| p.contains(&k)))
        } else {
            0
        };
        cpus.push(LogicalCpu {
            id: i as u32,
            group: 0,
            number: (k % 256) as u8,
            core,
            smt_siblings: siblings,
            efficiency_class,
            l3_domain: l3_of.get(&k).map(|d| rank[d]),
        });
    }
    let (cpu_name, vendor) =
        cpuinfo(&std::fs::read_to_string(roots.proc_.join("cpuinfo")).unwrap_or_default());
    let amd = vendor.as_deref() == Some("AuthenticAMD");
    let n = kernel_ids.len() as u32;
    let physical = |ids: &[u32]| -> u32 {
        ids.iter()
            .map(|i| cpus[*i as usize].core)
            .collect::<BTreeSet<_>>()
            .len() as u32
    };
    let mut groups = vec![];
    if hybrid {
        for (name, kind, class) in [
            ("Performance", "performance", 1u8),
            ("Efficiency", "efficiency", 0u8),
        ] {
            let ids: Vec<u32> = cpus
                .iter()
                .filter(|c| c.efficiency_class == class)
                .map(|c| c.id)
                .collect();
            if !ids.is_empty() {
                groups.push(CoreGroup {
                    name: name.into(),
                    kind: kind.into(),
                    physical_cores: physical(&ids),
                    ids,
                    l3_bytes: None,
                });
            }
        }
    } else if l3s.len() > 1 && l3_of.len() == kernel_ids.len() {
        for (r, i) in order.iter().enumerate() {
            let ids: Vec<u32> = cpus
                .iter()
                .filter(|c| c.l3_domain == Some(r as u32))
                .map(|c| c.id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            let (name, kind) = if amd {
                (format!("CCD {r}"), "ccd")
            } else {
                (format!("Cluster {r}"), "l3")
            };
            groups.push(CoreGroup {
                name,
                kind: kind.into(),
                physical_cores: physical(&ids),
                ids,
                l3_bytes: l3s[*i].1,
            });
        }
    }
    if groups.is_empty() {
        let ids: Vec<u32> = (0..n).collect();
        groups.push(CoreGroup {
            name: "CPU".into(),
            kind: "all".into(),
            physical_cores: physical(&ids),
            ids,
            l3_bytes: l3s.first().and_then(|l| l.1),
        });
    }
    let (os, rel) = os_name(roots);
    let mem_total = std::fs::read_to_string(roots.proc_.join("meminfo"))
        .ok()
        .map(|t| super::parse::meminfo(&t))
        .and_then(|m| m.get("MemTotal").copied())
        .unwrap_or(0)
        * 1024;
    let model = dmi(roots, "sys_vendor", "product_name").or_else(|| {
        read_trim(&roots.proc_.join("device-tree/model"))
            .map(|s| s.trim_end_matches('\0').to_string())
            .filter(|s| !junk(s))
    });
    let topo = HostTopology {
        host_name: host_name(roots),
        model,
        board: dmi(roots, "board_vendor", "board_name"),
        cpu_name: cpu_name.unwrap_or_else(|| "CPU".into()),
        cpu_vendor: vendor,
        os_name: os,
        os_version: String::new(),
        os_build: 0,
        logical_cpus: n,
        physical_cores: cores.len() as u32,
        processor_groups: 1,
        memory_total: mem_total,
        page_size: super::page_size(),
        cpus,
        groups,
    };
    let extra = HostExtra {
        kernel: read_trim(&roots.proc_.join("sys/kernel/osrelease")),
        os_id: rel.get("ID").cloned(),
        os_version_id: rel.get("VERSION_ID").cloned(),
        kernel_ids: kernel_ids.to_vec(),
        possible_cpus: read_trim(&cpu_dir.join("possible")).map(|s| cpu_list(&s).len() as u32),
    };
    (topo, extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::collector::tests::fixture;

    #[test]
    fn container_cpus_form_two_ccds() {
        let (dir, roots) = fixture("topo");
        let (t, x) = read(&roots, &[0, 6, 11, 21]);
        assert_eq!(t.logical_cpus, 4);
        assert_eq!(t.os_name, "Debian GNU/Linux 13 (trixie)");
        assert_eq!(t.cpu_name, "AMD Ryzen 9 7900 12-Core Processor");
        let names: Vec<(&str, Vec<u32>)> = t
            .groups
            .iter()
            .map(|g| (g.name.as_str(), g.ids.clone()))
            .collect();
        assert_eq!(names, vec![("CCD 0", vec![0]), ("CCD 1", vec![1, 2, 3])]);
        assert_eq!(t.groups[1].l3_bytes, Some(32 << 20));
        assert_eq!(x.kernel_ids, vec![0, 6, 11, 21]);
        assert_eq!(t.cpus[2].l3_domain, Some(1));
        assert_eq!(
            t.model.as_deref(),
            Some("Micro-Star International Co., Ltd. MS-7E26")
        );
        assert_eq!(t.memory_total, 4 << 30);
        drop(dir);
    }

    #[test]
    fn smt_siblings_are_dense_and_single_l3_is_one_group() {
        let (dir, roots) = fixture("topo-smt");
        // Two cores with two threads each, one L3, siblings 0+2 and 1+3.
        let cpu = roots.sys.join("devices/system/cpu");
        for k in 0..4u32 {
            let t = cpu.join(format!("cpu{k}/topology"));
            std::fs::create_dir_all(&t).unwrap();
            std::fs::write(t.join("core_id"), format!("{}\n", k % 2)).unwrap();
            std::fs::write(
                t.join("thread_siblings_list"),
                if k % 2 == 0 { "0,2\n" } else { "1,3\n" },
            )
            .unwrap();
            let c = cpu.join(format!("cpu{k}/cache/index3"));
            std::fs::create_dir_all(&c).unwrap();
            std::fs::write(c.join("level"), "3\n").unwrap();
            std::fs::write(c.join("shared_cpu_list"), "0-3\n").unwrap();
        }
        let (t, _) = read(&roots, &[0, 1, 2, 3]);
        assert_eq!(t.physical_cores, 2);
        assert_eq!(t.cpus[2].smt_siblings, vec![0, 2]);
        assert_eq!(t.groups.len(), 1);
        assert_eq!(t.groups[0].name, "CPU");
        drop(dir);
    }
}

//! Byte-level decoders for the Windows system information structures the collectors read
//! (`NtQuerySystemInformation`, `GetLogicalProcessorInformationEx`). Kept OS-neutral and tested on
//! synthetic buffers; the Windows back end only performs the calls. Offsets are for 64-bit Windows
//! (the only supported target) and are the documented/ntdll-public layouts.

use crate::model::{CoreLoad, CpuLoad, CpuTimes};

pub fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes(s.try_into().unwrap()))
}
pub fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}
pub fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8)
        .map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}
pub fn i64_at(b: &[u8], o: usize) -> Option<i64> {
    u64_at(b, o).map(|v| v as i64)
}

/// FILETIME epoch (1601) to Unix epoch, in 100 ns units.
pub const FILETIME_UNIX_DIFF: u64 = 116_444_736_000_000_000;

/// Whether an action must be refused as touching a critical process, from `IsProcessCritical` on
/// the action's handle: only a process known **not** to be critical may be ended, closed or
/// suspended; a failed query refuses (review round 1: the name list alone does not cover every
/// critical process, e.g. the svchost instances of RPCSS / DcomLaunch).
pub fn refuse_as_critical(is_critical: Option<bool>) -> bool {
    is_critical != Some(false)
}

/// `STILL_ACTIVE` (259): what `GetExitCodeProcess` reports for a running process.
pub const STILL_ACTIVE: u32 = 259;

/// Whether a process whose handle may not be waited on has exited, from its exit code and whether
/// the live process list (`SystemProcessInformation`) still has it: a process may itself exit with
/// 259, and an exited process is no longer listed even while its object stays open.
pub fn exited_by_code(exit_code: u32, listed: bool) -> bool {
    exit_code != STILL_ACTIVE || !listed
}

/// FILETIME (100 ns since 1601) to Unix microseconds; 0 stays 0 (Idle has no creation time).
pub fn filetime_to_unix_us(ft: u64) -> u64 {
    if ft <= FILETIME_UNIX_DIFF {
        0
    } else {
        (ft - FILETIME_UNIX_DIFF) / 10
    }
}

// ---------------------------------------------------------------------------------------------
// SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION (class 8): 48 bytes per logical CPU
// ---------------------------------------------------------------------------------------------

pub const SPPI_SIZE: usize = 48;

/// Decodes the array; KernelTime includes IdleTime on Windows, so it is subtracted here.
pub fn parse_processor_performance(b: &[u8]) -> Vec<CpuTimes> {
    b.chunks_exact(SPPI_SIZE)
        .map(|c| {
            let idle = u64_at(c, 0).unwrap();
            let kernel = u64_at(c, 8).unwrap();
            let user = u64_at(c, 16).unwrap();
            let dpc = u64_at(c, 24).unwrap();
            let interrupt = u64_at(c, 32).unwrap();
            CpuTimes {
                idle_ns: idle.saturating_mul(100),
                kernel_ns: kernel.saturating_sub(idle).saturating_mul(100),
                user_ns: user.saturating_mul(100),
                dpc_ns: dpc.saturating_mul(100),
                interrupt_ns: interrupt.saturating_mul(100),
                interrupts: u32_at(c, 40).unwrap(),
            }
        })
        .collect()
}

/// Per-CPU load between two cumulative reads. A CPU whose counters went backwards (or did not move)
/// yields `None` for the whole result rather than a fabricated value.
pub fn cpu_load(prev: &[CpuTimes], cur: &[CpuTimes]) -> Option<CpuLoad> {
    if prev.len() != cur.len() || cur.is_empty() {
        return None;
    }
    let mut cores = Vec::with_capacity(cur.len());
    let (
        mut sum_busy,
        mut sum_user,
        mut sum_kernel,
        mut sum_dpc,
        mut sum_irq,
        mut sum_idle,
        mut sum_total,
    ) = (0u128, 0u128, 0u128, 0u128, 0u128, 0u128, 0u128);
    for (i, (p, c)) in prev.iter().zip(cur).enumerate() {
        let idle = c.idle_ns.checked_sub(p.idle_ns)?;
        let kernel = c.kernel_ns.checked_sub(p.kernel_ns)?;
        let user = c.user_ns.checked_sub(p.user_ns)?;
        let dpc = c.dpc_ns.saturating_sub(p.dpc_ns);
        let irq = c.interrupt_ns.saturating_sub(p.interrupt_ns);
        let total = idle + kernel + user;
        if total == 0 {
            return None;
        }
        let pure_kernel = kernel.saturating_sub(dpc + irq);
        let pct = |v: u64| v as f64 * 100.0 / total as f64;
        cores.push(CoreLoad {
            id: i as u32,
            busy: pct(kernel + user),
            user: pct(user),
            kernel: pct(pure_kernel),
            dpc: pct(dpc.min(kernel)),
            interrupt: pct(irq.min(kernel)),
            idle: pct(idle),
        });
        sum_busy += (kernel + user) as u128;
        sum_user += user as u128;
        sum_kernel += pure_kernel as u128;
        sum_dpc += dpc.min(kernel) as u128;
        sum_irq += irq.min(kernel) as u128;
        sum_idle += idle as u128;
        sum_total += total as u128;
    }
    let pct = |v: u128| v as f64 * 100.0 / sum_total as f64;
    let busiest = cores
        .iter()
        .max_by(|a, b| {
            a.busy
                .partial_cmp(&b.busy)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|c| c.id);
    Some(CpuLoad {
        total: CoreLoad {
            id: u32::MAX,
            busy: pct(sum_busy),
            user: pct(sum_user),
            kernel: pct(sum_kernel),
            dpc: pct(sum_dpc),
            interrupt: pct(sum_irq),
            idle: pct(sum_idle),
        },
        cores,
        busiest,
    })
}

// ---------------------------------------------------------------------------------------------
// SYSTEM_PROCESS_INFORMATION (class 5), x64: 0x100 bytes + SYSTEM_THREAD_INFORMATION[0x50]
// ---------------------------------------------------------------------------------------------

pub const SPI_SIZE: usize = 0x100;
pub const STI_SIZE: usize = 0x50;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawProcess {
    pub pid: u32,
    pub parent_pid: u32,
    pub session: u32,
    /// FILETIME of creation (100 ns since 1601).
    pub create_time: u64,
    pub user_100ns: u64,
    pub kernel_100ns: u64,
    pub cycle_time: u64,
    pub name: String,
    pub threads: u32,
    pub handles: u32,
    pub private_working_set: u64,
    pub working_set: u64,
    pub private_bytes: u64,
    pub virtual_size: u64,
    /// (thread id) of each thread, when requested.
    pub thread_ids: Vec<u32>,
    /// Every thread waits with reason `Suspended` (NtSuspendProcess / a debugger / a frozen UWP app),
    /// the way Task Manager shows "Suspended". Only when threads were requested; false otherwise.
    pub suspended: bool,
}

/// `KTHREAD_STATE::Waiting` and `KWAIT_REASON::Suspended`.
const THREAD_WAITING: u32 = 5;
const WAIT_SUSPENDED: u32 = 5;

/// Walks the NextEntryOffset chain. `base` is the address the buffer had when the kernel filled it
/// (ImageName.Buffer is an absolute pointer into the same buffer).
pub fn parse_process_information(
    b: &[u8],
    base: usize,
    with_threads: bool,
) -> Result<Vec<RawProcess>, String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let e = b.get(offset..).ok_or("entry offset out of range")?;
        if e.len() < SPI_SIZE {
            return Err(format!("truncated entry at {offset}"));
        }
        let next = u32_at(e, 0x00).unwrap() as usize;
        let threads = u32_at(e, 0x04).unwrap();
        let name_len = u16_at(e, 0x38).unwrap() as usize;
        let name_ptr = u64_at(e, 0x40).unwrap() as usize;
        let name = if name_len == 0 || name_ptr == 0 {
            String::new()
        } else {
            let start = name_ptr
                .checked_sub(base)
                .ok_or("image name pointer before buffer")?;
            let raw = b
                .get(start..start + name_len)
                .ok_or("image name out of range")?;
            let wide: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&wide)
        };
        let pid = u64_at(e, 0x50).unwrap() as u32;
        let mut p = RawProcess {
            pid,
            parent_pid: u64_at(e, 0x58).unwrap() as u32,
            session: u32_at(e, 0x64).unwrap(),
            create_time: i64_at(e, 0x20).unwrap().max(0) as u64,
            user_100ns: i64_at(e, 0x28).unwrap().max(0) as u64,
            kernel_100ns: i64_at(e, 0x30).unwrap().max(0) as u64,
            cycle_time: u64_at(e, 0x18).unwrap(),
            name: if pid == 0 && name.is_empty() {
                "Idle".to_string()
            } else {
                name
            },
            threads,
            handles: u32_at(e, 0x60).unwrap(),
            private_working_set: i64_at(e, 0x08).unwrap().max(0) as u64,
            working_set: u64_at(e, 0x90).unwrap(),
            private_bytes: u64_at(e, 0xB8).unwrap(),
            virtual_size: u64_at(e, 0x78).unwrap(),
            thread_ids: Vec::new(),
            suspended: false,
        };
        if with_threads {
            let needed = SPI_SIZE + threads as usize * STI_SIZE;
            if e.len() < needed || (next != 0 && next < needed) {
                return Err(format!("thread array of pid {pid} out of range"));
            }
            let mut all_suspended = threads > 0;
            for t in 0..threads as usize {
                let ti = &e[SPI_SIZE + t * STI_SIZE..];
                // ClientId { UniqueProcess @0x28, UniqueThread @0x30 }, ThreadState @0x44, WaitReason @0x48
                p.thread_ids.push(u64_at(ti, 0x30).unwrap() as u32);
                all_suspended &= u32_at(ti, 0x44).unwrap() == THREAD_WAITING
                    && u32_at(ti, 0x48).unwrap() == WAIT_SUSPENDED;
            }
            p.suspended = all_suspended;
        }
        out.push(p);
        if next == 0 {
            break;
        }
        offset = offset.checked_add(next).ok_or("offset overflow")?;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// SYSTEM_PAGEFILE_INFORMATION (class 18), x64: 32 bytes + name
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFile {
    pub total_pages: u64,
    pub in_use_pages: u64,
    pub peak_pages: u64,
}

pub fn parse_pagefiles(b: &[u8]) -> Vec<PageFile> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    if b.len() < 32 {
        return out;
    }
    while let Some(e) = b.get(offset..offset + 32) {
        out.push(PageFile {
            total_pages: u32_at(e, 4).unwrap() as u64,
            in_use_pages: u32_at(e, 8).unwrap() as u64,
            peak_pages: u32_at(e, 12).unwrap() as u64,
        });
        let next = u32_at(e, 0).unwrap() as usize;
        if next == 0 {
            break;
        }
        offset += next;
    }
    out
}

// ---------------------------------------------------------------------------------------------
// GetLogicalProcessorInformationEx(RelationAll)
// ---------------------------------------------------------------------------------------------

/// (processor group, affinity mask)
pub type GroupMasks = Vec<(u16, u64)>;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawTopology {
    /// (flags, efficiency class, masks)
    pub cores: Vec<(u8, u8, GroupMasks)>,
    /// (level, type, size bytes, masks)
    pub caches: Vec<(u8, u32, u32, GroupMasks)>,
    /// (maximum, active, active mask) per processor group
    pub groups: Vec<(u8, u8, u64)>,
    pub packages: usize,
}

pub fn parse_slpi(b: &[u8]) -> Result<RawTopology, String> {
    let mut t = RawTopology::default();
    let mut o = 0usize;
    while o < b.len() {
        let rel = u32_at(b, o).ok_or("truncated header")?;
        let size = u32_at(b, o + 4).ok_or("truncated header")? as usize;
        if size < 8 || o + size > b.len() {
            return Err(format!("bad entry size {size} at {o}"));
        }
        let e = &b[o..o + size];
        let masks = |count_at: usize, first: usize| -> Result<GroupMasks, String> {
            let n = u16_at(e, count_at).ok_or("mask count")? as usize;
            (0..n.max(1))
                .map(|i| {
                    let m = first + i * 16;
                    Ok((
                        u16_at(e, m + 8).ok_or("group")?,
                        u64_at(e, m).ok_or("mask")?,
                    ))
                })
                .collect()
        };
        match rel {
            0 => t.cores.push((e[8], e[9], masks(30, 32)?)),
            2 => t.caches.push((
                e[8],
                u32_at(e, 16).ok_or("cache type")?,
                u32_at(e, 12).ok_or("cache size")?,
                masks(38, 40)?,
            )),
            3 => t.packages += 1,
            4 => {
                let active = u16_at(e, 10).ok_or("group count")? as usize;
                for g in 0..active {
                    let gi = 32 + g * 48;
                    t.groups.push((
                        *e.get(gi).ok_or("group info")?,
                        *e.get(gi + 1).ok_or("group info")?,
                        u64_at(e, gi + 40).ok_or("group mask")?,
                    ));
                }
            }
            _ => {}
        }
        o += size;
    }
    Ok(t)
}

/// Builds dense logical CPU ids and display groups.
pub fn build_topology(
    raw: &RawTopology,
    cpu_name: &str,
) -> (Vec<crate::model::LogicalCpu>, Vec<crate::model::CoreGroup>) {
    use crate::model::{CoreGroup, LogicalCpu};
    // Dense id = sum of active counts of the preceding groups + rank of the bit in the group's mask,
    // which is the order of NtQuerySystemInformation arrays and of ETW ProcessorIndex.
    let groups: Vec<(u8, u8, u64)> = if raw.groups.is_empty() {
        let mask = raw
            .cores
            .iter()
            .flat_map(|c| c.2.iter())
            .filter(|m| m.0 == 0)
            .fold(0u64, |a, m| a | m.1);
        vec![(64, mask.count_ones() as u8, mask)]
    } else {
        raw.groups.clone()
    };
    let mut base = Vec::new();
    let mut acc = 0u32;
    for g in &groups {
        base.push(acc);
        acc += g.2.count_ones();
    }
    let dense = |group: u16, bit: u32| -> Option<u32> {
        let g = groups.get(group as usize)?;
        if g.2 & (1u64 << bit) == 0 {
            return None;
        }
        let below = g.2 & ((1u64 << bit) - 1);
        Some(base[group as usize] + below.count_ones())
    };
    let ids_of = |masks: &[(u16, u64)]| -> Vec<u32> {
        let mut v: Vec<u32> = masks
            .iter()
            .flat_map(|&(g, m)| {
                (0..64u32)
                    .filter(move |b| m & (1u64 << b) != 0)
                    .map(move |b| (g, b))
            })
            .filter_map(|(g, b)| dense(g, b))
            .collect();
        v.sort_unstable();
        v
    };
    let mut cpus: Vec<LogicalCpu> = (0..acc)
        .map(|id| LogicalCpu {
            id,
            ..Default::default()
        })
        .collect();
    for g in 0..groups.len() {
        for bit in 0..64u32 {
            if let Some(id) = dense(g as u16, bit) {
                cpus[id as usize].group = g as u16;
                cpus[id as usize].number = bit as u8;
            }
        }
    }
    let mut cores: Vec<(u8, Vec<u32>)> = raw.cores.iter().map(|c| (c.1, ids_of(&c.2))).collect();
    cores.sort_by_key(|c| c.1.first().copied().unwrap_or(u32::MAX));
    for (core, (eff, ids)) in cores.iter().enumerate() {
        for &id in ids {
            let cpu = &mut cpus[id as usize];
            cpu.core = core as u32;
            cpu.smt_siblings = ids.clone();
            cpu.efficiency_class = *eff;
        }
    }
    let mut l3: Vec<(u32, Vec<u32>)> = raw
        .caches
        .iter()
        .filter(|c| c.0 == 3 && (c.1 == 0 || c.1 == 3))
        .map(|c| (c.2, ids_of(&c.3)))
        .collect();
    l3.sort_by_key(|c| c.1.first().copied().unwrap_or(u32::MAX));
    l3.dedup_by(|a, b| a.1 == b.1);
    for (d, (_, ids)) in l3.iter().enumerate() {
        for &id in ids {
            cpus[id as usize].l3_domain = Some(d as u32);
        }
    }
    let physical = |ids: &[u32]| -> u32 {
        let mut c: Vec<u32> = ids.iter().map(|&i| cpus[i as usize].core).collect();
        c.sort_unstable();
        c.dedup();
        c.len() as u32
    };
    let amd = cpu_name.to_ascii_lowercase().contains("amd");
    let classes: std::collections::BTreeSet<u8> = cpus.iter().map(|c| c.efficiency_class).collect();
    let mut out = Vec::new();
    if l3.len() > 1 && classes.len() <= 1 {
        for (d, (size, ids)) in l3.iter().enumerate() {
            out.push(CoreGroup {
                name: if amd {
                    format!("CCD {d}")
                } else {
                    format!("Cluster {d}")
                },
                kind: if amd { "ccd".into() } else { "l3".into() },
                ids: ids.clone(),
                physical_cores: physical(ids),
                l3_bytes: Some(*size as u64),
            });
        }
    } else if classes.len() > 1 {
        let hi = *classes.iter().next_back().unwrap();
        for class in classes.iter().rev() {
            let ids: Vec<u32> = cpus
                .iter()
                .filter(|c| c.efficiency_class == *class)
                .map(|c| c.id)
                .collect();
            let (name, kind) = if *class == hi {
                ("Performance", "performance")
            } else {
                ("Efficiency", "efficiency")
            };
            out.push(CoreGroup {
                name: name.into(),
                kind: kind.into(),
                physical_cores: physical(&ids),
                ids,
                l3_bytes: None,
            });
        }
    } else {
        let ids: Vec<u32> = cpus.iter().map(|c| c.id).collect();
        out.push(CoreGroup {
            name: "CPU".into(),
            kind: "all".into(),
            physical_cores: physical(&ids),
            ids,
            l3_bytes: l3.first().map(|c| c.0 as u64),
        });
    }
    (cpus, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review round 1, finding 6: only a process known not to be critical may be ended or stopped;
    /// a failed query refuses.
    #[test]
    fn critical_check_fails_closed() {
        assert!(!refuse_as_critical(Some(false)));
        assert!(refuse_as_critical(Some(true)));
        assert!(refuse_as_critical(None));
    }

    /// Review round 1, finding 4: exit code 259 alone is not "running".
    #[test]
    fn still_active_needs_the_live_list_too() {
        assert!(!exited_by_code(STILL_ACTIVE, true));
        assert!(exited_by_code(STILL_ACTIVE, false), "exited with 259");
        assert!(exited_by_code(0, true));
        assert!(exited_by_code(1, false));
    }

    #[test]
    fn filetime_conversion() {
        assert_eq!(filetime_to_unix_us(0), 0);
        // 2026-11-11T00:00:00Z = 1794355200 s
        let ft = FILETIME_UNIX_DIFF + 1_794_355_200u64 * 10_000_000 + 1234567;
        assert_eq!(filetime_to_unix_us(ft), 1_794_355_200_000_000 + 123_456);
    }

    fn sppi(idle: u64, kernel: u64, user: u64, dpc: u64, irq: u64) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [idle, kernel, user, dpc, irq] {
            b.extend(v.to_le_bytes());
        }
        b.extend(7u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b
    }

    #[test]
    fn processor_performance_and_load() {
        let mut a = sppi(100, 150, 10, 2, 1);
        a.extend(sppi(1000, 1000, 0, 0, 0));
        let mut b = sppi(160, 230, 30, 4, 2); // idle +60, kernel(incl idle) +80 → +20, user +20
        b.extend(sppi(1100, 1100, 0, 0, 0)); // fully idle
        let p = parse_processor_performance(&a);
        let c = parse_processor_performance(&b);
        assert_eq!(
            p[0],
            CpuTimes {
                idle_ns: 10_000,
                kernel_ns: 5_000,
                user_ns: 1_000,
                dpc_ns: 200,
                interrupt_ns: 100,
                interrupts: 7
            }
        );
        let l = cpu_load(&p, &c).unwrap();
        assert!((l.cores[0].busy - 40.0).abs() < 1e-9);
        assert!((l.cores[0].user - 20.0).abs() < 1e-9);
        assert!((l.cores[0].dpc - 2.0).abs() < 1e-9);
        assert!((l.cores[0].interrupt - 1.0).abs() < 1e-9);
        assert!((l.cores[0].kernel - 17.0).abs() < 1e-9);
        assert!((l.cores[1].busy).abs() < 1e-9);
        assert!((l.total.busy - 40.0 * 100.0 / 200.0).abs() < 1e-9);
        assert_eq!(l.busiest, Some(0));
        assert!(
            cpu_load(&c, &p).is_none(),
            "counters going backwards are not a measurement"
        );
        assert!(
            cpu_load(&p, &p).is_none(),
            "zero interval is not a measurement"
        );
    }

    fn spi_entry(pid: u32, name: &str, threads: &[u32], next_after: bool) -> (Vec<u8>, Vec<u8>) {
        spi_entry_states(pid, name, threads, &[], next_after)
    }

    /// `states[i]` = (ThreadState, WaitReason) of thread i (missing = running, 2/0).
    fn spi_entry_states(
        pid: u32,
        name: &str,
        threads: &[u32],
        states: &[(u32, u32)],
        next_after: bool,
    ) -> (Vec<u8>, Vec<u8>) {
        let mut e = vec![0u8; SPI_SIZE];
        e[0x04..0x08].copy_from_slice(&(threads.len() as u32).to_le_bytes());
        e[0x08..0x10].copy_from_slice(&4096i64.to_le_bytes());
        e[0x20..0x28].copy_from_slice(&(FILETIME_UNIX_DIFF as i64 + 10).to_le_bytes());
        e[0x28..0x30].copy_from_slice(&300i64.to_le_bytes());
        e[0x30..0x38].copy_from_slice(&200i64.to_le_bytes());
        e[0x50..0x58].copy_from_slice(&(pid as u64).to_le_bytes());
        e[0x58..0x60].copy_from_slice(&4u64.to_le_bytes());
        e[0x60..0x64].copy_from_slice(&33u32.to_le_bytes());
        e[0x64..0x68].copy_from_slice(&1u32.to_le_bytes());
        e[0x90..0x98].copy_from_slice(&8192u64.to_le_bytes());
        e[0xB8..0xC0].copy_from_slice(&12288u64.to_le_bytes());
        for (i, &t) in threads.iter().enumerate() {
            let mut ti = vec![0u8; STI_SIZE];
            ti[0x28..0x30].copy_from_slice(&(pid as u64).to_le_bytes());
            ti[0x30..0x38].copy_from_slice(&(t as u64).to_le_bytes());
            let (state, reason) = states.get(i).copied().unwrap_or((2, 0));
            ti[0x44..0x48].copy_from_slice(&state.to_le_bytes());
            ti[0x48..0x4C].copy_from_slice(&reason.to_le_bytes());
            e.extend(ti);
        }
        let name16: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let _ = next_after;
        (e, name16)
    }

    #[test]
    fn process_information_chain() {
        // Build two entries followed by their names; patch pointers relative to the final buffer.
        let (mut e1, n1) = spi_entry(0, "", &[0], true);
        let (e2, n2) = spi_entry(1234, "notepad.exe", &[10, 11], false);
        let next1 = e1.len();
        e1[0..4].copy_from_slice(&(next1 as u32).to_le_bytes());
        let mut buf = e1.clone();
        buf.extend(&e2);
        let name2_off = buf.len();
        buf.extend(&n2);
        let _ = n1;
        let base = 0x10_0000usize;
        let e2_at = next1;
        buf[e2_at + 0x38..e2_at + 0x3A].copy_from_slice(&(n2.len() as u16).to_le_bytes());
        buf[e2_at + 0x40..e2_at + 0x48].copy_from_slice(&((base + name2_off) as u64).to_le_bytes());
        let ps = parse_process_information(&buf, base, true).unwrap();
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].name, "Idle");
        assert_eq!(ps[1].name, "notepad.exe");
        assert_eq!(ps[1].thread_ids, vec![10, 11]);
        assert_eq!(ps[1].private_working_set, 4096);
        assert_eq!(ps[1].working_set, 8192);
        assert_eq!(ps[1].private_bytes, 12288);
        assert_eq!(ps[1].handles, 33);
        assert_eq!(filetime_to_unix_us(ps[1].create_time), 1);
        // Pointer outside the buffer is rejected, not read.
        buf[e2_at + 0x40..e2_at + 0x48].copy_from_slice(&((base + 1_000_000) as u64).to_le_bytes());
        assert!(parse_process_information(&buf, base, false).is_err());
    }

    /// Task Manager's "Suspended": every thread waits with reason Suspended; one thread that runs or
    /// waits for anything else (a frozen-then-thawed UI thread, an I/O wait) means it is not.
    #[test]
    fn suspended_means_every_thread_waits_suspended() {
        let parse = |states: &[(u32, u32)], threads: &[u32]| {
            let (e, _) = spi_entry_states(77, "", threads, states, false);
            parse_process_information(&e, 0x10_0000, true).unwrap()[0].suspended
        };
        assert!(parse(&[(5, 5), (5, 5)], &[1, 2]));
        assert!(
            !parse(&[(5, 5), (5, 6)], &[1, 2]),
            "one thread waits for something else"
        );
        assert!(!parse(&[(5, 5), (2, 0)], &[1, 2]), "one thread runs");
        assert!(!parse(&[], &[]), "no threads: not suspended (exiting)");
        let (e, _) = spi_entry_states(77, "", &[1], &[(5, 5)], false);
        assert!(
            !parse_process_information(&e, 0x10_0000, false).unwrap()[0].suspended,
            "only known when threads are read"
        );
    }

    #[test]
    fn pagefile_chain() {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(&32u32.to_le_bytes());
        b[4..8].copy_from_slice(&1000u32.to_le_bytes());
        b[8..12].copy_from_slice(&10u32.to_le_bytes());
        b[36..40].copy_from_slice(&2000u32.to_le_bytes());
        b[40..44].copy_from_slice(&20u32.to_le_bytes());
        let p = parse_pagefiles(&b);
        assert_eq!(p.len(), 2);
        assert_eq!(p[1].total_pages, 2000);
        assert_eq!(p[1].in_use_pages, 20);
    }

    /// Ryzen 9 5900X shape: 1 group of 24, 12 SMT cores, two L3 domains of 32 MiB.
    fn ryzen_5900x() -> Vec<u8> {
        let mut b = Vec::new();
        let core = |mask: u64| {
            let mut e = vec![0u8; 48];
            e[0..4].copy_from_slice(&0u32.to_le_bytes());
            e[4..8].copy_from_slice(&48u32.to_le_bytes());
            e[8] = 1; // LTP_PC_SMT
            e[30..32].copy_from_slice(&1u16.to_le_bytes());
            e[32..40].copy_from_slice(&mask.to_le_bytes());
            e
        };
        for c in 0..12 {
            b.extend(core(0b11u64 << (2 * c)));
        }
        let cache = |level: u8, size: u32, mask: u64| {
            let mut e = vec![0u8; 56];
            e[0..4].copy_from_slice(&2u32.to_le_bytes());
            e[4..8].copy_from_slice(&56u32.to_le_bytes());
            e[8] = level;
            e[12..16].copy_from_slice(&size.to_le_bytes());
            e[16..20].copy_from_slice(&0u32.to_le_bytes());
            e[38..40].copy_from_slice(&1u16.to_le_bytes());
            e[40..48].copy_from_slice(&mask.to_le_bytes());
            e
        };
        b.extend(cache(3, 32 << 20, 0xFFF));
        b.extend(cache(3, 32 << 20, 0xFFF000));
        b.extend(cache(2, 512 << 10, 0b11));
        let mut g = vec![0u8; 80];
        g[0..4].copy_from_slice(&4u32.to_le_bytes());
        g[4..8].copy_from_slice(&80u32.to_le_bytes());
        g[8..10].copy_from_slice(&1u16.to_le_bytes());
        g[10..12].copy_from_slice(&1u16.to_le_bytes());
        g[32] = 24;
        g[33] = 24;
        g[72..80].copy_from_slice(&0xFFFFFFu64.to_le_bytes());
        b.extend(g);
        b
    }

    #[test]
    fn topology_ryzen_ccds() {
        let raw = parse_slpi(&ryzen_5900x()).unwrap();
        assert_eq!(raw.cores.len(), 12);
        assert_eq!(raw.groups, vec![(24, 24, 0xFFFFFF)]);
        let (cpus, groups) = build_topology(&raw, "AMD Ryzen 9 5900X 12-Core Processor");
        assert_eq!(cpus.len(), 24);
        assert_eq!(cpus[5].core, 2);
        assert_eq!(cpus[5].smt_siblings, vec![4, 5]);
        assert_eq!(cpus[13].l3_domain, Some(1));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "CCD 0");
        assert_eq!(groups[1].ids, (12..24).collect::<Vec<_>>());
        assert_eq!(groups[1].physical_cores, 6);
        assert_eq!(groups[0].l3_bytes, Some(32 << 20));
    }
}

//! Pure parsers of the `/proc` and `/etc` text formats (unit-tested on every OS).

use std::collections::BTreeMap;

/// One `cpuN` line of `/proc/stat`, in `USER_HZ` ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatCpu {
    /// Kernel CPU number (`cpu6` → 6).
    pub cpu: u32,
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl StatCpu {
    pub fn total(&self) -> u64 {
        self.user
            + self.nice
            + self.system
            + self.idle
            + self.iowait
            + self.irq
            + self.softirq
            + self.steal
    }
}

/// `/proc/stat`: the per-CPU lines (sorted by CPU number; the aggregate `cpu` line is skipped) and
/// `btime`. Guest time is already part of user time in the kernel's accounting, so it is not added.
pub fn proc_stat(text: &str) -> (Vec<StatCpu>, Option<u64>) {
    let mut cpus = Vec::new();
    let mut btime = None;
    for line in text.lines() {
        let mut it = line.split_ascii_whitespace();
        let Some(key) = it.next() else { continue };
        if key == "btime" {
            btime = it.next().and_then(|v| v.parse().ok());
            continue;
        }
        let Some(n) = key.strip_prefix("cpu") else {
            continue;
        };
        let Ok(cpu) = n.parse::<u32>() else { continue };
        let v: Vec<u64> = it.map(|x| x.parse().unwrap_or(0)).collect();
        let g = |i: usize| v.get(i).copied().unwrap_or(0);
        if v.len() < 4 {
            continue;
        }
        cpus.push(StatCpu {
            cpu,
            user: g(0),
            nice: g(1),
            system: g(2),
            idle: g(3),
            iowait: g(4),
            irq: g(5),
            softirq: g(6),
            steal: g(7),
        });
    }
    cpus.sort_by_key(|c| c.cpu);
    (cpus, btime)
}

/// The fields of `/proc/<pid>/stat` the collector uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PidStat {
    pub pid: u32,
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub utime: u64,
    pub stime: u64,
    pub threads: u32,
    /// Ticks after boot.
    pub starttime: u64,
    /// Resident pages.
    pub rss: u64,
}

/// `/proc/<pid>/stat`. The command name is in parentheses and may itself contain spaces and `)`,
/// so the fields after it are found from the **last** `)`.
pub fn pid_stat(text: &str) -> Option<PidStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 1..].split_ascii_whitespace().collect();
    // rest[0] = field 3 (state); field k is rest[k - 3].
    let f = |k: usize| -> Option<u64> { rest.get(k - 3)?.parse().ok() };
    Some(PidStat {
        pid,
        comm,
        state: rest.first()?.chars().next()?,
        ppid: f(4)? as u32,
        utime: f(14)?,
        stime: f(15)?,
        threads: f(20)? as u32,
        starttime: f(22)?,
        rss: rest
            .get(21)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0)
            .max(0) as u64,
    })
}

/// `/proc/<pid>/statm`: (resident, shared) pages. Resident − shared ≈ the process's private
/// anonymous memory (`RssAnon`), the closest analogue of the Mac footprint / Windows private set.
pub fn statm(text: &str) -> Option<(u64, u64)> {
    let mut it = text.split_ascii_whitespace().skip(1);
    let resident = it.next()?.parse().ok()?;
    let shared = it.next()?.parse().ok()?;
    Some((resident, shared))
}

/// `Uid:` (real uid) of `/proc/<pid>/status`.
pub fn status_uid(text: &str) -> Option<u32> {
    text.lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .and_then(|v| v.split_ascii_whitespace().next())
        .and_then(|v| v.parse().ok())
}

/// `/proc/meminfo` as kB values (keys without the colon).
pub fn meminfo(text: &str) -> BTreeMap<String, u64> {
    text.lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            let n: u64 = v.split_ascii_whitespace().next()?.parse().ok()?;
            Some((k.trim().to_string(), n))
        })
        .collect()
}

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub id: u32,
    pub major: u32,
    pub minor: u32,
    /// Path inside the file system that is mounted here ("/" for a whole file system).
    pub root: String,
    pub mount_point: String,
    pub fs: String,
    pub source: String,
    pub options: String,
}

/// Octal escapes (`\040` = space) in mountinfo paths.
pub fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            let oct = &b[i + 1..i + 4];
            if oct.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let oct = std::str::from_utf8(oct).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(oct, 8) {
                    out.push(v);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn mountinfo(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let a: Vec<&str> = left.split(' ').collect();
            let b: Vec<&str> = right.split(' ').collect();
            if a.len() < 6 || b.len() < 2 {
                return None;
            }
            let (major, minor) = a[2].split_once(':')?;
            Some(Mount {
                id: a[0].parse().ok()?,
                major: major.parse().ok()?,
                minor: minor.parse().ok()?,
                root: unescape(a[3]),
                mount_point: unescape(a[4]),
                options: a[5].to_string(),
                fs: b[0].to_string(),
                source: unescape(b[1]),
            })
        })
        .collect()
}

/// `os-release` (`KEY=value`, values optionally quoted with shell escapes).
pub fn os_release(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('#') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            let v = v.trim();
            let v = if v.len() >= 2
                && ((v.starts_with('"') && v.ends_with('"'))
                    || (v.starts_with('\'') && v.ends_with('\'')))
            {
                v[1..v.len() - 1]
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\")
            } else {
                v.to_string()
            };
            Some((k.trim().to_string(), v))
        })
        .collect()
}

/// A kernel CPU list (`0-5,12-17`).
pub fn cpu_list(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in text.trim().split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                    if b >= a && b - a < 65_536 {
                        out.extend(a..=b);
                    }
                }
            }
            None => {
                if let Ok(v) = part.trim().parse() {
                    out.push(v);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// `/proc/cpuinfo`: the CPU's marketing name (x86 `model name`; ARM `Model`/`Hardware`), vendor.
pub fn cpuinfo(text: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut vendor = None;
    let mut fallback = None;
    for l in text.lines() {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if v.is_empty() {
            continue;
        }
        match k {
            "model name" if name.is_none() => name = Some(v.to_string()),
            "vendor_id" if vendor.is_none() => vendor = Some(v.to_string()),
            "Model" | "Hardware" | "cpu model" if fallback.is_none() => {
                fallback = Some(v.to_string())
            }
            _ => {}
        }
    }
    (name.or(fallback), vendor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_lines_and_btime() {
        let t = "cpu  38206 233 47084 37263085 39977 0 33784 0 0 0\n\
                 cpu0 13746 136 13708 9291385 22532 0 33006 0 0 0\n\
                 cpu6 11123 68 13077 9309406 12016 0 284 0 0 0\n\
                 intr 1 2 3\nbtime 1794476944\n";
        let (c, b) = proc_stat(t);
        assert_eq!(b, Some(1794476944));
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].cpu, 6);
        assert_eq!(c[0].softirq, 33006);
        assert_eq!(c[0].total(), 13746 + 136 + 13708 + 9291385 + 22532 + 33006);
    }

    #[test]
    fn pid_stat_with_odd_names() {
        let t = "1234 (my (odd) proc) S 1 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 7 0 98765 1000000 2500 18446744073709551615";
        let s = pid_stat(t).unwrap();
        assert_eq!(s.pid, 1234);
        assert_eq!(s.comm, "my (odd) proc");
        assert_eq!(s.state, 'S');
        assert_eq!((s.ppid, s.utime, s.stime), (1, 250, 50));
        assert_eq!((s.threads, s.starttime, s.rss), (7, 98765, 2500));
        assert!(pid_stat("garbage").is_none());
    }

    #[test]
    fn statm_status_meminfo() {
        assert_eq!(statm("100 40 10 1 0 30 0"), Some((40, 10)));
        assert_eq!(
            status_uid("Name:\tx\nUid:\t1000\t1000\t1000\t1000\n"),
            Some(1000)
        );
        let m = meminfo(
            "MemTotal:        4194304 kB\nMemAvailable:    4121992 kB\nHugePages_Total:       0\n",
        );
        assert_eq!(m["MemTotal"], 4194304);
        assert_eq!(m["HugePages_Total"], 0);
    }

    #[test]
    fn mountinfo_and_escapes() {
        let t = "2156 1551 0:161 /rootfs / rw,relatime,idmapped shared:1005 master:998 - zfs HDDs/.ix-virt/containers/thermo-debian rw,xattr\n\
                 30 25 259:2 / /mnt/my\\040disk rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw\n";
        let m = mountinfo(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].root, "/rootfs");
        assert_eq!(m[0].fs, "zfs");
        assert_eq!((m[1].major, m[1].minor), (259, 2));
        assert_eq!(m[1].mount_point, "/mnt/my disk");
        assert_eq!(unescape("a\\134b"), "a\\b");
    }

    #[test]
    fn os_release_and_lists() {
        let o = os_release("PRETTY_NAME=\"Debian GNU/Linux 13 (trixie)\"\nID=debian\n# c\n");
        assert_eq!(o["PRETTY_NAME"], "Debian GNU/Linux 13 (trixie)");
        assert_eq!(o["ID"], "debian");
        assert_eq!(
            cpu_list("0-5,12-17\n"),
            vec![0, 1, 2, 3, 4, 5, 12, 13, 14, 15, 16, 17]
        );
        assert_eq!(cpu_list("0,6,11,21"), vec![0, 6, 11, 21]);
        assert_eq!(cpu_list(""), Vec::<u32>::new());
        let (n, v) = cpuinfo(
            "vendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7900 12-Core Processor\n",
        );
        assert_eq!(n.as_deref(), Some("AMD Ryzen 9 7900 12-Core Processor"));
        assert_eq!(v.as_deref(), Some("AuthenticAMD"));
        assert_eq!(
            cpuinfo("Model\t: Raspberry Pi 5\n").0.as_deref(),
            Some("Raspberry Pi 5")
        );
    }
}

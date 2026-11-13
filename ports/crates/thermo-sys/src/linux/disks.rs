//! Mounted local file systems (`/proc/self/mountinfo` + `statvfs`), one row per file system.
//!
//! * Only local disk file systems (ext2/3/4, xfs, btrfs, zfs, f2fs, bcachefs, vfat, exfat, ntfs,
//!   …). Pseudo file systems, overlays, squashfs images and **network file systems are skipped** —
//!   `statvfs` on a hung NFS server would block the collector.
//! * One row per file system: a bind mount or a second mount of the same device (same
//!   `major:minor`; btrfs subvolumes: same source device) is shown once, at its whole-file-system
//!   mount (`root` = "/") or else its shortest mount point. The EFI system partition is skipped.
//! * Space as `df` shows it: total = `f_blocks`, free = `f_bavail` (what an unprivileged writer
//!   may still use).
//! * Name: the backing drive's model (`/sys/class/block/<disk>/device/model`), else the volume
//!   (zfs dataset, device-mapper name), else the mount point (the Mac `DiskSampler` rule, applied by
//!   `thermo_core::mapping::disk_space`). `physical_name` = the whole-disk block device (`nvme0n1`,
//!   `sda`), whose hwmon temperature becomes the row's temperature.

use super::parse::{mountinfo, Mount};
use super::{read_trim, Roots};
use crate::model::Disk;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const LOCAL_FS: &[&str] = &[
    "ext2", "ext3", "ext4", "xfs", "btrfs", "zfs", "f2fs", "bcachefs", "vfat", "exfat", "ntfs",
    "ntfs3", "fuseblk", "jfs", "reiserfs", "nilfs2", "hfsplus",
];

fn skipped_mount(m: &Mount) -> bool {
    let p = m.mount_point.as_str();
    p == "/boot/efi"
        || p == "/efi"
        || ["/proc", "/sys", "/dev", "/run", "/snap/"]
            .iter()
            .any(|x| p == *x || p.starts_with(&format!("{}/", x.trim_end_matches('/'))))
}

/// The file systems to show, deduplicated, in mount order.
pub fn select(mounts: &[Mount]) -> Vec<Mount> {
    let mut best: BTreeMap<String, Mount> = BTreeMap::new();
    let mut order: Vec<String> = vec![];
    for m in mounts {
        if !LOCAL_FS.contains(&m.fs.as_str()) || skipped_mount(m) {
            continue;
        }
        let key = if m.fs == "btrfs" {
            format!("btrfs:{}", m.source)
        } else {
            format!("{}:{}", m.major, m.minor)
        };
        let better = |old: &Mount| {
            let rank = |x: &Mount| (x.root != "/", x.mount_point.len());
            rank(m) < rank(old)
        };
        match best.get(&key) {
            Some(old) if !better(old) => {}
            Some(_) => {
                best.insert(key, m.clone());
            }
            None => {
                order.push(key.clone());
                best.insert(key, m.clone());
            }
        }
    }
    order.into_iter().filter_map(|k| best.remove(&k)).collect()
}

/// Whole-disk block device and model of a mounted device (`/sys/dev/block/M:m`).
pub fn backing(
    sys: &Path,
    major: u32,
    minor: u32,
) -> (Option<String>, Option<String>, Option<String>) {
    let link = sys.join(format!("dev/block/{major}:{minor}"));
    let Ok(dev) = std::fs::canonicalize(&link) else {
        return (None, None, None);
    };
    // A partition's parent directory is the whole disk.
    let disk_dir = if dev.join("partition").exists() {
        dev.parent().map(Path::to_path_buf).unwrap_or(dev.clone())
    } else {
        dev.clone()
    };
    let mut volume = read_trim(&dev.join("dm/name"));
    let mut disk_dir = disk_dir;
    // device-mapper (LVM, LUKS): follow the first slave down to a real disk.
    for _ in 0..4 {
        let slaves = disk_dir.join("slaves");
        let Some(first) = std::fs::read_dir(&slaves).ok().and_then(|r| {
            let mut v: Vec<String> = r
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect();
            v.sort();
            v.into_iter().next()
        }) else {
            break;
        };
        let Ok(next) = std::fs::canonicalize(slaves.join(&first)) else {
            break;
        };
        disk_dir = if next.join("partition").exists() {
            next.parent().map(Path::to_path_buf).unwrap_or(next)
        } else {
            next
        };
        if volume.is_none() {
            volume = read_trim(&dev.join("dm/name"));
        }
    }
    let name = disk_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned());
    let model = read_trim(&disk_dir.join("device/model"))
        .filter(|m| !m.is_empty())
        .map(|m| m.split_whitespace().collect::<Vec<_>>().join(" "));
    (name, model, volume)
}

pub fn statvfs(path: &str) -> Result<(u64, u64, u64), String> {
    let c = std::ffi::CString::new(path).map_err(|e| e.to_string())?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return Err(format!(
            "statvfs {path}: {}",
            std::io::Error::last_os_error()
        ));
    }
    let f = s.f_frsize as u64;
    let total = s.f_blocks as u64 * f;
    let avail = s.f_bavail as u64 * f;
    let free = s.f_bfree as u64 * f;
    Ok((total, avail, total.saturating_sub(free)))
}

/// One pass. `temps` = °C by whole-disk block device (from hwmon).
pub fn volumes(roots: &Roots, temps: &HashMap<String, f64>) -> Result<Vec<Disk>, String> {
    let text = std::fs::read_to_string(roots.proc_.join("self/mountinfo"))
        .map_err(|e| format!("mountinfo: {e}"))?;
    let mut out = vec![];
    for m in select(&mountinfo(&text)) {
        let Ok((total, free, used)) = statvfs(&m.mount_point) else {
            continue;
        };
        if total == 0 {
            continue;
        }
        let (disk, model, volume) = backing(&roots.sys, m.major, m.minor);
        let label = volume.unwrap_or_else(|| {
            if m.source.starts_with('/') {
                String::new()
            } else {
                m.source.clone()
            }
        });
        out.push(Disk {
            mount: m.mount_point.clone(),
            label,
            fs: m.fs.clone(),
            total,
            free,
            used,
            physical_disk: None,
            temperature: disk.as_ref().and_then(|d| temps.get(d).copied()),
            physical_name: disk,
            device: model,
            bus: None,
        });
        if out.len() >= 32 {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux::parse::mountinfo;

    #[test]
    fn select_dedupes_and_skips() {
        let t = "\
1 0 259:2 / / rw - ext4 /dev/nvme0n1p2 rw
2 1 259:2 /srv /srv rw - ext4 /dev/nvme0n1p2 rw
3 1 259:1 / /boot/efi rw - vfat /dev/nvme0n1p1 rw
4 1 0:30 / /home rw - btrfs /dev/sda1 rw,subvol=/@home
5 1 0:31 / /data rw - btrfs /dev/sda1 rw,subvol=/@data
6 1 0:5 / /proc rw - proc proc rw
7 1 0:40 / /mnt/nas rw - nfs4 nas:/x rw
8 1 0:41 / /var/lib/docker/overlay2/x rw - overlay overlay rw
9 1 0:161 /rootfs /c rw - zfs HDDs/ds rw
10 1 7:3 / /snap/core/1 ro - squashfs /dev/loop3 ro
";
        let s = select(&mountinfo(t));
        let mounts: Vec<&str> = s.iter().map(|m| m.mount_point.as_str()).collect();
        assert_eq!(mounts, vec!["/", "/home", "/c"]);
    }

    #[test]
    fn statvfs_of_root_is_sane() {
        let (total, free, used) = statvfs("/").unwrap();
        assert!(total > 0 && free <= total && used <= total);
    }
}

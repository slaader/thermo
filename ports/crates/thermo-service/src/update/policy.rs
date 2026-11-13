//! `policy.json` (stale-feed floor and quarantine) is changed by concurrent pipe clients (`check`,
//! `begin`) and by runners (`finalize`). Every change is a read-modify-write under a dedicated
//! cross-process lock (`policy.lock`), so a lower offer saved last can never lower the floor and a
//! finalization cannot drop a quarantine (review phase 3, finding 9). An unreadable policy is an
//! error, never silently replaced by defaults, and a failed write is reported.

use super::fsutil::{read_bounded, write_json, Lock};
use std::path::Path;
use thermo_wire::updates::UpdatePolicy;

/// The policy on disk: missing = defaults; present but unreadable = an error.
pub fn load(path: &Path) -> Result<UpdatePolicy, String> {
    match read_bounded(path, 1 << 20) {
        Ok(b) => serde_json::from_slice(&b)
            .map_err(|e| format!("{} is unreadable ({e}); fix or remove it", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UpdatePolicy::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Applies `change` to the current policy under `lock` and saves it if it changed. Returns what
/// `change` returned and the saved policy.
pub fn update<T>(
    path: &Path,
    lock: &Path,
    change: impl FnOnce(&mut UpdatePolicy) -> T,
) -> Result<(T, UpdatePolicy), String> {
    let _held = Lock::acquire_within(lock, 100)
        .map_err(|e| format!("policy lock: {e}"))?
        .ok_or("the update policy is locked by another process for too long")?;
    let mut p = load(path)?;
    let before = p.clone();
    let out = change(&mut p);
    if p != before {
        write_json(path, &p).map_err(|e| format!("cannot save {}: {e}", path.display()))?;
    }
    Ok((out, p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "thermo-policy-{}",
            super::super::fsutil::new_run_id()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Many concurrent checks and finalizations: the floor is the maximum ever seen and no
    /// quarantine is lost, whatever order the writes land in.
    #[test]
    fn concurrent_changes_keep_the_floor_and_quarantine() {
        let d = dir();
        let (p, l) = (
            Arc::new(d.join("policy.json")),
            Arc::new(d.join("policy.lock")),
        );
        let barrier = Arc::new(Barrier::new(24));
        let threads: Vec<_> = (0..24)
            .map(|i| {
                let (p, l, b) = (p.clone(), l.clone(), barrier.clone());
                std::thread::spawn(move || {
                    b.wait();
                    // Higher offers first, lower ones last: an unsynchronized load/save loses.
                    let build = 200 - i as i64;
                    update(&p, &l, |x| x.see(build)).unwrap();
                    if i % 3 == 0 {
                        update(&p, &l, |x| {
                            x.quarantine(300 + i as i64, "failed its health check", "t")
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let got = load(&p).unwrap();
        assert_eq!(got.highest_seen_build, 200);
        assert_eq!(got.quarantine.len(), 8, "{:?}", got.quarantine);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_policy_is_an_error_and_never_replaced() {
        let d = dir();
        let (p, l) = (d.join("policy.json"), d.join("policy.lock"));
        std::fs::write(&p, b"{not json").unwrap();
        assert!(load(&p).is_err());
        assert!(update(&p, &l, |x| x.see(5)).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"{not json", "left as it was");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_is_reported_and_keeps_the_old_policy() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir();
        let (p, l) = (d.join("policy.json"), d.join("policy.lock"));
        update(&p, &l, |x| x.see(7)).unwrap();
        // The lock file exists; the directory becomes unwritable, so the temporary file fails.
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = update(&p, &l, |x| x.see(9));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(r.is_err(), "{r:?}");
        assert_eq!(load(&p).unwrap().highest_seen_build, 7);
        let _ = std::fs::remove_dir_all(&d);
    }
}

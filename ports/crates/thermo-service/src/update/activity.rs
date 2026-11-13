//! What the service counts as "an update is running" besides its lock (review round 4, findings
//! 11–12). The service is the only authority on update activity on this PC: its status answers
//! `busy` while the update lock is held **or a runner it started is still on its way** — started
//! for a run that has no result yet and whose process (pid + creation time, `runs\<id>.accepted`)
//! is alive, also before that runner took the lock — or a run was handed to the SYSTEM task less
//! than 90 s ago and has not started yet. `pending` (the journal) covers every interrupted
//! transaction and its recovery. A request file alone never counts, so a runner that died without
//! a result does not keep this PC busy for ever.

use super::fsutil::read_json;
use super::layout::Layout;
use serde::Deserialize;

/// How long a run handed to the SYSTEM task counts before its process wrote its marker (as
/// `runner::handed_state`'s `Starting`).
pub const HANDED_START: std::time::Duration = std::time::Duration::from_secs(90);

#[derive(Deserialize)]
struct Marker {
    pid: u32,
    created: u64,
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    handed: bool,
}

/// True while a runner started for a run without a result may still act (see the module text).
/// `alive(pid, created)` is the process identity check (`effects::alive` on Windows).
pub fn runner_in_flight(l: &Layout, alive: &dyn Fn(u32, u64) -> bool) -> bool {
    let Ok(entries) = std::fs::read_dir(l.runs()) else {
        return false;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let (id, marker) = if let Some(id) = name.strip_suffix(".accepted") {
            (id.to_string(), true)
        } else if let Some(id) = name.strip_suffix(".request.json") {
            (id.to_string(), false)
        } else {
            continue;
        };
        if l.run_result(&id).exists() {
            continue;
        }
        if marker {
            if read_json::<Marker>(&e.path(), 4096).is_some_and(|m| alive(m.pid, m.created)) {
                return true;
            }
        } else if read_json::<Request>(&e.path(), 1 << 20).is_some_and(|r| r.handed)
            && !l.runs().join(format!("{id}.accepted")).exists()
            && e.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < HANDED_START)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::fsutil::write_json;
    use crate::update::layout::Layout;
    use serde_json::json;
    use std::time::{Duration, SystemTime};

    fn layout(test: &str) -> Layout {
        let root =
            std::env::temp_dir().join(format!("thermo-activity-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let l = Layout::simulation(&root);
        std::fs::create_dir_all(l.runs()).unwrap();
        l
    }

    /// pid 7 with creation time 70 is "alive"; everything else is not.
    fn alive(pid: u32, created: u64) -> bool {
        (pid, created) == (7, 70)
    }

    fn marker(l: &Layout, id: &str, pid: u32, created: u64) {
        write_json(
            &l.runs().join(format!("{id}.accepted")),
            &json!({"pid": pid, "created": created, "at": "now"}),
        )
        .unwrap();
    }

    /// Review round 4, finding 11: a runner the service started counts until it has published its
    /// result or its process (pid + creation time) is gone — also before it takes the lock. A
    /// request file alone never counts (no "forever" from stale requests), except a handed run in
    /// its first 90 s, before the SYSTEM task could start it.
    #[test]
    fn a_started_runner_is_activity_until_its_result_or_its_end() {
        let l = layout("runner");
        assert!(!runner_in_flight(&l, &alive), "empty");
        // Started, not holding the lock yet, alive: busy.
        write_json(
            &l.run_request("r1"),
            &json!({"mode": "install", "run_id": "r1"}),
        )
        .unwrap();
        marker(&l, "r1", 7, 70);
        assert!(runner_in_flight(&l, &alive));
        // Its result is published: no longer this run's activity.
        write_json(&l.run_result("r1"), &json!({"run_id": "r1"})).unwrap();
        assert!(!runner_in_flight(&l, &alive));
        // A runner that died without a result (or a recycled pid): not activity.
        write_json(
            &l.run_request("r2"),
            &json!({"mode": "install", "run_id": "r2"}),
        )
        .unwrap();
        marker(&l, "r2", 7, 71);
        assert!(!runner_in_flight(&l, &alive));
        // A plain request without a runner: not activity, however young.
        write_json(
            &l.run_request("r3"),
            &json!({"mode": "install", "run_id": "r3"}),
        )
        .unwrap();
        assert!(!runner_in_flight(&l, &alive));
        // A handed run just handed to the SYSTEM task: activity for its first 90 s.
        write_json(
            &l.run_request("h1"),
            &json!({"mode": "recover", "run_id": "h1", "handed": true}),
        )
        .unwrap();
        assert!(runner_in_flight(&l, &alive));
        let old = SystemTime::now() - Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(l.run_request("h1"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(
            !runner_in_flight(&l, &alive),
            "a handed run that never started"
        );
        let _ = std::fs::remove_dir_all(l.runs().parent().unwrap());
    }
}

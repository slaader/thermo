//! The service's one answer to "is an update running or pending on this PC" (review rounds 4–5).
//! The service is the only authority on update activity here, and [`snapshot`] is its answer: one
//! read taken **under the update lock**, so that no runner can start a transaction or change the
//! journal while it is read. It is busy while the lock is held, while a runner start is in
//! progress in the service, or while a runner that was started has not published its result and
//! its process (pid + creation time, `runs\<id>.accepted`) lives — also before it takes the lock —
//! or a run was handed to the SYSTEM task less than 90 s ago; `pending` is the journal it read.
//! A runner acts only once its own identity is on that record ([`recorded`]), so a runner nobody
//! counts never acts. A request file alone never counts: a runner that died without a result does
//! not keep this PC busy for ever.

use super::fsutil::{read_json, Lock};
use super::layout::Layout;
use super::txn::Journal;
use serde::Deserialize;
use std::time::{Duration, Instant};

/// How long a run handed to the SYSTEM task counts before its process wrote its marker (as
/// `runner::handed_state`'s `Starting`).
pub const HANDED_START: Duration = Duration::from_secs(90);

/// How long a started runner waits for its record before it gives up without acting.
pub const RECORD_WAIT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct Marker {
    pid: u32,
    created: u64,
    #[serde(default)]
    at: String,
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    handed: bool,
}

/// What [`snapshot`] read.
#[derive(Debug)]
pub struct Snapshot {
    /// Why an update is running (None = nothing runs): the lock, a start, or a runner's run.
    pub busy: Option<String>,
    /// The journal as it was while nothing could change it.
    pub journal: Option<Journal>,
}

/// The status answer (see the module text). `starting` = a runner start is in progress in this
/// service; `alive(pid, created)` = the process identity check (`effects::alive` on Windows).
pub fn snapshot(
    l: &Layout,
    starting: &dyn Fn() -> bool,
    alive: &dyn Fn(u32, u64) -> bool,
) -> Snapshot {
    snapshot_with(l, starting, alive, &|| {})
}

fn snapshot_with(
    l: &Layout,
    starting: &dyn Fn() -> bool,
    alive: &dyn Fn(u32, u64) -> bool,
    during: &dyn Fn(),
) -> Snapshot {
    let busy = match Lock::try_acquire(&l.lock()) {
        Ok(Some(_read)) => {
            during();
            let busy = if starting() {
                Some("a runner is being started".into())
            } else {
                runner_in_flight(l, alive)
            };
            return Snapshot {
                busy,
                journal: Journal::load(&l.journal()),
            };
        }
        Ok(None) => {
            Some(runner_in_flight(l, alive).unwrap_or_else(|| "the update lock is held".into()))
        }
        Err(e) => Some(format!("the update lock cannot be checked: {e}")),
    };
    Snapshot {
        busy,
        journal: Journal::load(&l.journal()),
    }
}

/// A runner started for a run without a result that may still act (see the module text), as
/// "run <id>: runner pid <pid> since <time>"; None if there is none.
pub fn runner_in_flight(l: &Layout, alive: &dyn Fn(u32, u64) -> bool) -> Option<String> {
    let entries = std::fs::read_dir(l.runs()).ok()?;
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
            if let Some(m) =
                read_json::<Marker>(&e.path(), 4096).filter(|m| alive(m.pid, m.created))
            {
                return Some(format!("run {id}: runner pid {} since {}", m.pid, m.at));
            }
        } else if read_json::<Request>(&e.path(), 1 << 20).is_some_and(|r| r.handed)
            && !l.runs().join(format!("{id}.accepted")).exists()
            && e.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < HANDED_START)
        {
            return Some(format!("run {id}: handed to the SYSTEM task, starting"));
        }
    }
    None
}

/// The runner's side of the start-up handshake (review round 5, finding 14): true once the record
/// of run `run_id` names this process, `me` = (pid, creation time); waits up to `wait` for whoever
/// started it to write that record. A missing, foreign or zero record, or an unknown own creation
/// time, is false: the runner then ends without acting, because nothing counts it.
pub fn recorded(l: &Layout, run_id: &str, me: (u32, Option<u64>), wait: Duration) -> bool {
    let (pid, Some(created)) = me else {
        return false;
    };
    let path = l.runs().join(format!("{run_id}.accepted"));
    let end = Instant::now() + wait;
    loop {
        if read_json::<Marker>(&path, 4096)
            .is_some_and(|m| m.pid == pid && m.created == created && created != 0)
        {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::fsutil::{write_json, Lock};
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
        assert!(runner_in_flight(&l, &alive).is_none(), "empty");
        // Started, not holding the lock yet, alive: busy.
        write_json(
            &l.run_request("r1"),
            &json!({"mode": "install", "run_id": "r1"}),
        )
        .unwrap();
        marker(&l, "r1", 7, 70);
        let what = runner_in_flight(&l, &alive).expect("a live runner");
        assert!(what.contains("r1") && what.contains("pid 7"), "{what}");
        // Its result is published: no longer this run's activity.
        write_json(&l.run_result("r1"), &json!({"run_id": "r1"})).unwrap();
        assert!(runner_in_flight(&l, &alive).is_none());
        // A runner that died without a result (or a recycled pid): not activity.
        write_json(
            &l.run_request("r2"),
            &json!({"mode": "install", "run_id": "r2"}),
        )
        .unwrap();
        marker(&l, "r2", 7, 71);
        assert!(runner_in_flight(&l, &alive).is_none());
        // A plain request without a runner: not activity, however young.
        write_json(
            &l.run_request("r3"),
            &json!({"mode": "install", "run_id": "r3"}),
        )
        .unwrap();
        assert!(runner_in_flight(&l, &alive).is_none());
        // A handed run just handed to the SYSTEM task: activity for its first 90 s.
        write_json(
            &l.run_request("h1"),
            &json!({"mode": "recover", "run_id": "h1", "handed": true}),
        )
        .unwrap();
        assert!(runner_in_flight(&l, &alive).is_some());
        let old = SystemTime::now() - Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(l.run_request("h1"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(
            runner_in_flight(&l, &alive).is_none(),
            "a handed run that never started"
        );
        let _ = std::fs::remove_dir_all(l.runs().parent().unwrap());
    }

    fn journal(l: &Layout, id: &str, pending: bool) {
        use crate::update::txn::{Journal, Mode, Phase};
        use thermo_wire::updates::InstalledVersion;
        let v = |b| InstalledVersion {
            version: "0.17.1".into(),
            build: b,
        };
        let mut j = Journal::new(
            id,
            Mode::Install,
            v(120),
            v(121),
            None,
            std::path::Path::new("x.msi"),
            vec![],
            vec![],
            60,
            true,
        );
        if !pending {
            j.phase = Phase::Done;
        }
        write_json(&l.journal(), &j).unwrap();
    }

    /// Review round 5, finding 15: the status is one read, taken under the update lock — while it
    /// reads, no runner can take the lock, so no transaction can start or change the journal
    /// between the activity and the journal it reports; a published result never hides a pending
    /// journal; a held lock or a start in progress is busy.
    #[test]
    fn the_status_is_one_read_under_the_update_lock() {
        let l = layout("snapshot");
        let no_start = || false;
        journal(&l, "old", false);
        let s = snapshot(&l, &no_start, &alive);
        assert_eq!(s.busy, None);
        assert!(!s.journal.unwrap().pending());
        // During the read a runner cannot take the lock (it would have to, to change the journal).
        let lock = l.lock();
        let s = snapshot_with(&l, &no_start, &alive, &|| {
            assert!(
                matches!(Lock::try_acquire(&lock), Ok(None)),
                "a runner took the lock during the status read"
            );
        });
        assert_eq!(s.busy, None);
        // A finished run with its result published and its journal left pending: pending.
        journal(&l, "r5", true);
        write_json(&l.run_result("r5"), &json!({"run_id": "r5"})).unwrap();
        marker(&l, "r5", 7, 70);
        let s = snapshot(&l, &no_start, &alive);
        assert_eq!(s.busy, None, "its runner is done");
        assert!(
            s.journal.unwrap().pending(),
            "the result hid the pending journal"
        );
        // Someone holds the lock: busy, and the read did not wait for it.
        let held = Lock::try_acquire(&lock).unwrap().unwrap();
        let s = snapshot(&l, &no_start, &alive);
        assert!(s.busy.unwrap().contains("lock"));
        drop(held);
        // A runner start in progress: busy.
        let s = snapshot(&l, &|| true, &alive);
        assert!(s.busy.unwrap().contains("started"));
        // The read gives the lock back.
        assert!(matches!(Lock::try_acquire(&lock), Ok(Some(_))));
        let _ = std::fs::remove_dir_all(l.runs().parent().unwrap());
    }

    /// Review round 5, finding 14: a runner acts only once its own identity (pid + creation time) is
    /// on record — the record status counts as activity. Missing, another process's, a zero or
    /// unknown creation time: it does not act. A record written while it waits: it acts.
    #[test]
    fn a_runner_acts_only_once_its_start_is_recorded() {
        let l = layout("recorded");
        let short = Duration::from_millis(200);
        assert!(!recorded(&l, "a1", (7, Some(70)), short), "no record");
        marker(&l, "a1", 8, 70);
        assert!(!recorded(&l, "a1", (7, Some(70)), short), "another pid");
        marker(&l, "a1", 7, 0);
        assert!(!recorded(&l, "a1", (7, Some(70)), short), "zero birth");
        marker(&l, "a1", 7, 70);
        assert!(!recorded(&l, "a1", (7, None), short), "own birth unknown");
        assert!(recorded(&l, "a1", (7, Some(70)), short));
        let l2 = l.clone();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            marker(&l2, "a2", 7, 70);
        });
        assert!(recorded(&l, "a2", (7, Some(70)), Duration::from_secs(5)));
        late.join().unwrap();
        let _ = std::fs::remove_dir_all(l.runs().parent().unwrap());
    }
}

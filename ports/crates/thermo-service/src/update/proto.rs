//! Update requests on the collector pipe (`ClientMessage::Update` / `ServerMessage::Update`).
//!
//! The user side (CLI, app) never hands the service a path: it sends the signed envelope and then
//! the package **bytes** in chunks, which the service writes into its own SYSTEM-only directory
//! while hashing them, with the signed size as the byte cap. So no user-chosen file, link,
//! junction or hard link is ever opened by SYSTEM.
//!
//! ```text
//! status                         → status
//! check  {envelope}              → checked            (verify with the service's keys, evaluate, raise the stale-feed floor)
//! begin  {purpose, envelope, …}  → ready {size}       (takes the update lock for this connection)
//! chunk  {data} …                → (nothing; error on overflow)
//! commit {options}               → stored | started {run_id}
//! rollback {to, expect_current, options} → started {run_id}
//! recover                        → started {run_id} | result (nothing to do)
//! result {run_id}                → result | pending
//! list_apps {run_id}             → apps_notified      (the connected apps; nothing is sent)
//! quit_apps {run_id, apps}       → apps_notified      (the runner asks exactly these instances to quit)
//! ```

use serde::{Deserialize, Serialize};
use thermo_wire::updates::{InstalledVersion, UpdatePolicy};

/// Raw bytes per `chunk` (base64 in JSON: ≈1.4 MB per frame, under the 4 MiB pipe frame cap).
pub const CHUNK_BYTES: usize = 1 << 20;
/// Base64 of a 128 KiB envelope.
pub const MAX_ENVELOPE_B64: usize = 180 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// A newer build to install now.
    Install,
    /// A verified package of the **installed** build, so a failed update can be rolled back
    /// (the first update after a manual MSI install has nothing in the store yet).
    Seed,
}

/// Hidden test hooks, accepted only by a simulation service (Docs/UPDATES.md, "Windows").
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TestHooks {
    /// `crash-after:<step>` | `fail:<step>` | `fail:journal-write[@<phase>]`, comma separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inject: Option<String>,
    #[serde(default)]
    pub fail_health: bool,
    /// Seconds the runner waits before its health check (lets a test kill it meanwhile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_delay: Option<f64>,
}

impl TestHooks {
    pub fn is_empty(&self) -> bool {
        self == &TestHooks::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunOptions {
    pub run_id: String,
    /// Health-check timeout in seconds (5–600, default 60).
    #[serde(default = "default_timeout")]
    pub timeout: u64,
    /// Install even if no verified package of the installed build exists (no rollback possible).
    #[serde(default)]
    pub allow_no_rollback: bool,
    #[serde(default, skip_serializing_if = "TestHooks::is_empty")]
    pub test: TestHooks,
}

fn default_timeout() -> u64 {
    60
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UpdateRequest {
    Status,
    Check {
        /// Base64 of the exact envelope bytes.
        envelope: String,
        #[serde(default)]
        allow_quarantined: bool,
    },
    Begin {
        purpose: Purpose,
        envelope: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_build: Option<i64>,
        #[serde(default)]
        allow_quarantined: bool,
    },
    Chunk {
        data: String,
    },
    Commit {
        options: RunOptions,
    },
    Rollback {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_current: Option<i64>,
        options: RunOptions,
    },
    Recover,
    Result {
        run_id: String,
    },
    /// Tells exactly the listed app instances to quit (matched by [`AppSession::same_instance`]).
    QuitApps {
        run_id: String,
        #[serde(default)]
        apps: Vec<AppSession>,
    },
    /// The connected apps, without telling them anything (journaled before `quit_apps`).
    ListApps {
        run_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPackage {
    pub version: String,
    pub build: i64,
    pub size: i64,
    pub sha256: String,
    pub active: bool,
    pub stored_at: String,
}

/// Result of one run (`runs\<id>.json`), the same keys as the Mac's run files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub run_id: String,
    /// `installed`, `restored`, `rolled_back`, `aborted`, `rollback_incomplete`, `recovered`,
    /// `nothing_to_do`, `busy`, `verification_failed`, `degraded`, `failed`, `recovery_failed`.
    pub result: String,
    pub message: String,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<i64>,
    #[serde(default)]
    pub pending: bool,
    #[serde(default)]
    pub simulate: bool,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusInfo {
    pub simulate: bool,
    /// What is installed (the service's own build, or the simulated product).
    pub installed: Option<InstalledVersion>,
    pub service_version: String,
    pub service_build: i64,
    pub trusted_keys: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys_problem: Option<String>,
    pub policy: UpdatePolicy,
    pub store: Vec<StoredPackage>,
    /// An install, rollback or recovery runs: the update lock is held, a runner is being started,
    /// or a started runner has not published its result (review rounds 4 and 5).
    pub busy: bool,
    /// What makes it busy, e.g. "run <id>: runner pid <pid> since <time>" (None = not busy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub pending: bool,
    /// The last journal (pretty JSON object), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<serde_json::Value>,
    pub os: (i64, i64, i64),
    pub log: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckInfo {
    /// `available`, `up-to-date`, `stale-feed`, … ([`thermo_core::update::decision_name`]).
    pub status: String,
    pub explain: String,
    /// Exit code of `thermo update check` for this decision (10, 0 or 12).
    pub code: i32,
    pub installed: InstalledVersion,
    pub manifest: thermo_wire::updates_windows::WindowsManifest,
    /// The store has a verified package of the installed build (a failed update can roll back).
    pub rollback_package: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpdateResponse {
    Status(Box<StatusInfo>),
    Checked(Box<CheckInfo>),
    Ready {
        size: i64,
        chunk: usize,
    },
    Stored {
        build: i64,
    },
    Started {
        run_id: String,
    },
    Result(RunResult),
    Pending {
        run_id: String,
        phase: String,
    },
    Unknown {
        run_id: String,
    },
    AppsNotified {
        apps: Vec<AppSession>,
    },
    /// `code` is the CLI exit code (5 busy, 12 verification, 15 not configured, …).
    Error {
        code: i32,
        message: String,
    },
}

/// A running app instance the update stops and restarts (journaled). A pid alone does not identify
/// it (Windows reuses pids): the service's registration id and the process creation time do, as
/// (pid, birth) does everywhere else in Thermo (review phase 3 round 3, finding 13).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSession {
    pub pid: u32,
    pub session: u32,
    /// The service's registration of the app's connection (0 = unknown: an older journal).
    #[serde(default)]
    pub id: u64,
    /// Process creation time (FILETIME) (0 = unknown).
    #[serde(default)]
    pub created: u64,
}

impl AppSession {
    /// The same app instance: same pid and session, and the same registration and process birth
    /// wherever both sides know them.
    pub fn same_instance(&self, o: &AppSession) -> bool {
        self.pid == o.pid
            && self.session == o.session
            && (self.id == 0 || o.id == 0 || self.id == o.id)
            && (self.created == 0 || o.created == 0 || self.created == o.created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_tagged() {
        let r = UpdateRequest::Begin {
            purpose: Purpose::Seed,
            envelope: "e".into(),
            expect_build: None,
            allow_quarantined: false,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["op"], "begin");
        assert_eq!(v["purpose"], "seed");
        let back: UpdateRequest = serde_json::from_value(v).unwrap();
        assert_eq!(back, r);
        let e: UpdateResponse =
            serde_json::from_str(r#"{"kind":"error","code":5,"message":"busy"}"#).unwrap();
        assert_eq!(
            e,
            UpdateResponse::Error {
                code: 5,
                message: "busy".into()
            }
        );
        let o: RunOptions = serde_json::from_str(r#"{"run_id":"x"}"#).unwrap();
        assert_eq!(o.timeout, 60);
    }
}

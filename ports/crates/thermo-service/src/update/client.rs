//! The user side of a Windows update (the `thermo update …` commands and the app's update control):
//! fetch the signed envelope and the MSI into the user's cache with byte caps and deadlines, ask the
//! service to evaluate and install, wait for the result. Every trust decision is the service's: the
//! envelope is verified with **its** keys, the bytes are streamed to it and checked again there.

use super::fetch;
use super::fsutil::{now_iso, read_bounded, write_json};
use super::layout::Layout;
use super::proto::{CheckInfo, RunOptions, RunResult, StatusInfo, TestHooks};
use serde_json::Value;
use std::path::{Path, PathBuf};

use thermo_core::update::{open_windows, verify_package, windows_feed, WindowsManifest};

/// An outcome with its CLI exit code (Docs/CLI.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientError {
    pub code: i32,
    pub message: String,
    /// The install request (commit) for this run was sent but its answer was lost: the service
    /// may have started the run, so this is no proof that nothing is being installed (review
    /// round 3, finding 11). None = the error is definite.
    pub uncertain_run: Option<String>,
}

impl ClientError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        ClientError {
            code,
            message: message.into(),
            uncertain_run: None,
        }
    }

    /// Marks this error as the lost answer to the install request of `run_id`.
    pub fn uncertain(mut self, run_id: &str) -> Self {
        self.message = format!(
            "{} — the install request of run {run_id} was sent, so it may have started; see 'thermo update status'",
            self.message
        );
        self.uncertain_run = Some(run_id.to_string());
        self
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<fetch::FetchError> for ClientError {
    fn from(e: fetch::FetchError) -> Self {
        ClientError::new(e.code(), e.message().to_string())
    }
}

/// The feed base everybody shares (`Config/UpdateFeedURL.txt`), plus the Windows subdirectory.
pub fn default_feed() -> Option<String> {
    const FEED_TXT: &str = include_str!("../../../../../Config/UpdateFeedURL.txt");
    let base = FEED_TXT
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    Some(format!(
        "{}/{}/",
        base.trim_end_matches('/'),
        windows_feed::SUBDIRECTORY
    ))
}

/// The app's settings file (`updateFeedURL`, `autoUpdate`, `remoteUpdates`).
pub fn app_settings_file(l: &Layout) -> Option<PathBuf> {
    match &l.sim {
        Some(s) => Some(s.join("User").join("settings.json")),
        None => std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("cz.sgdovin.Thermo").join("settings.json")),
    }
}

fn app_setting(l: &Layout, key: &str) -> Option<Value> {
    let path = app_settings_file(l)?;
    let bytes = read_bounded(&path, 1 << 20).ok()?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice::<Value>(bytes)
        .ok()?
        .get(key)
        .cloned()
}

pub fn feed_url_ok(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("file://")
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub layout: Layout,
    /// Directory URL of the Windows feed (ends with "/"); None = not configured.
    pub feed: Option<String>,
    pub feed_overridden: bool,
}

impl Settings {
    /// `--simulate --prefix <dir>` and `--feed <url>` as the CLI validated them. The feed is
    /// `--feed`, else the app setting `updateFeedURL`, else the built-in default.
    pub fn new(
        sim_prefix: Option<&str>,
        feed_override: Option<&str>,
    ) -> Result<Settings, ClientError> {
        let layout = match sim_prefix {
            Some(p) => Layout::simulation(
                &super::layout::simulation_root(p).map_err(|e| ClientError::new(2, e))?,
            ),
            None => Layout::real(),
        };
        let setting = app_setting(&layout, "updateFeedURL")
            .and_then(|v| v.as_str().map(str::to_string))
            .filter(|s| !s.trim().is_empty());
        let (raw, overridden) = match (feed_override, setting) {
            (Some(f), _) => (Some(f.to_string()), true),
            (None, Some(s)) => (Some(s), true),
            (None, None) if layout.simulate() => (None, false),
            (None, None) => (default_feed(), false),
        };
        if let Some(f) = &raw {
            if !feed_url_ok(f) {
                return Err(ClientError::new(
                    2,
                    format!("the update feed must be an https:// or file:// URL (got {f})"),
                ));
            }
        }
        let feed = raw.map(|f| {
            // A URL naming the entry point itself is accepted too.
            let f = f
                .strip_suffix(windows_feed::ENTRY_POINT)
                .unwrap_or(&f)
                .to_string();
            if f.ends_with('/') {
                f
            } else {
                f + "/"
            }
        });
        Ok(Settings {
            layout,
            feed,
            feed_overridden: overridden,
        })
    }
    pub fn envelope_url(&self) -> Option<String> {
        self.feed
            .as_ref()
            .map(|f| fetch::join(f, windows_feed::ENTRY_POINT))
    }
    pub fn user_dir(&self) -> Result<PathBuf, ClientError> {
        self.layout
            .user_dir()
            .ok_or_else(|| ClientError::new(1, "cannot find %LOCALAPPDATA%"))
    }
    pub fn auto_install(&self) -> bool {
        app_setting(&self.layout, "autoUpdate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    pub fn remote_allowed(&self) -> bool {
        app_setting(&self.layout, "remoteUpdates")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }
    pub fn log(&self, line: &str) {
        if let Ok(d) = self.user_dir() {
            super::fsutil::append_log(&d.join("update.log"), line);
        }
    }
}

/// `thermo update _validate-feed` (publish-windows-release.sh): the client's own checks over a
/// staged release — envelope signature with `keys`, every manifest rule, optionally the package's
/// size and SHA-256 and the expected build. Platform-neutral.
pub fn validate_feed(
    envelope: &Path,
    keys: &[String],
    package: Option<&Path>,
    expect_build: Option<i64>,
) -> Result<WindowsManifest, ClientError> {
    let data = read_bounded(envelope, 128 * 1024)
        .map_err(|e| ClientError::new(12, format!("{}: {e}", envelope.display())))?;
    let m = open_windows(&data, keys).map_err(|e| ClientError::new(12, e.to_string()))?;
    if let Some(b) = expect_build {
        if b != m.build {
            return Err(ClientError::new(
                12,
                format!("invalid manifest: build {}, expected {b}", m.build),
            ));
        }
    }
    if let Some(p) = package {
        verify_package(p, &m).map_err(|e| ClientError::new(12, e.to_string()))?;
    }
    Ok(m)
}

/// Reads a keys file (one base64 key per line, `#` comments).
pub fn read_keys(path: &Path) -> Result<Vec<String>, String> {
    let text = String::from_utf8(read_bounded(path, 64 * 1024).map_err(|e| e.to_string())?)
        .map_err(|_| "not UTF-8".to_string())?;
    Ok(text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect())
}

/// What `apply` should do.
#[derive(Debug, Clone, Default)]
pub struct ApplyOptions {
    pub allow_quarantined: bool,
    pub allow_no_rollback: bool,
    pub timeout: u64,
    pub test: TestHooks,
    /// Run id (fresh if empty).
    pub run_id: String,
    /// Mark the restarted app to open its main window (`--open`).
    pub open: bool,
    /// The release the user (or the scheduled check) confirmed: install exactly this build with
    /// this SHA-256, or nothing (review phase 3, finding 6).
    pub expect: Option<(i64, String)>,
}

#[derive(Debug, Clone)]
pub enum ApplyOutcome {
    /// Nothing installable (the check's verdict).
    Nothing(Box<CheckInfo>),
    Started {
        run_id: String,
        offered: String,
    },
}

/// The reopen mark the restarted app honours (Mac 0.8.1 `reopenMainAfterUpdate`): written by the
/// app when it quits for an update with its window open, or by `thermo update --open`.
pub fn write_reopen(s: &Settings, run_id: &str, build: i64) {
    if let Ok(d) = s.user_dir() {
        let _ = std::fs::create_dir_all(&d);
        let _ = write_json(
            &d.join("reopen.json"),
            &serde_json::json!({"runId": run_id, "build": build, "at": now_iso(),
                "unix": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)}),
        );
    }
}

/// The reopen mark if it is younger than 30 minutes (and removes it).
pub fn take_reopen(s: &Settings) -> Option<Value> {
    let p = s.user_dir().ok()?.join("reopen.json");
    let v: Value = super::fsutil::read_json(&p, 64 * 1024)?;
    let _ = std::fs::remove_file(&p);
    let at = v.get("unix")?.as_u64()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    (now >= at && now - at < 1800).then_some(v)
}

fn last_check_file(s: &Settings) -> Option<PathBuf> {
    s.user_dir().ok().map(|d| d.join("last-check.json"))
}

pub fn last_check(s: &Settings) -> Option<Value> {
    super::fsutil::read_json(&last_check_file(s)?, 1 << 20)
}

/// The Mac's `Updater.explain` texts.
pub fn explain(status: &str, m: &WindowsManifest, stale_floor: Option<i64>) -> String {
    match status {
        "available" => "Update available.".into(),
        "up-to-date" => "Up to date.".into(),
        "downgrade-refused" => "The feed offers an older build; downgrades are refused (use 'thermo update rollback').".into(),
        "requires-newer-windows" => format!("The update requires Windows {} or newer.", m.minimum_os),
        "inconsistent-version" => "Refused: a higher build with a lower version (publisher error).".into(),
        "stale-feed" => format!(
            "Refused: the feed offers build {} but already offered build {} (replayed or rolled-back feed).",
            m.build,
            stale_floor.map(|b| b.to_string()).unwrap_or_else(|| "a newer".into())
        ),
        "quarantined" => format!(
            "Build {} failed its health check here or was rolled back; it is not offered again (thermo update apply --allow-quarantined to retry).",
            m.build
        ),
        other => other.to_string(),
    }
}

pub fn run_options(o: &ApplyOptions) -> RunOptions {
    RunOptions {
        run_id: if o.run_id.is_empty() {
            super::fsutil::new_run_id()
        } else {
            o.run_id.clone()
        },
        timeout: if o.timeout == 0 { 60 } else { o.timeout },
        allow_no_rollback: o.allow_no_rollback,
        test: o.test.clone(),
    }
}

/// Exit code and one line for a finished run.
pub fn describe(r: &RunResult) -> String {
    format!("Result: {} — {}", r.result, r.message)
}

pub fn status_code(st: &StatusInfo) -> i32 {
    let incomplete = st
        .journal
        .as_ref()
        .and_then(|j| j.get("result"))
        .and_then(|r| r.as_str())
        == Some("rollback_incomplete");
    if st.pending && incomplete {
        16
    } else {
        0
    }
}

/// A verified, evaluated entry point.
pub struct Checked {
    pub info: CheckInfo,
    pub envelope: Vec<u8>,
    pub url: String,
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
pub use nowin::*;

/// Other systems: the updater installs through the Windows service only.
#[cfg(not(windows))]
mod nowin {
    use super::*;
    use std::time::Duration;
    fn na() -> ClientError {
        ClientError::new(
            15,
            "Updates are not configured: the Windows updater installs through the ThermoCollector service (Windows only)",
        )
    }
    pub fn status(_: &Settings) -> Result<StatusInfo, ClientError> {
        Err(na())
    }
    pub fn check(_: &Settings, _: bool) -> Result<Checked, ClientError> {
        Err(na())
    }
    pub fn apply(
        _: &Settings,
        _: &ApplyOptions,
        _: &mut dyn FnMut(&str),
    ) -> Result<ApplyOutcome, ClientError> {
        Err(na())
    }
    pub fn rollback(
        _: &Settings,
        _: Option<i64>,
        _: Option<i64>,
        _: &ApplyOptions,
    ) -> Result<String, ClientError> {
        Err(na())
    }
    pub fn recover(_: &Settings) -> Result<Option<String>, ClientError> {
        Err(na())
    }
    pub fn recover_first(_: &Settings, _: &mut dyn FnMut(&str)) -> Result<(), ClientError> {
        Err(na())
    }
    pub fn recover_without_service(_: &Settings) -> Result<Option<String>, ClientError> {
        Ok(None)
    }
    pub fn wait(_: &Settings, _: &str, _: Duration) -> Result<RunResult, ClientError> {
        Err(na())
    }
    pub fn unattended(_: &Settings, _: &str) -> Result<Option<String>, ClientError> {
        Ok(None)
    }
    pub fn remote_update(
        _: &Settings,
        installed: Option<thermo_wire::updates::InstalledVersion>,
    ) -> (
        thermo_wire::UpdateReply,
        Option<Box<dyn FnOnce() + Send + 'static>>,
    ) {
        (
            thermo_wire::UpdateReply::new(
                thermo_wire::UpdateState::Unconfigured,
                installed.as_ref().map(|v| v.version.clone()),
                installed.map(|v| v.build),
                None,
                Some(na().message),
            ),
            None,
        )
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::protocol::{ClientMessage, ServerMessage};
    use crate::update::proto::{Purpose, UpdateRequest, UpdateResponse, CHUNK_BYTES};
    use crate::win::client::CollectorClient;
    use std::io::Read;
    use std::time::{Duration, Instant};
    use thermo_wire::util::base64_encode;

    pub struct Conn {
        client: CollectorClient,
    }

    /// Why the pipe cannot be opened, as an exit code: not installed / not permitted = 11,
    /// installed but not running = 17.
    fn connect_error(s: &Settings, e: &str) -> ClientError {
        if e.contains("0x80070005") {
            return ClientError::new(
                11,
                format!("not permitted to use the collector service ({e}); your account must be in the 'Thermo Users' group (reinstall Thermo or ask an administrator)"),
            );
        }
        if e.contains("refusing") {
            return ClientError::new(
                17,
                format!("the collector pipe is not served by the Thermo service: {e}"),
            );
        }
        if s.layout.simulate() {
            if crate::update::sim::not_installed_marker(&s.layout).is_some_and(|m| m.exists()) {
                return ClientError::new(
                    11,
                    "the simulated ThermoCollector service is not installed".to_string(),
                );
            }
            return ClientError::new(
                17,
                format!("the simulated collector service is not running ({e})"),
            );
        }
        match crate::update::effects::scm_state(crate::update::layout::SERVICE_NAME) {
            None => ClientError::new(
                11,
                "the ThermoCollector service is not installed: install Thermo with its MSI first",
            ),
            Some(state) => ClientError::new(
                17,
                format!("degraded: the ThermoCollector service is {state}, not answering ({e}); start it (Services, or 'sc start ThermoCollector' as administrator)"),
            ),
        }
    }

    pub fn connect(s: &Settings) -> Result<Conn, ClientError> {
        let mut last = String::new();
        for attempt in 0..5 {
            match CollectorClient::connect(Some(&s.layout.pipe), "thermo-update", 5000) {
                Ok((client, _hello)) => return Ok(Conn { client }),
                Err(e) => {
                    // All pipe instances busy: retry briefly.
                    if e.contains("0x800700E7") && attempt < 4 {
                        std::thread::sleep(Duration::from_millis(300));
                        last = e;
                        continue;
                    }
                    return Err(connect_error(s, &e));
                }
            }
        }
        Err(connect_error(s, &last))
    }

    impl Conn {
        pub fn send(&mut self, r: UpdateRequest) -> Result<(), ClientError> {
            self.client
                .send(&ClientMessage::Update {
                    request: Box::new(r),
                })
                .map_err(|e| ClientError::new(17, format!("collector service connection: {e}")))
        }
        /// The next update reply (other messages are skipped).
        pub fn reply(&mut self, timeout: Duration) -> Result<UpdateResponse, ClientError> {
            let end = Instant::now() + timeout;
            loop {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(ClientError::new(
                        1,
                        "the collector service did not answer in time",
                    ));
                }
                match self.client.recv(left.as_millis().clamp(1, 1000) as u32) {
                    Ok(Some(ServerMessage::Update { reply })) => return Ok(*reply),
                    Ok(Some(ServerMessage::Error { message })) => {
                        return Err(ClientError::new(1, format!("collector service: {message}")))
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        return Err(ClientError::new(
                            17,
                            format!("collector service connection: {e}"),
                        ))
                    }
                }
            }
        }
        /// An early error during an upload (non-blocking).
        fn poll_error(&mut self) -> Result<(), ClientError> {
            match self.client.recv(0) {
                Ok(Some(ServerMessage::Update { reply })) => match *reply {
                    UpdateResponse::Error { code, message } => Err(ClientError::new(code, message)),
                    _ => Ok(()),
                },
                Ok(_) => Ok(()),
                Err(e) => Err(ClientError::new(
                    17,
                    format!("collector service connection: {e}"),
                )),
            }
        }
        pub fn request(&mut self, r: UpdateRequest) -> Result<UpdateResponse, ClientError> {
            self.send(r)?;
            match self.reply(Duration::from_secs(60))? {
                UpdateResponse::Error { code, message } => Err(ClientError::new(code, message)),
                other => Ok(other),
            }
        }
        /// begin → chunks → commit. Returns the commit's reply.
        pub fn upload(
            &mut self,
            purpose: Purpose,
            envelope: &[u8],
            package: &Path,
            expect_build: Option<i64>,
            allow_quarantined: bool,
            options: RunOptions,
        ) -> Result<UpdateResponse, ClientError> {
            let ready = self.request(UpdateRequest::Begin {
                purpose,
                envelope: base64_encode(envelope),
                expect_build,
                allow_quarantined,
            })?;
            let UpdateResponse::Ready { size, chunk } = ready else {
                return Err(ClientError::new(1, format!("unexpected reply {ready:?}")));
            };
            let mut f = std::fs::File::open(package)
                .map_err(|e| ClientError::new(1, format!("{}: {e}", package.display())))?;
            let mut buf = vec![0u8; chunk.clamp(4096, CHUNK_BYTES)];
            let mut sent = 0i64;
            loop {
                let n = f
                    .read(&mut buf)
                    .map_err(|e| ClientError::new(1, format!("{}: {e}", package.display())))?;
                if n == 0 {
                    break;
                }
                sent += n as i64;
                if sent > size {
                    return Err(ClientError::new(
                        12,
                        format!(
                            "{} is larger than the signed size {size}",
                            package.display()
                        ),
                    ));
                }
                self.send(UpdateRequest::Chunk {
                    data: base64_encode(&buf[..n]),
                })?;
                self.poll_error()?;
            }
            // The service starts the runner before it answers the commit: from here on a lost
            // answer is not a refusal (review round 3, finding 11). Its own refusal is definite.
            let install = (purpose == Purpose::Install).then(|| options.run_id.clone());
            let lost = |e: ClientError| match &install {
                Some(run_id) => e.uncertain(run_id),
                None => e,
            };
            self.send(UpdateRequest::Commit { options }).map_err(lost)?;
            match self.reply(Duration::from_secs(60)).map_err(lost)? {
                UpdateResponse::Error { code, message } => Err(ClientError::new(code, message)),
                other => Ok(other),
            }
        }
    }

    pub fn status(s: &Settings) -> Result<StatusInfo, ClientError> {
        // A connection that closes mid-request is a service restarting (an install replaces it):
        // try again briefly. A pipe that does not exist fails at once.
        let mut last = None;
        for attempt in 0..4 {
            let mut c = connect(s)?;
            match c.request(UpdateRequest::Status) {
                Ok(UpdateResponse::Status(st)) => return Ok(*st),
                Ok(other) => {
                    return Err(ClientError::new(1, format!("unexpected reply {other:?}")))
                }
                Err(e) if e.code == 17 && attempt < 3 => {
                    last = Some(e);
                    std::thread::sleep(Duration::from_secs(1));
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| ClientError::new(17, "the collector service did not answer")))
    }

    /// The service is not running (for example the new build does not start) while an update is
    /// interrupted: an **administrator's** `thermo update status` starts the recovery runner itself,
    /// from the newest runner copy in the SYSTEM-only store (the build that started the update), or
    /// the installed service binary. Both are admin-only images. Ok(None) = nothing pending, or the
    /// store is not readable (not an administrator), or a runner holds the lock.
    pub fn recover_without_service(s: &Settings) -> Result<Option<String>, ClientError> {
        use crate::update::fsutil::Lock;
        use crate::update::txn::Journal;
        let l = &s.layout;
        // Only an administrator can read the SYSTEM-only journal; anybody else stops here.
        let Some(j) = Journal::load(&l.journal()).filter(|j| j.pending()) else {
            return Ok(None);
        };
        // Secure (or take over) the store exactly as the service would before using it.
        crate::update::service::configure(l.sim.clone());
        crate::update::service::prepare().map_err(|e| ClientError::new(1, e))?;
        if !matches!(Lock::try_acquire(&l.lock()), Ok(Some(_))) {
            return Ok(None);
        }
        // The protected entry point survives `msiexec /x` (review phase 3, finding 2); else the
        // newest runner copy; else the installed service binary.
        let entry = l.bin().join(crate::update::layout::RECOVER_EXE);
        let newest = std::fs::read_dir(l.bin())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("thermo-update-runner-")
            })
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .max()
            .map(|(_, p)| p);
        let exe = Some(entry)
            .filter(|p| p.is_file())
            .or(newest)
            .unwrap_or_else(|| l.install_dir.join(crate::update::layout::SERVICE_EXE));
        let id = format!("recover-{}", crate::update::fsutil::new_run_id());
        s.log(&format!(
            "the service is not running; recovering transaction {} with {} (run {id})",
            j.id,
            exe.display()
        ));
        // Only LocalSystem can restart the stopped apps in their sessions: the run goes to the
        // one-off SYSTEM task (review phase 3 round 2, finding 11); only if that cannot be set up
        // does this administrator run it (a stopped app then keeps the recovery pending, 16).
        if !crate::update::effects::is_system(l) {
            let entry = l.bin().join(crate::update::layout::RECOVER_EXE);
            let handed = (|| {
                if !entry.is_file() {
                    std::fs::copy(&exe, &entry).map_err(|e| format!("{}: {e}", entry.display()))?;
                }
                crate::update::fsutil::write_json(
                    &l.run_request(&id),
                    &crate::update::runner::RunRequest::recover(&id),
                )
                .map_err(|e| e.to_string())?;
                crate::update::runner::recover_as_system(l, &id)
            })();
            match handed {
                Ok(()) => {
                    s.log(&format!(
                        "run {id}: handed to SYSTEM ({})",
                        crate::update::effects::now_task(&id)
                    ));
                    return Ok(Some(id));
                }
                Err(e) => s.log(&format!(
                    "run {id}: cannot hand the recovery to SYSTEM ({e}); recovering as this administrator"
                )),
            }
        }
        crate::update::service::spawn_runner(
            l,
            &exe,
            crate::update::runner::RunRequest::recover(&id),
        )
        .map_err(|e| ClientError::new(1, e))?;
        Ok(Some(id))
    }

    /// A run's result file read directly (an administrator, while the service is down).
    fn result_file(s: &Settings, run_id: &str) -> Option<RunResult> {
        super::super::fsutil::read_json(&s.layout.run_result(run_id), 1 << 20)
    }

    fn fetch_envelope(url: &str) -> Result<Vec<u8>, ClientError> {
        Ok(fetch::get(url, 128 * 1024, Duration::from_secs(30))?)
    }

    fn ask_check(
        conn: &mut Conn,
        envelope: &[u8],
        allow_q: bool,
    ) -> Result<CheckInfo, ClientError> {
        match conn.request(UpdateRequest::Check {
            envelope: base64_encode(envelope),
            allow_quarantined: allow_q,
        })? {
            UpdateResponse::Checked(c) => Ok(*c),
            other => Err(ClientError::new(1, format!("unexpected reply {other:?}"))),
        }
    }

    /// Fetch the entry point and let the service verify and evaluate it.
    pub fn check(s: &Settings, allow_q: bool) -> Result<Checked, ClientError> {
        let url = s.envelope_url().ok_or_else(|| {
            ClientError::new(
                15,
                "updates are not configured: no feed URL (use --feed, or Settings → Updates)",
            )
        })?;
        let mut conn = connect(s)?;
        let envelope = fetch_envelope(&url)?;
        let info = ask_check(&mut conn, &envelope, allow_q)?;
        if let Some(f) = last_check_file(s) {
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = write_json(
                &f,
                &serde_json::json!({"checkedAt": now_iso(), "status": info.status,
                    "installed": format!("{} (build {})", info.installed.version, info.installed.build),
                    "available": info.manifest.offered(), "version": info.manifest.version,
                    "build": info.manifest.build, "notes": info.manifest.notes, "feed": url}),
            );
        }
        Ok(Checked {
            info,
            envelope,
            url,
        })
    }

    fn download(
        s: &Settings,
        m: &WindowsManifest,
        url: &str,
        say: &mut dyn FnMut(&str),
    ) -> Result<PathBuf, ClientError> {
        let dir = s.user_dir()?.join("staged").join(m.build.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .map_err(|e| ClientError::new(1, format!("{}: {e}", dir.display())))?;
        let file = dir.join(windows_feed::msi_name(&m.version, m.build));
        // Manifest URLs are relative to the feed root (where stable.json lives), also for the
        // immutable copies in releases/<build>/.
        let pkg_url = fetch::join(&fetch::dir_of(url), &m.url);
        say(&format!("Downloading {pkg_url} ({} bytes)", m.size));
        s.log(&format!("download {pkg_url}"));
        let deadline = Duration::from_secs(300.max(m.size as u64 / 250_000));
        fetch::to_file(&pkg_url, m.size as u64, deadline, &file)?;
        verify_package(&file, m).map_err(|e| ClientError::new(12, e.to_string()))?;
        say("Package size and SHA-256 verified");
        Ok(file)
    }

    /// Makes sure the store can roll back: uploads a verified package of the installed build
    /// (`releases/<build>/stable.json` of the feed) if the service has none.
    fn seed(
        s: &Settings,
        conn: &mut Conn,
        feed_url: &str,
        installed: i64,
        allow_no_rollback: bool,
        say: &mut dyn FnMut(&str),
    ) -> Result<(), ClientError> {
        let seed_url = fetch::join(
            &fetch::dir_of(feed_url),
            &windows_feed::release_envelope(installed),
        );
        let result = (|| {
            let env = fetch_envelope(&seed_url)?;
            let info = ask_check(conn, &env, true)?;
            if info.manifest.build != installed {
                return Err(ClientError::new(
                    12,
                    format!(
                        "{seed_url} is build {}, not the installed build {installed}",
                        info.manifest.build
                    ),
                ));
            }
            let file = download(s, &info.manifest, feed_url, say)?;
            conn.upload(
                Purpose::Seed,
                &env,
                &file,
                Some(installed),
                true,
                RunOptions::default(),
            )?;
            let _ = std::fs::remove_file(&file);
            say(&format!(
                "Stored a verified package of the installed build {installed} for rollback"
            ));
            Ok(())
        })();
        match result {
            Ok(()) => Ok(()),
            Err(e) if allow_no_rollback => {
                say(&format!("No rollback package for build {installed} ({}); continuing without one (--allow-no-rollback)", e.message));
                Ok(())
            }
            Err(e) => Err(ClientError::new(
                if e.code == 12 { 12 } else { 1 },
                format!(
                    "no verified package of the installed build {installed} is available, so a failed update could not be rolled back ({}); nothing was changed. Use --allow-no-rollback to install anyway",
                    e.message
                ),
            )),
        }
    }

    /// Recovers an interrupted transaction first (if any), then checks, downloads, uploads and
    /// starts the install. The service restarts during the install; use [`wait`] for the result.
    pub fn apply(
        s: &Settings,
        o: &ApplyOptions,
        say: &mut dyn FnMut(&str),
    ) -> Result<ApplyOutcome, ClientError> {
        recover_first(s, say)?;
        let c = check(s, o.allow_quarantined)?;
        if let Some((build, sha)) = &o.expect {
            let m = &c.info.manifest;
            if m.build != *build || m.sha256 != *sha {
                return Err(ClientError::new(
                    1,
                    format!(
                        "the feed now offers {}, not the confirmed build {build}; nothing was installed — check again",
                        m.offered()
                    ),
                ));
            }
        }
        if c.info.status != "available" {
            return Ok(ApplyOutcome::Nothing(Box::new(c.info)));
        }
        let m = c.info.manifest.clone();
        say(&format!(
            "Update {} (build {}) → {}{}",
            c.info.installed.version,
            c.info.installed.build,
            m.offered(),
            if s.layout.simulate() {
                " [simulation]"
            } else {
                ""
            }
        ));
        if !m.notes.is_empty() {
            say(&m.notes);
        }
        let mut conn = connect(s)?;
        if !c.info.rollback_package {
            seed(
                s,
                &mut conn,
                &c.url,
                c.info.installed.build,
                o.allow_no_rollback,
                say,
            )?;
        }
        let file = download(s, &m, &c.url, say)?;
        let options = run_options(o);
        let run_id = options.run_id.clone();
        if o.open {
            write_reopen(s, &run_id, m.build);
        }
        let r = conn.upload(
            Purpose::Install,
            &c.envelope,
            &file,
            Some(m.build),
            o.allow_quarantined,
            options,
        )?;
        let _ = std::fs::remove_file(&file);
        match r {
            UpdateResponse::Started { run_id } => {
                say(&format!(
                    "Installing {} — the service restarts (run {run_id})",
                    m.offered()
                ));
                s.log(&format!("run {run_id}: install of {} started", m.offered()));
                Ok(ApplyOutcome::Started {
                    run_id,
                    offered: m.offered(),
                })
            }
            other => {
                Err(ClientError::new(1, format!("unexpected reply {other:?}")).uncertain(&run_id))
            }
        }
    }

    /// Every apply and rollback recovers an interrupted transaction first (Mac rule; review phase 3,
    /// finding 7): busy (a runner holds the lock) = exit 5; a recovery that stays incomplete = its
    /// code (16).
    pub fn recover_first(s: &Settings, say: &mut dyn FnMut(&str)) -> Result<(), ClientError> {
        let st = status(s)?;
        if st.busy {
            return Err(ClientError::new(
                5,
                "another update, rollback or recovery is in progress (see 'thermo update status')",
            ));
        }
        if st.pending {
            say("An interrupted update is recovered first.");
            if let Some(run) = recover(s)? {
                let r = wait(s, &run, Duration::from_secs(1800))?;
                say(&format!("Recovered: {} — {}", r.result, r.message));
                if r.pending || r.exit_code == 16 {
                    return Err(ClientError::new(r.exit_code, r.message));
                }
            }
        }
        Ok(())
    }

    /// Starts a rollback (target rules are the service's: see Docs/UPDATES.md).
    pub fn rollback(
        s: &Settings,
        to: Option<i64>,
        expect_current: Option<i64>,
        o: &ApplyOptions,
    ) -> Result<String, ClientError> {
        let options = run_options(o);
        match connect(s)?.request(UpdateRequest::Rollback {
            to,
            expect_current,
            options,
        })? {
            UpdateResponse::Started { run_id } => Ok(run_id),
            UpdateResponse::Result(r) => Err(ClientError::new(r.exit_code, r.message)),
            other => Err(ClientError::new(1, format!("unexpected reply {other:?}"))),
        }
    }

    /// Asks the service to recover a pending transaction. Some(run id) = a recovery runs.
    pub fn recover(s: &Settings) -> Result<Option<String>, ClientError> {
        match connect(s)?.request(UpdateRequest::Recover)? {
            UpdateResponse::Started { run_id } => Ok(Some(run_id)),
            _ => Ok(None),
        }
    }

    /// The app's scheduled check (Mac 0.14 `UpdateMonitor.periodic`: 2 minutes after start, then
    /// every 4 hours). With "Install new versions automatically" (`autoUpdate`, off by default) a
    /// newer build is installed without asking; a build that failed its health check is quarantined
    /// by the service and not offered again, so this cannot loop. Some(run id) = an install started.
    pub fn unattended(s: &Settings, why: &str) -> Result<Option<String>, ClientError> {
        if !s.auto_install() {
            return Ok(None);
        }
        let c = check(s, false)?;
        if c.info.status != "available" {
            return Ok(None);
        }
        s.log(&format!(
            "gui: unattended install of {} ({why})",
            c.info.manifest.offered()
        ));
        let o = ApplyOptions {
            expect: Some((c.info.manifest.build, c.info.manifest.sha256.clone())),
            ..Default::default()
        };
        match apply(s, &o, &mut |_| {})? {
            ApplyOutcome::Started { run_id, .. } => Ok(Some(run_id)),
            ApplyOutcome::Nothing(_) => Ok(None),
        }
    }

    /// "Update All Macs" asked by another host (`update` request, Mac 0.14 `remoteRequest`): this
    /// host runs its **own** check with its own feed, keys and rules; the request names nothing.
    /// Returns the reply and, when an install should start, the job to run in the background.
    /// The share server answers at most one request per 20 s (`remote_update::Throttle`).
    pub fn remote_update(
        s: &Settings,
        fallback: Option<thermo_wire::updates::InstalledVersion>,
    ) -> (
        thermo_wire::UpdateReply,
        Option<Box<dyn FnOnce() + Send + 'static>>,
    ) {
        use thermo_wire::{UpdateReply, UpdateState};
        let st = status(s).ok();
        let installed = st.as_ref().and_then(|x| x.installed.clone()).or(fallback);
        let reply = |state, offered: Option<String>, message: Option<String>| {
            UpdateReply::new(
                state,
                installed.as_ref().map(|v| v.version.clone()),
                installed.as_ref().map(|v| v.build),
                offered,
                message,
            )
        };
        if !s.remote_allowed() {
            return (reply(UpdateState::Disabled, None, None), None);
        }
        let Some(st) = st else {
            let e = status(s).err().map(|e| e.message);
            return (reply(UpdateState::Failed, None, e), None);
        };
        if s.feed.is_none() || st.trusted_keys == 0 {
            return (reply(UpdateState::Unconfigured, None, None), None);
        }
        if st.busy || st.pending {
            return (reply(UpdateState::Busy, None, None), None);
        }
        match check(s, false) {
            Err(e) => (reply(UpdateState::Failed, None, Some(e.message)), None),
            Ok(c) if c.info.status == "available" => {
                let offered = c.info.manifest.offered();
                s.log(&format!(
                    "gui: unattended install of {offered} (asked by another host)"
                ));
                let s2 = s.clone();
                let o = ApplyOptions {
                    expect: Some((c.info.manifest.build, c.info.manifest.sha256.clone())),
                    ..Default::default()
                };
                let job: Box<dyn FnOnce() + Send> = Box::new(move || {
                    if let Err(e) = apply(&s2, &o, &mut |_| {}) {
                        s2.log(&format!("remote update not installed: {}", e.message));
                    }
                });
                (reply(UpdateState::Started, Some(offered), None), Some(job))
            }
            Ok(c) if c.info.status == "up-to-date" => {
                (reply(UpdateState::UpToDate, None, None), None)
            }
            Ok(c) => (
                reply(UpdateState::Refused, None, Some(c.info.explain)),
                None,
            ),
        }
    }

    /// Waits for a run's result across service restarts (the install replaces the service). If the
    /// runner died (no lock holder, journal still pending), asks for recovery, which finishes the
    /// same run id.
    pub fn wait(s: &Settings, run_id: &str, deadline: Duration) -> Result<RunResult, ClientError> {
        let end = Instant::now() + deadline;
        // Not at once: whoever started this run (or the service) is usually recovering already.
        let mut last_recover = Instant::now();
        let mut unknown_since: Option<Instant> = None;
        let mut last_err = String::new();
        let mut retries = 0;
        let mut last_retry = Instant::now() - Duration::from_secs(60);
        while Instant::now() < end {
            // A handed run that died before its result is handed again under the same id, with
            // or without a service (review phase 3 round 4, finding 15).
            if retries < crate::update::runner::HANDED_RETRIES
                && last_retry.elapsed() > Duration::from_secs(5)
                && crate::update::runner::handed_state(&s.layout, run_id)
                    == crate::update::runner::Handed::Dead
            {
                retries += 1;
                last_retry = Instant::now();
                if let Err(e) = crate::update::runner::retry_handed(&s.layout, run_id) {
                    s.log(&format!("run {run_id}: handing it again failed: {e}"));
                }
            }
            match connect(s).and_then(|mut c| {
                c.request(UpdateRequest::Result {
                    run_id: run_id.to_string(),
                })
            }) {
                Ok(UpdateResponse::Result(r)) => return Ok(r),
                Ok(UpdateResponse::Pending { .. }) => {
                    unknown_since = None;
                    if let Ok(st) = status(s) {
                        if !st.busy
                            && st.pending
                            && last_recover.elapsed() > Duration::from_secs(20)
                        {
                            s.log(&format!(
                                "run {run_id}: no runner holds the lock; asking for recovery"
                            ));
                            last_recover = Instant::now();
                            let _ = recover(s);
                        }
                    }
                }
                Ok(UpdateResponse::Unknown { .. }) => {
                    let since = *unknown_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(90) {
                        return Err(ClientError::new(
                            1,
                            format!("the service knows no run {run_id}"),
                        ));
                    }
                }
                Ok(other) => last_err = format!("{other:?}"),
                Err(e) => {
                    // The service is down: the result may already be on disk, or (an
                    // administrator) a recovery can be started without it.
                    if let Some(r) = result_file(s, run_id) {
                        return Ok(r);
                    }
                    // 17 = installed but not running; 11 = not installed at all (the downgrade
                    // fallback's uninstall) — both may hide an interrupted transaction.
                    if (e.code == 17 || e.code == 11)
                        && last_recover.elapsed() > Duration::from_secs(20)
                        && !crate::update::runner::handed_in_flight(&s.layout, run_id)
                    {
                        last_recover = Instant::now();
                        if let Ok(Some(id)) = recover_without_service(s) {
                            s.log(&format!(
                                "run {run_id}: the service is down; started recovery {id}"
                            ));
                        }
                    }
                    last_err = e.message
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Err(ClientError::new(
            1,
            format!("no result from the update run {run_id} yet ({last_err}); see 'thermo update status'"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::ClientError;

    /// Review round 3, finding 11: a lost answer to the install request carries the run id (and
    /// says so); every other error is definite.
    #[test]
    fn a_lost_install_answer_names_its_run() {
        let definite = ClientError::new(12, "SHA-256 differs");
        assert_eq!(definite.uncertain_run, None);
        let lost =
            ClientError::new(17, "collector service connection: broken pipe").uncertain("r9");
        assert_eq!(lost.uncertain_run.as_deref(), Some("r9"));
        assert_eq!(lost.code, 17, "the CLI exit code is unchanged");
        assert!(lost.message.contains("run r9") && lost.message.contains("may have started"));
    }
}

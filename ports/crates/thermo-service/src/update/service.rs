//! The service side of an update: one [`PipeSession`] per pipe connection handles
//! `ClientMessage::Update` requests ([`super::proto`]). It verifies with the admin-only keys,
//! keeps the stale-feed floor and quarantine (`policy.json`, SYSTEM-only), receives the package
//! bytes into its own store, and starts the runner ([`super::runner`]) — a copy of this very binary in
//! the SYSTEM-only store — which survives the MSI stopping this service.

use super::fsutil::{now_iso, read_json, write_json, Lock};
use super::layout::Layout;
use super::proto::{
    CheckInfo, Purpose, RunOptions, RunResult, StatusInfo, UpdateRequest, UpdateResponse,
    CHUNK_BYTES, MAX_ENVELOPE_B64,
};
use super::runner::RunRequest;
use super::store::Store;
use super::txn::{apply_policy, Journal};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use thermo_core::update::{decision_name, open_windows, Sha256Stream, WindowsManifest};
use thermo_wire::updates::{InstalledVersion, UpdateDecision, UpdatePolicy};
use thermo_wire::util::base64_decode;

static LAYOUT: OnceLock<Layout> = OnceLock::new();
static HELD: Mutex<Vec<super::acl::Handle>> = Mutex::new(Vec::new());
static PREPARED: OnceLock<Result<(), String>> = OnceLock::new();

/// Called once by `main` before the server starts: `Some(root)` = a simulation root (already
/// accepted by `layout::simulation_root`).
pub fn configure(sim_root: Option<PathBuf>) {
    let _ = LAYOUT.set(match sim_root {
        Some(r) => Layout::simulation(&r),
        None => Layout::real(),
    });
}

pub fn layout() -> &'static Layout {
    LAYOUT.get_or_init(Layout::real)
}

/// What this service process is: the real build, or the simulated product it serves.
pub fn self_version() -> InstalledVersion {
    let l = layout();
    if l.simulate() {
        if let Some(p) = super::sim::product(l) {
            return InstalledVersion {
                version: p.version,
                build: p.reported_build.unwrap_or(p.build),
            };
        }
    }
    super::version::this()
}

/// The installed product (the running service is it; in a simulation the product files).
pub fn installed_now() -> Option<InstalledVersion> {
    let l = layout();
    if l.simulate() {
        super::sim::installed(l)
    } else {
        Some(super::version::this())
    }
}

/// Creates and secures `%ProgramData%\Thermo` and `…\Updates` (handles kept for the process life)
/// and the subdirectories. Idempotent.
pub fn prepare() -> Result<(), String> {
    PREPARED
        .get_or_init(|| {
            let l = layout();
            if let Some(root) = &l.sim {
                let d = root.join("ProgramData");
                std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            use super::acl::{entry, remove_planted, secure_dir, DATA_SDDL, STORE_SDDL};
            let me = if l.simulate() {
                crate::win::security::current_user_sid()
            } else {
                None
            };
            let parent = secure_dir(&l.data_dir, DATA_SDDL)?;
            // `%ProgramData%` lets ordinary users create folders: anything somebody else planted
            // where the store or its parts belong (a junction, a foreign tree, a hard-linked log)
            // is removed before the store is (re)created, never used.
            let planted = |p: &std::path::Path, dir: bool| {
                entry(p, me.as_deref()).is_some_and(|e| {
                    e.reparse || !e.owner_trusted || e.dir != dir || (!dir && e.links != 1)
                })
            };
            if planted(&l.root, true) {
                // Not the store's own log: it lies inside the tree being rejected (review phase 3,
                // finding 1). The service log (or stderr) is outside it.
                crate::win::server::log(format!(
                    "updater: removing a foreign {} before creating the update store",
                    l.root.display()
                ));
                remove_planted(&l.root)?;
            }
            let store = secure_dir(&l.root, STORE_SDDL)?;
            if let Ok(mut h) = HELD.lock() {
                h.push(parent);
                h.push(store);
            }
            for d in [l.runs(), l.store(), l.incoming(), l.bin(), l.logs()] {
                if planted(&d, true) {
                    remove_planted(&d)?;
                }
                std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            for f in [
                l.log_file(),
                l.journal(),
                l.policy(),
                l.policy_lock(),
                l.lock(),
            ] {
                if planted(&f, false) {
                    remove_planted(&f)?;
                }
            }
            Ok(())
        })
        .clone()
}

/// The service's trust anchor: `<install dir>\keys\UpdatePublicKeys.txt`, which must be writable
/// by administrators only. Err((exit code, reason)).
pub fn trusted_keys() -> Result<Vec<String>, (i32, String)> {
    let l = layout();
    let f = l.keys_file();
    if !f.is_file() {
        return Err((
            15,
            format!(
                "updates are not configured: no trusted update keys ({})",
                f.display()
            ),
        ));
    }
    let me = if l.simulate() {
        crate::win::security::current_user_sid()
    } else {
        None
    };
    for p in [f.clone(), l.install_dir.join("keys"), l.install_dir.clone()] {
        super::acl::admin_only(&p, me.as_deref())
            .map_err(|e| (12, format!("untrusted update keys: {e}")))?;
    }
    let keys = super::client::read_keys(&f).map_err(|e| (12, format!("{}: {e}", f.display())))?;
    if thermo_core::update::public_keys(&keys).is_empty() {
        return Err((
            15,
            format!(
                "updates are not configured: {} lists no valid key",
                f.display()
            ),
        ));
    }
    Ok(keys)
}

#[repr(C)]
struct OsVersionInfo {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
}

/// Windows version (major, minor, build), without the compatibility shims of GetVersionEx.
pub fn os_version() -> (i64, i64, i64) {
    let mut v = OsVersionInfo {
        size: std::mem::size_of::<OsVersionInfo>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        csd: [0; 128],
    };
    unsafe { RtlGetVersion(&mut v) };
    (v.major as i64, v.minor as i64, v.build as i64)
}

/// The policy for display (status); an unreadable file shows as defaults here only.
pub fn load_policy() -> UpdatePolicy {
    super::policy::load(&layout().policy()).unwrap_or_default()
}

/// Terminal policy of the last journal, again (idempotent; covers a crash between the journal and
/// policy.json). Under the policy lock (review phase 3, finding 9).
pub fn finalize(j: &Journal) {
    let l = layout();
    let r = super::policy::update(&l.policy(), &l.policy_lock(), |p| {
        let before = p.clone();
        apply_policy(p, j);
        *p != before
    });
    match r {
        Ok((true, p)) => l.log(&format!(
            "policy after transaction {}: quarantine {:?}, highest seen {}",
            j.id,
            p.quarantine.iter().map(|q| q.build).collect::<Vec<_>>(),
            p.highest_seen_build
        )),
        Ok((false, _)) => {}
        Err(e) => l.log(&format!(
            "policy after transaction {}: NOT saved: {e}",
            j.id
        )),
    }
}

pub fn pending_journal() -> Option<Journal> {
    Journal::load(&layout().journal()).filter(|j| j.pending())
}

fn err(code: i32, message: impl Into<String>) -> UpdateResponse {
    UpdateResponse::Error {
        code,
        message: message.into(),
    }
}

/// At service start: secure the store, apply the last journal's policy, and recover an interrupted
/// transaction if nobody holds the lock (the runner of a running update holds it).
pub fn on_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(on_start_once);
}

fn on_start_once() {
    let l = layout();
    if let Err(e) = prepare() {
        crate::win::server::log(format!("updater: store unavailable: {e}"));
        return;
    }
    if let Some(last) = Journal::load(&l.journal()) {
        finalize(&last);
    }
    if let Some(j) = pending_journal() {
        if Lock::held(&l.lock()) {
            return;
        }
        let id = format!("recover-{}", super::fsutil::new_run_id());
        l.log(&format!(
            "service start: transaction {} is pending; starting recovery {id}",
            j.id
        ));
        match start_runner(RunRequest::recover(&id)) {
            Ok(()) => crate::win::server::log(format!(
                "updater: recovering transaction {} (run {id})",
                j.id
            )),
            Err(e) => crate::win::server::log(format!("updater: cannot start recovery: {e}")),
        }
    }
}

/// Runner starts in progress in this service, from before the upload/rollback lock is released to
/// the runner's record written: the status answers busy meanwhile (review rounds 4 and 5).
static STARTING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Starting;
impl Starting {
    fn new() -> Starting {
        STARTING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Starting
    }
}
impl Drop for Starting {
    fn drop(&mut self) {
        STARTING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Writes the request and starts the runner (a copy of this binary in the SYSTEM-only store).
pub fn start_runner(req: RunRequest) -> Result<(), String> {
    let _starting = Starting::new();
    prepare()?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    spawn_runner(layout(), &exe, req)
}

/// Copies `exe` (an admin-only image: this service's own, or a runner copy already in the
/// SYSTEM-only store) to `bin\thermo-update-runner-<run>.exe`, writes the request and starts it.
pub fn spawn_runner(l: &Layout, exe: &std::path::Path, req: RunRequest) -> Result<(), String> {
    write_json(&l.run_request(&req.run_id), &req).map_err(|e| e.to_string())?;
    // The name the process menu refuses as Thermo itself (`process_control::RUNNER_PREFIX`).
    let copy = l.bin().join(format!(
        "{}{}.exe",
        thermo_core::process_control::RUNNER_PREFIX,
        req.run_id
    ));
    std::fs::copy(exe, &copy).map_err(|e| format!("copy the runner: {e}"))?;
    // The protected recovery entry point (kept current; in use = the running copy stays).
    let entry = l.bin().join(super::layout::RECOVER_EXE);
    if exe != entry {
        let _ = std::fs::copy(exe, &entry);
    }
    // Older runner copies (a running one cannot be deleted, which is fine).
    for e in std::fs::read_dir(l.bin()).into_iter().flatten().flatten() {
        if e.path() != copy && e.path() != entry {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(l.logs().join("runner.out"))
        .map_err(|e| e.to_string())?;
    let spawn = |flags: u32| {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(&copy);
        c.args(["--update-runner", "--run", &req.run_id]);
        if let Some(root) = &l.sim {
            c.arg("--update-sim-root").arg(root);
        }
        c.current_dir(&l.root)
            .stdin(Stdio::null())
            .stdout(out.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .stderr(out.try_clone().map(Stdio::from).unwrap_or(Stdio::null()))
            .creation_flags(flags)
            .spawn()
    };
    use super::effects::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    super::effects::no_inherit_std();
    let child = spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP))
        .map_err(|e| format!("start the runner: {e}"))?;
    // The runner's record: until it publishes its result, a live runner is update activity even
    // before it holds the lock, and it acts only once this record names it (`activity::recorded`;
    // review rounds 4 and 5). Without a record it gives up on its own, so a failure here is an
    // error, not a logged success.
    let pid = child.id();
    let created = super::effects::creation_time(pid)
        .ok_or_else(|| format!("run {}: the runner's identity cannot be read", req.run_id))?;
    write_json(
        &super::runner::accepted(l, &req.run_id),
        &super::runner::Accepted {
            pid,
            created,
            at: now_iso(),
        },
    )
    .map_err(|e| format!("run {}: cannot record the runner: {e}", req.run_id))?;
    l.log(&format!(
        "run {}: runner started (pid {pid}, {})",
        req.run_id, req.mode
    ));
    Ok(())
}

fn status_info() -> StatusInfo {
    let l = layout();
    let store_problem = prepare().err();
    let (trusted, keys_problem) = match trusted_keys() {
        Ok(k) => (k.len(), None),
        Err((_, e)) => (0, Some(e)),
    };
    // One read under the update lock: activity and journal together (review round 5, finding 15).
    let now = super::activity::snapshot(
        l,
        &|| STARTING.load(std::sync::atomic::Ordering::SeqCst) > 0,
        &super::effects::alive,
    );
    let journal = now.journal;
    let me = self_version();
    StatusInfo {
        simulate: l.simulate(),
        installed: installed_now(),
        service_version: me.version,
        service_build: me.build,
        trusted_keys: trusted,
        keys_problem,
        policy: load_policy(),
        store: Store::new(l.store()).summary(),
        busy: now.busy.is_some(),
        activity: now.busy,
        pending: journal.as_ref().is_some_and(|j| j.pending()),
        journal: journal.and_then(|j| serde_json::to_value(j).ok()),
        os: os_version(),
        log: l.log_file().display().to_string(),
        store_problem,
    }
}

/// Verify an envelope (base64) with the trusted keys and evaluate it against what is installed.
/// Raises the stale-feed floor unless the offer is stale.
fn evaluate(
    envelope_b64: &str,
    allow_q: bool,
) -> Result<(Vec<u8>, CheckInfo), Box<UpdateResponse>> {
    if envelope_b64.len() > MAX_ENVELOPE_B64 {
        return Err(Box::new(err(12, "invalid signed envelope: too large")));
    }
    let envelope = base64_decode(envelope_b64)
        .ok_or_else(|| Box::new(err(12, "invalid signed envelope: not base64")))?;
    let keys = trusted_keys().map_err(|(c, m)| Box::new(err(c, m)))?;
    let m = open_windows(&envelope, &keys).map_err(|e| Box::new(err(12, e.to_string())))?;
    let installed = installed_now().ok_or_else(|| Box::new(err(1, "Thermo is not installed")))?;
    // Evaluate and raise the floor in one locked read-modify-write; an offer whose floor could
    // not be saved is not answered (review phase 3, finding 9).
    let l = layout();
    let os = os_version();
    let (d, _) = super::policy::update(&l.policy(), &l.policy_lock(), |p| {
        let d = m.evaluate(&installed, p, os, allow_q);
        if !matches!(d, UpdateDecision::StaleFeed(_)) {
            p.see(m.build);
        }
        d
    })
    .map_err(|e| Box::new(err(1, format!("the update policy cannot be updated: {e}"))))?;
    let floor = match d {
        UpdateDecision::StaleFeed(b) => Some(b),
        _ => None,
    };
    let status = decision_name(&d).to_string();
    let code = match d {
        UpdateDecision::Available => 10,
        UpdateDecision::InconsistentVersion | UpdateDecision::StaleFeed(_) => 12,
        _ => 0,
    };
    let store = Store::new(layout().store());
    let rollback_package = store
        .get(installed.build)
        .is_some_and(|s| store.verify_integrity(&s).is_ok());
    Ok((
        envelope,
        CheckInfo {
            explain: super::client::explain(&status, &m, floor),
            status,
            code,
            installed,
            manifest: m,
            rollback_package,
        },
    ))
}

struct Upload {
    _lock: Lock,
    purpose: Purpose,
    manifest: WindowsManifest,
    envelope: Vec<u8>,
    file: Option<std::fs::File>,
    path: PathBuf,
    hasher: Sha256Stream,
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.file = None;
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Per-connection state of the update requests (an upload in progress holds the update lock).
pub struct PipeSession {
    pid: u32,
    upload: Option<Upload>,
}

impl PipeSession {
    pub fn new(pid: u32) -> Self {
        PipeSession { pid, upload: None }
    }

    /// The reply, or None (a successful `chunk` is not answered).
    pub fn handle(&mut self, req: UpdateRequest) -> Option<UpdateResponse> {
        let l = layout();
        if let Err(e) = prepare() {
            return Some(err(1, format!("the update store is not usable: {e}")));
        }
        Some(match req {
            UpdateRequest::Status => UpdateResponse::Status(Box::new(status_info())),
            UpdateRequest::Check {
                envelope,
                allow_quarantined,
            } => match evaluate(&envelope, allow_quarantined) {
                Ok((_, c)) => UpdateResponse::Checked(Box::new(c)),
                Err(e) => *e,
            },
            UpdateRequest::Begin {
                purpose,
                envelope,
                expect_build,
                allow_quarantined,
            } => self.begin(purpose, &envelope, expect_build, allow_quarantined),
            UpdateRequest::Chunk { data } => return self.chunk(&data),
            UpdateRequest::Commit { options } => self.commit(options),
            UpdateRequest::Rollback {
                to,
                expect_current,
                options,
            } => rollback(to, expect_current, options),
            UpdateRequest::Recover => recover(),
            UpdateRequest::Result { run_id } => result(&run_id),
            UpdateRequest::ListApps { run_id: _ } => {
                if !Lock::held(&l.lock()) {
                    err(1, "no update is running")
                } else {
                    UpdateResponse::AppsNotified {
                        apps: super::apps::list(),
                    }
                }
            }
            UpdateRequest::QuitApps { run_id, apps } => {
                if !Lock::held(&l.lock()) {
                    err(1, "no update is running")
                } else {
                    l.log(&format!(
                        "run {run_id}: asking running apps to quit (requested by pid {})",
                        self.pid
                    ));
                    UpdateResponse::AppsNotified {
                        apps: super::apps::quit(&run_id, &apps),
                    }
                }
            }
        })
    }

    fn begin(
        &mut self,
        purpose: Purpose,
        envelope: &str,
        expect: Option<i64>,
        allow_q: bool,
    ) -> UpdateResponse {
        let l = layout();
        self.upload = None;
        // A status read holds the lock for a moment (activity::snapshot): retry for up to 1 s.
        let lock = match Lock::acquire_within(&l.lock(), 10) {
            Ok(Some(lock)) => lock,
            Ok(None) => return err(
                5,
                "another update, rollback or recovery is in progress (see 'thermo update status')",
            ),
            Err(e) => return err(1, format!("update lock: {e}")),
        };
        if let Some(j) = pending_journal() {
            return err(5, format!("an interrupted {:?} ({} → {}) must be recovered first: run 'thermo update status'", j.mode, j.from.build, j.to.build));
        }
        let (envelope, c) = match evaluate(envelope, allow_q) {
            Ok(x) => x,
            Err(e) => return *e,
        };
        let m = c.manifest.clone();
        match purpose {
            Purpose::Install => {
                if c.status != "available" {
                    return err(
                        if c.code == 12 { 12 } else { 1 },
                        format!("{}: {}", c.status, c.explain),
                    );
                }
                if let Some(b) = expect {
                    if b != m.build {
                        return err(1, format!("the feed now offers build {}, not the confirmed build {b}; run 'thermo update' again", m.build));
                    }
                }
            }
            Purpose::Seed => {
                if m.installed_version() != c.installed {
                    return err(
                        12,
                        format!(
                            "the seed package is {}, not the installed {} (build {})",
                            m.offered(),
                            c.installed.version,
                            c.installed.build
                        ),
                    );
                }
            }
        }
        let path = l
            .incoming()
            .join(format!("{}.part", super::fsutil::new_run_id()));
        let file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => return err(1, format!("{}: {e}", path.display())),
        };
        l.log(&format!(
            "upload of {} ({:?}, {} bytes) begins (pid {})",
            m.offered(),
            purpose,
            m.size,
            self.pid
        ));
        let size = m.size;
        self.upload = Some(Upload {
            _lock: lock,
            purpose,
            manifest: m,
            envelope,
            file: Some(file),
            path,
            hasher: Sha256Stream::default(),
        });
        UpdateResponse::Ready {
            size,
            chunk: CHUNK_BYTES,
        }
    }

    fn chunk(&mut self, data: &str) -> Option<UpdateResponse> {
        let Some(u) = self.upload.as_mut() else {
            return Some(err(1, "no upload in progress"));
        };
        if data.len() > CHUNK_BYTES / 3 * 4 + 8 {
            self.upload = None;
            return Some(err(12, "chunk too large"));
        }
        let Some(bytes) = base64_decode(data) else {
            self.upload = None;
            return Some(err(12, "chunk is not base64"));
        };
        if u.hasher.count() + bytes.len() as u64 > u.manifest.size as u64 {
            let m = format!(
                "the package exceeds its signed size of {} bytes; upload cancelled",
                u.manifest.size
            );
            layout().log(&m);
            self.upload = None;
            return Some(err(12, m));
        }
        u.hasher.update(&bytes);
        if let Err(e) = u
            .file
            .as_mut()
            .map(|f| f.write_all(&bytes))
            .unwrap_or(Ok(()))
        {
            self.upload = None;
            return Some(err(1, format!("writing the package: {e}")));
        }
        None
    }

    fn commit(&mut self, options: RunOptions) -> UpdateResponse {
        let l = layout();
        let Some(mut u) = self.upload.take() else {
            return err(1, "no upload in progress");
        };
        if let Some(f) = u.file.take() {
            if let Err(e) = f.sync_all() {
                return err(1, format!("writing the package: {e}"));
            }
        }
        let hasher = std::mem::take(&mut u.hasher);
        let (sha, n) = hasher.finish();
        if n as i64 != u.manifest.size {
            return err(12, "downloaded package size differs from the manifest");
        }
        if sha != u.manifest.sha256 {
            return err(12, "downloaded package SHA-256 differs from the manifest");
        }
        let store = Store::new(l.store());
        let stored = match store.put(&u.manifest, &u.envelope, &u.path) {
            Ok(s) => s,
            Err(e) => return err(1, e),
        };
        l.log(&format!(
            "stored verified package of {} ({})",
            u.manifest.offered(),
            stored.dir.display()
        ));
        if u.purpose == Purpose::Seed {
            if store.active().is_none() {
                let _ = store.set_active(u.manifest.build);
            }
            return UpdateResponse::Stored {
                build: u.manifest.build,
            };
        }
        if let Some(e) = check_options(&options) {
            return e;
        }
        let installed = match installed_now() {
            Some(v) => v,
            None => return err(1, "Thermo is not installed"),
        };
        let rollback_ok = store
            .get(installed.build)
            .is_some_and(|s| store.verify_integrity(&s).is_ok());
        if !rollback_ok && !options.allow_no_rollback {
            return err(1, format!("no verified package of the installed build {} is in the store, so a failed update could not be rolled back; nothing was changed (--allow-no-rollback installs anyway)", installed.build));
        }
        let req = RunRequest {
            mode: "install".into(),
            run_id: options.run_id.clone(),
            to_build: Some(u.manifest.build),
            expect_from: Some(installed),
            options,
            handed: false,
        };
        let run_id = req.run_id.clone();
        // Counted as a start before the lock is released, so the status never sees a gap
        // (review round 5, finding 14).
        let _starting = Starting::new();
        drop(u); // releases the lock: the runner takes it (and re-checks everything under it)
        match start_runner(req) {
            Ok(()) => UpdateResponse::Started { run_id },
            Err(e) => err(1, e),
        }
    }
}

fn check_options(o: &RunOptions) -> Option<UpdateResponse> {
    if !super::fsutil::valid_run_id(&o.run_id) {
        return Some(err(2, "bad run id"));
    }
    if !(5..=600).contains(&o.timeout) {
        return Some(err(2, "--timeout must be 5–600 s"));
    }
    if !o.test.is_empty() && !layout().simulate() {
        return Some(err(
            2,
            "test hooks are accepted only by a simulation service",
        ));
    }
    if let Some(i) = &o.test.inject {
        if super::txn::Faults::parse(i).is_none() {
            return Some(err(2, format!("--test-inject: unknown fault {i}")));
        }
    }
    None
}

fn rollback(to: Option<i64>, expect_current: Option<i64>, options: RunOptions) -> UpdateResponse {
    let l = layout();
    if let Some(e) = check_options(&options) {
        return e;
    }
    let lock =
        match Lock::acquire_within(&l.lock(), 10) {
            Ok(Some(lock)) => lock,
            Ok(None) => return err(
                5,
                "another update, rollback or recovery is in progress (see 'thermo update status')",
            ),
            Err(e) => return err(1, format!("update lock: {e}")),
        };
    if pending_journal().is_some() {
        return err(
            5,
            "an interrupted update must be recovered first: run 'thermo update status'",
        );
    }
    let Some(installed) = installed_now() else {
        return err(1, "Thermo is not installed");
    };
    if let Some(e) = expect_current {
        if e != installed.build {
            return err(
                1,
                format!(
                    "the installed build is now {}, not {e}; run 'thermo update rollback' again",
                    installed.build
                ),
            );
        }
    }
    let store = Store::new(l.store());
    let kept: Vec<i64> = store
        .list()
        .iter()
        .map(|s| s.meta.build)
        .filter(|b| *b != installed.build)
        .collect();
    let target = match to {
        Some(t) if t == installed.build => {
            return UpdateResponse::Result(RunResult {
                run_id: options.run_id,
                result: "nothing_to_do".into(),
                message: format!("build {t} is already installed"),
                exit_code: 0,
                mode: Some("rollback".into()),
                from: Some(installed.build),
                to: Some(t),
                pending: false,
                simulate: l.simulate(),
                at: now_iso(),
            })
        }
        Some(t) => {
            if !kept.contains(&t) {
                return err(1, format!("build {t} is not in the store (kept: {kept:?})"));
            }
            t
        }
        None => match kept.iter().copied().filter(|b| *b < installed.build).max() {
            Some(b) => b,
            None => match kept.iter().copied().max() {
                Some(newer) => return err(3, format!("the only kept package (build {newer}) is newer than the installed build {}; use 'thermo update rollback --to {newer}' to go back to it", installed.build)),
                None => return err(1, "no previous verified package is kept; nothing to roll back to"),
            },
        },
    };
    let has_from = store
        .get(installed.build)
        .is_some_and(|s| store.verify_integrity(&s).is_ok());
    if !has_from && !options.allow_no_rollback {
        return err(1, format!("the installed build {} is not in the store, so a failed rollback could not be undone; nothing was changed", installed.build));
    }
    let req = RunRequest {
        mode: "rollback".into(),
        run_id: options.run_id.clone(),
        to_build: Some(target),
        expect_from: Some(installed),
        options,
        handed: false,
    };
    let run_id = req.run_id.clone();
    let _starting = Starting::new();
    drop(lock);
    match start_runner(req) {
        Ok(()) => UpdateResponse::Started { run_id },
        Err(e) => err(1, e),
    }
}

fn recover() -> UpdateResponse {
    let l = layout();
    let Some(j) = pending_journal() else {
        return UpdateResponse::Result(RunResult {
            run_id: String::new(),
            result: "nothing_to_do".into(),
            message: "no interrupted transaction".into(),
            exit_code: 0,
            mode: Some("recover".into()),
            from: None,
            to: None,
            pending: false,
            simulate: l.simulate(),
            at: now_iso(),
        });
    };
    if Lock::held(&l.lock()) {
        return err(
            5,
            format!(
                "{:?} {} → {} is running (phase {})",
                j.mode,
                j.from.build,
                j.to.build,
                j.phase.name()
            ),
        );
    }
    let id = format!("recover-{}", super::fsutil::new_run_id());
    match start_runner(RunRequest::recover(&id)) {
        Ok(()) => UpdateResponse::Started { run_id: id },
        Err(e) => err(1, e),
    }
}

fn result(run_id: &str) -> UpdateResponse {
    let l = layout();
    if !super::fsutil::valid_run_id(run_id) {
        return err(2, "bad run id");
    }
    if let Some(r) = read_json::<RunResult>(&l.run_result(run_id), 1 << 20) {
        return UpdateResponse::Result(r);
    }
    if let Some(j) = pending_journal().filter(|j| j.id == run_id) {
        return UpdateResponse::Pending {
            run_id: run_id.into(),
            phase: j.phase.name(),
        };
    }
    if l.run_request(run_id).exists() {
        return UpdateResponse::Pending {
            run_id: run_id.into(),
            phase: "starting".into(),
        };
    }
    UpdateResponse::Unknown {
        run_id: run_id.into(),
    }
}

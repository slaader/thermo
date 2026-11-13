//! The update center (Mac 0.16, `Sources/ThermoApp/UpdateCenter.swift`), opened by the update icon
//! in the main window, the tray menu's update item and Settings → Updates / Hosts.
//!
//! It checks this PC's feed (`<feed>/windows/`), lists this PC and every paired host with its Thermo
//! version, ticks the ones behind the feed and updates the ticked ones: the other hosts are asked
//! first (the share request "update", so each installs from its own feed with its own keys), this PC
//! installs last through the Windows updater because its restart ends the round. Builds are compared
//! only between hosts of the same platform (`thermo_core::update_plan`): from Windows a Mac "checks
//! its own feed". The page polls [`update_center_state`] once a second while the panel is open, as
//! the Mac's popover refreshes on a 1 s timer.

use crate::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use thermo_core::clock::continuous_now;
use thermo_core::remote_update;
use thermo_core::update_plan::{self as plan, Action, Candidate, HostPlatform, LocalCheck, Peer};
use thermo_wire::updates_windows::WindowsManifest;
use thermo_wire::{Subscription, UpdateReply, UpdateState};

#[derive(Debug, Clone, PartialEq)]
enum Progress {
    Asking,
    /// The host's reply; `started`: its install began, the line turns into "updated" when it
    /// reconnects with a newer build.
    Answered {
        text: String,
        ok: bool,
        started: bool,
    },
    Installing,
    Finished(String),
}

#[derive(Default)]
struct Center {
    /// None while this PC's feed is being checked.
    local: Option<LocalCheck>,
    manifest: Option<WindowsManifest>,
    /// "0.17.2 (build 121)", what the feed offers.
    offered: Option<String>,
    candidates: Vec<Candidate>,
    /// The user's own ticks; a line never touched follows `preselected`.
    choice: HashMap<String, bool>,
    progress: HashMap<String, Progress>,
    /// Build each asked host reported before the round, and when it said "started".
    baseline: HashMap<String, i64>,
    started_at: HashMap<String, f64>,
    running: bool,
    /// Why the last Update did not start (another update holds this PC's updater).
    notice: Option<String>,
    /// Bumped by every open: a check that belongs to an older one is thrown away.
    generation: u64,
}

impl Center {
    fn selected(&self, c: &Candidate) -> bool {
        c.selectable() && self.choice.get(&c.id).copied().unwrap_or(c.preselected())
    }
}

static CENTER: Mutex<Option<Center>> = Mutex::new(None);
/// Set by [`open`] before the main window exists: the page opens the panel once it is loaded.
static PENDING: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut Center) -> R) -> R {
    let mut g = CENTER.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Center::default))
}

fn en(app: &AppHandle) -> bool {
    app.state::<AppState>().en()
}

/// The tray item, Settings and the `--update-center` flag: the main window with the panel open.
pub fn open(app: &AppHandle) {
    PENDING.store(true, Ordering::SeqCst);
    crate::ui::open_main(app);
    let _ = app.emit("open-update-center", ());
}

/// Settings → Updates "Check for Updates…" and Settings → Hosts "Update Computers…".
#[tauri::command]
pub async fn update_center_show(app: AppHandle) {
    open(&app);
}

/// The page asks once at load whether it should open the panel (the window was opened for it).
#[tauri::command]
pub fn update_center_pending() -> bool {
    PENDING.swap(false, Ordering::SeqCst)
}

/// Opens the panel: a new look forgets finished answers but keeps hosts still installing (≤ 10 min),
/// and checks the feed again unless a round is running.
#[tauri::command]
pub async fn update_center_open(app: AppHandle) -> Value {
    PENDING.store(false, Ordering::SeqCst);
    let start = with(|c| {
        if c.running {
            return None;
        }
        let now = continuous_now();
        let started_at = c.started_at.clone();
        c.progress.retain(|id, p| {
            matches!(p, Progress::Answered { started: true, .. })
                && started_at.get(id).is_some_and(|t| now - t < 600.0)
        });
        c.local = None;
        c.manifest = None;
        c.offered = None;
        c.notice = None;
        c.choice.clear();
        c.generation += 1;
        Some(c.generation)
    });
    if let Some(generation) = start {
        std::thread::spawn(move || {
            // A scheduled check or an install is running: wait for it (its result is the same feed).
            for _ in 0..60 {
                if !crate::updates::busy() {
                    break;
                }
                if matches!(
                    crate::updates::state(),
                    crate::updates::UiState::Updating(_)
                ) {
                    with(|c| {
                        if c.generation == generation {
                            c.local =
                                Some(LocalCheck::Failed("an install is already running".into()));
                        }
                    });
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            let (check, manifest, offered) = crate::updates::center_check();
            with(|c| {
                if c.generation == generation {
                    c.local = Some(check);
                    c.manifest = manifest;
                    c.offered = offered;
                }
            });
        });
    }
    state_value(&app)
}

#[tauri::command]
pub async fn update_center_state(app: AppHandle) -> Value {
    state_value(&app)
}

/// Called from the checkbox: ticks or unticks one line.
#[tauri::command]
pub async fn update_center_toggle(app: AppHandle, id: String, on: bool) -> Value {
    with(|c| {
        if !c.running {
            c.choice.insert(id, on);
        }
    });
    state_value(&app)
}

/// Rebuilds the lines from what is known now (hosts connect, disconnect and report new builds while
/// the panel is open) and turns "started" into "updated" once a host is back with a newer build.
fn refresh(app: &AppHandle, c: &mut Center) {
    let state = app.state::<AppState>();
    let en = state.en();
    let check = c.local.clone().unwrap_or(LocalCheck::Failed(String::new()));
    let local = plan::local(
        "local",
        &crate::sharing::computer_name(),
        Some(thermo_version::VERSION.into()),
        Some(thermo_version::BUILD),
        &check,
        HostPlatform::this(),
    );
    let peers: Vec<Peer> = crate::peers(&state)
        .iter()
        .map(|p| {
            let f = state.remotes.facts(&p.host_id);
            Peer {
                id: p.host_id.clone(),
                name: f
                    .as_ref()
                    .map_or_else(|| p.name.clone(), |f| f.name.clone()),
                online: f.as_ref().is_some_and(|f| f.online),
                os: f.as_ref().and_then(|f| f.os.clone()),
                version: f.as_ref().and_then(|f| f.version.clone()),
                build: f.as_ref().and_then(|f| f.build),
            }
        })
        .collect();
    c.candidates = plan::candidates(
        local,
        &peers,
        c.local.as_ref().and_then(LocalCheck::feed_build),
    );
    for line in c.candidates.iter().filter(|l| !l.is_local) {
        if matches!(
            c.progress.get(&line.id),
            Some(Progress::Answered { started: true, .. })
        ) && plan::finished(c.baseline.get(&line.id).copied(), line.build)
        {
            let text = if en {
                "updated to "
            } else {
                "aktualizováno na "
            }
            .to_string()
                + &line.installed().unwrap_or_else(|| "?".into());
            c.progress.insert(line.id.clone(), Progress::Finished(text));
        }
    }
    if c.progress.get("local") == Some(&Progress::Installing) {
        if let crate::updates::UiState::Error(why) = crate::updates::state() {
            let text = if en {
                "not installed: "
            } else {
                "nenainstalováno: "
            }
            .to_string()
                + &why;
            c.progress.insert(
                "local".into(),
                Progress::Answered {
                    text,
                    ok: false,
                    started: false,
                },
            );
            c.running = false;
        }
    }
}

fn progress_value(p: Option<&Progress>) -> Value {
    match p {
        None => Value::Null,
        Some(Progress::Asking) => json!({"kind": "asking"}),
        Some(Progress::Answered { text, ok, started }) => {
            json!({"kind": "answered", "text": text, "ok": ok, "started": started})
        }
        Some(Progress::Installing) => json!({"kind": "installing"}),
        Some(Progress::Finished(t)) => json!({"kind": "finished", "text": t}),
    }
}

fn local_value(l: Option<&LocalCheck>) -> Value {
    match l {
        None => json!({"kind": "checking"}),
        Some(LocalCheck::Available { feed_build }) => {
            json!({"kind": "available", "feedBuild": feed_build})
        }
        Some(LocalCheck::UpToDate { feed_build }) => {
            json!({"kind": "upToDate", "feedBuild": feed_build})
        }
        Some(LocalCheck::Refused { feed_build, reason }) => {
            json!({"kind": "refused", "feedBuild": feed_build, "reason": reason})
        }
        Some(LocalCheck::Failed(r)) => json!({"kind": "failed", "reason": r}),
        Some(LocalCheck::Unconfigured) => json!({"kind": "unconfigured"}),
    }
}

fn state_value(app: &AppHandle) -> Value {
    with(|c| {
        refresh(app, c);
        let lines: Vec<Value> = c
            .candidates
            .iter()
            .map(|l| {
                json!({
                    "id": l.id, "name": l.name, "isLocal": l.is_local, "platform": l.platform.raw(),
                    "installed": l.installed(), "status": l.status.raw(), "note": l.note,
                    "selectable": l.selectable(), "preselected": l.preselected(),
                    // A host that is part of the running (or last) round stays ticked.
                    "selected": c.selected(l) || c.progress.contains_key(&l.id),
                    "progress": progress_value(c.progress.get(&l.id)),
                })
            })
            .collect();
        let (kind, n) = match plan::action(&c.candidates, |l| c.selected(l)) {
            Action::None => ("none", 0),
            Action::Update => ("update", 1),
            Action::UpdateAll(n) => ("updateAll", n),
            Action::UpdateSelected(n) => ("updateSelected", n),
        };
        json!({
            "local": local_value(c.local.as_ref()), "offered": c.offered, "running": c.running,
            "checking": c.local.is_none(), "lines": lines, "action": {"kind": kind, "count": n},
            "notice": c.notice,
            "localTicked": c.candidates.iter().any(|l| l.is_local && c.selected(l)),
        })
    })
}

/// Asks every ticked host, then installs on this PC if it is ticked.
#[tauri::command]
pub async fn update_center_run(app: AppHandle) -> Value {
    let en = en(&app);
    let round = with(|c| {
        refresh(&app, c);
        if c.running || c.local.is_none() {
            return None;
        }
        let chosen: Vec<Candidate> = c
            .candidates
            .iter()
            .filter(|l| c.selected(l))
            .cloned()
            .collect();
        let (remote, local) = plan::order(&chosen);
        if remote.is_empty() && local.is_none() {
            return None;
        }
        // The whole round holds the updater (review round 1, finding 5): no scheduled install and
        // no inbound "update" request may start this PC's install before the asked hosts answered.
        let Some(reservation) = crate::updates::reserve("update center") else {
            c.notice = Some(
                if en {
                    "An update is already running on this PC; try again once it has finished."
                } else {
                    "Na tomto PC už aktualizace běží; zkus to znovu, až doběhne."
                }
                .into(),
            );
            return None;
        };
        c.notice = None;
        c.running = true;
        for l in &chosen {
            c.progress.remove(&l.id);
        }
        let install = local.as_ref().and_then(|_| {
            matches!(c.local, Some(LocalCheck::Available { .. }))
                .then(|| c.manifest.clone())
                .flatten()
        });
        Some((remote, local, install, reservation))
    });
    let Some((remote, local, install, reservation)) = round else {
        return state_value(&app);
    };
    let state = app.state::<AppState>();
    let mut asks = Vec::new();
    for line in remote {
        let Some(requester) = state.remotes.requester(&line.id) else {
            with(|c| {
                c.progress.insert(
                    line.id.clone(),
                    Progress::Answered {
                        text: remote_update::summary(None, Some(true), en),
                        ok: false,
                        started: false,
                    },
                )
            });
            continue;
        };
        with(|c| {
            c.progress.insert(line.id.clone(), Progress::Asking);
            if let Some(b) = line.build {
                c.baseline.insert(line.id.clone(), b);
            }
        });
        asks.push(state.rt.spawn(async move {
            let mut r = Subscription::of("update");
            r.cadence_ms = 0;
            // The other host checks its own feed before it answers; None after 45 s or on a drop.
            let m = requester.request(r, Duration::from_secs(45)).await;
            let reply = m.as_ref().and_then(|m| {
                m.update.clone().or_else(|| {
                    (m.kind == "busy")
                        .then(|| UpdateReply::new(UpdateState::Busy, None, None, None, None))
                })
            });
            let known = reply.as_ref().and_then(UpdateReply::known);
            crate::log(&format!(
                "gui: update center asked {}: {}",
                line.name,
                reply.as_ref().map_or("no answer", |r| r.state.as_str())
            ));
            with(|c| {
                c.progress.insert(
                    line.id.clone(),
                    Progress::Answered {
                        text: remote_update::summary(reply.as_ref(), Some(true), en),
                        ok: matches!(known, Some(UpdateState::Started | UpdateState::UpToDate)),
                        started: known == Some(UpdateState::Started),
                    },
                );
                if known == Some(UpdateState::Started) {
                    c.started_at.insert(line.id.clone(), continuous_now());
                }
            });
        }));
    }
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        for a in asks {
            let _ = a.await;
        }
        let Some(local) = local else {
            drop(reservation);
            with(|c| c.running = false);
            return;
        };
        let Some(manifest) = install else {
            with(|c| {
                c.progress.insert(
                    local.id.clone(),
                    Progress::Answered {
                        text: if en {
                            "nothing to install"
                        } else {
                            "nic k instalaci"
                        }
                        .into(),
                        ok: false,
                        started: false,
                    },
                );
                c.running = false;
            });
            drop(reservation);
            return;
        };
        with(|c| {
            c.progress.insert(local.id.clone(), Progress::Installing);
        });
        crate::log("gui: update center installs on this PC");
        // The service quits this app before msiexec runs; an error comes back here.
        // Released once the install has started (its Updating state keeps the updater busy) or failed.
        let result = tauri::async_runtime::spawn_blocking(move || {
            let r = crate::updates::install(&manifest, true);
            drop(reservation);
            r
        })
        .await;
        if let Ok(Err(e)) | Err(e) = result.map_err(|e| e.to_string()) {
            with(|c| {
                c.progress.insert(
                    local.id.clone(),
                    Progress::Answered {
                        text: if en {
                            "not installed: "
                        } else {
                            "nenainstalováno: "
                        }
                        .to_string()
                            + &e,
                        ok: false,
                        started: false,
                    },
                );
                c.running = false;
            });
        }
        let _ = app2.emit("update-center", ());
    });
    state_value(&app)
}

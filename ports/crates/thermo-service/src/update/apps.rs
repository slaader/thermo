//! App instances connected to this service (`hello` with client `thermo-app`). Before the MSI runs,
//! the runner asks the service to tell them to quit ([`quit_all`]: `ServerMessage::UpdateQuit`);
//! each app saves whether its window was open and exits, and the runner restarts it in the same
//! session afterwards. The pid and session come from the pipe (`GetNamedPipeClientProcessId`), not
//! from the client.

use super::proto::AppSession;
use crate::protocol::ServerMessage;
use std::sync::Mutex;

/// Client name the app sends in `hello`.
pub const APP_CLIENT: &str = "thermo-app";

type Notify = Box<dyn Fn(&ServerMessage) + Send + Sync>;

struct App {
    id: u64,
    pid: u32,
    session: u32,
    notify: Notify,
}

static APPS: Mutex<Vec<App>> = Mutex::new(Vec::new());

pub fn session_of(pid: u32) -> u32 {
    let mut s = 0u32;
    unsafe {
        windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(pid, &mut s);
    }
    s
}

/// Called by the pipe server when a client says hello as the app.
pub fn register(id: u64, pid: u32, notify: impl Fn(&ServerMessage) + Send + Sync + 'static) {
    if let Ok(mut a) = APPS.lock() {
        a.retain(|x| x.id != id);
        a.push(App {
            id,
            pid,
            session: session_of(pid),
            notify: Box::new(notify),
        });
    }
}

pub fn unregister(id: u64) {
    if let Ok(mut a) = APPS.lock() {
        a.retain(|x| x.id != id);
    }
}

/// The connected apps (nothing is sent).
pub fn list() -> Vec<AppSession> {
    let Ok(a) = APPS.lock() else {
        return vec![];
    };
    let mut out: Vec<AppSession> = Vec::new();
    for app in a.iter() {
        if !out.iter().any(|x| x.pid == app.pid) {
            out.push(AppSession {
                pid: app.pid,
                session: app.session,
            });
        }
    }
    out
}

/// Tells every connected app to quit for update `run_id`; returns who was told.
pub fn quit_all(run_id: &str) -> Vec<AppSession> {
    let m = ServerMessage::UpdateQuit {
        run_id: run_id.to_string(),
    };
    let Ok(a) = APPS.lock() else {
        return vec![];
    };
    let mut out = Vec::new();
    for app in a.iter() {
        (app.notify)(&m);
        if !out.iter().any(|x: &AppSession| x.pid == app.pid) {
            out.push(AppSession {
                pid: app.pid,
                session: app.session,
            });
        }
    }
    out
}

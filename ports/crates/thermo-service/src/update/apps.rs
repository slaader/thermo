//! App instances connected to this service (`hello` with client `thermo-app`). Before the MSI runs,
//! the runner asks the service to tell them to quit ([`quit`]: `ServerMessage::UpdateQuit`);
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
    created: u64,
    notify: Notify,
}

impl App {
    fn session(&self) -> AppSession {
        AppSession {
            pid: self.pid,
            session: self.session,
            id: self.id,
            created: self.created,
        }
    }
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
    let created = super::effects::creation_time(pid).unwrap_or(0);
    register_as(id, pid, session_of(pid), created, notify);
}

fn register_as(
    id: u64,
    pid: u32,
    session: u32,
    created: u64,
    notify: impl Fn(&ServerMessage) + Send + Sync + 'static,
) {
    if let Ok(mut a) = APPS.lock() {
        a.retain(|x| x.id != id);
        a.push(App {
            id,
            pid,
            session,
            created,
            notify: Box::new(notify),
        });
    }
}

pub fn unregister(id: u64) {
    if let Ok(mut a) = APPS.lock() {
        a.retain(|x| x.id != id);
    }
}

/// The connected apps, one per process (nothing is sent).
pub fn list() -> Vec<AppSession> {
    let Ok(a) = APPS.lock() else {
        return vec![];
    };
    let mut out: Vec<AppSession> = Vec::new();
    for app in a.iter() {
        if !out
            .iter()
            .any(|x| x.pid == app.pid && x.created == app.created)
        {
            out.push(app.session());
        }
    }
    out
}

/// Tells the connected registrations that are exactly the instances in `targets` (registration,
/// pid, session, process birth) to quit for update `run_id` — never one that connected after the
/// runner journaled its list, even with a recycled pid; returns who was told.
pub fn quit(run_id: &str, targets: &[AppSession]) -> Vec<AppSession> {
    let m = ServerMessage::UpdateQuit {
        run_id: run_id.to_string(),
    };
    let Ok(a) = APPS.lock() else {
        return vec![];
    };
    let mut out = Vec::new();
    for app in a
        .iter()
        .filter(|x| targets.iter().any(|t| t.same_instance(&x.session())))
    {
        (app.notify)(&m);
        out.push(app.session());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    /// Review phase 3 round 3, finding 13: the listed app exits and another registers in a second
    /// session with the recycled pid before the quit; the saved list must not reach it.
    #[test]
    fn a_recycled_pid_does_not_receive_the_quit_of_the_listed_app() {
        let (first, second) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let f = first.clone();
        register_as(9_000_001, 4242, 1, 111, move |_| {
            f.fetch_add(1, Ordering::SeqCst);
        });
        let saved: Vec<AppSession> = list().into_iter().filter(|a| a.pid == 4242).collect();
        assert_eq!(saved.len(), 1);
        unregister(9_000_001);
        let g = second.clone();
        register_as(9_000_002, 4242, 2, 222, move |_| {
            g.fetch_add(1, Ordering::SeqCst);
        });
        let told = quit("t", &saved);
        assert!(told.is_empty(), "{told:?}");
        assert_eq!(
            second.load(Ordering::SeqCst),
            0,
            "the replacement was told to quit"
        );
        // The listed instance itself is told.
        unregister(9_000_002);
        let h = first.clone();
        register_as(9_000_001, 4242, 1, 111, move |_| {
            h.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(quit("t", &saved).len(), 1);
        assert_eq!(first.load(Ordering::SeqCst), 1);
        unregister(9_000_001);
    }
}

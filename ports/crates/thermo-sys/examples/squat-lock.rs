//! Live check for review round 3, finding 15: run this **non-elevated** (e.g. `runas
//! /trustlevel:0x20000`) and try to reserve a Thermo trace session's ownership lock before the
//! collector starts — through Thermo's own acquire and through the old `Global\` name.
//!
//! `squat-lock <session name> <seconds> <result file>` — writes one line of results, then holds
//! whatever it obtained for `seconds`.

#[cfg(not(windows))]
fn main() {
    eprintln!("squat-lock: Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    use thermo_sys::windows::trace::acquire_session_lock;
    use thermo_sys::windows::util::{wide, OwnedHandle};
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::CreateEventW;
    let a: Vec<String> = std::env::args().skip(1).collect();
    let name = a
        .first()
        .cloned()
        .unwrap_or_else(|| "Thermo Scheduler Trace".into());
    let seconds: u64 = a.get(1).and_then(|v| v.parse().ok()).unwrap_or(30);
    let out = a.get(2).cloned().unwrap_or_else(|| "squat-lock.txt".into());
    let legacy_name = format!(
        r"Global\Thermo-ETW-{:032x}",
        thermo_sys::trace::session::session_guid(&name)
    );
    let w = wide(&legacy_name);
    let legacy = unsafe { CreateEventW(None, true, false, PCWSTR(w.as_ptr())) }.map(OwnedHandle);
    let lock = acquire_session_lock(&name);
    let line = format!(
        "pid={} legacy_global_event={} thermo_lock={}\n",
        std::process::id(),
        if legacy.is_ok() { "created" } else { "refused" },
        match &lock {
            Ok(_) => "ACQUIRED".to_string(),
            Err(e) => format!("refused ({e})"),
        }
    );
    let _ = std::fs::write(&out, line);
    std::thread::sleep(std::time::Duration::from_secs(seconds));
    drop((legacy, lock));
}

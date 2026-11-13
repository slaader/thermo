//! Process control on a real Windows desktop (`thermo_sys::windows::control`), against child processes
//! this test starts itself — never anything else. The test binary is its own helper: with
//! `THERMO_TEST_HELPER=window` it opens one top-level window and exits 42 when that window is closed;
//! with `THERMO_TEST_HELPER=sleep` it has no window and sleeps.
#![cfg(windows)]

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use thermo_sys::ntinfo::filetime_to_unix_us;
use thermo_sys::windows::control::{self, Failure, Op};

const HELPER: &str = "THERMO_TEST_HELPER";
/// A name policy that allows every image (the tests act only on their own children).
fn any_name(_: &str) -> bool {
    true
}
const ANY: &dyn Fn(&str) -> bool = &any_name;

fn window_helper() -> ! {
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_DESTROY {
            unsafe { PostQuitMessage(42) };
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: w!("ThermoControlTestWindow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("ThermoControlTestWindow"),
            w!("Thermo control test"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            320,
            200,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap();
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let mut msg = MSG::default();
        let mut code = 0;
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0).0;
            if r == 0 {
                code = msg.wParam.0 as i32;
                break;
            }
            if r == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::process::exit(code);
    }
}

/// Runs the helper when this binary was started as one (from `spawn`).
fn helper_mode() {
    match std::env::var(HELPER).as_deref() {
        Ok("window") => window_helper(),
        Ok("sleep") => {
            std::thread::sleep(Duration::from_secs(120));
            std::process::exit(7);
        }
        Ok("exit259") => {
            // Readiness barrier: exit only when the test says "go" (after it has read the birth).
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            std::process::exit(259);
        }
        _ => {}
    }
}

fn spawn(kind: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "helper_entry", "--nocapture", "--test-threads=1"])
        .env(HELPER, kind)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The helper's identity, from the same snapshot the app's rows come from.
fn birth(pid: u32) -> u64 {
    let p = control::entry(pid).expect("helper runs");
    filetime_to_unix_us(p.create_time)
}

fn wait_exit(child: &mut Child, secs: u64) -> Option<i32> {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Entry point the helpers run in (a no-op in the normal test run).
#[test]
fn helper_entry() {
    helper_mode();
}

#[test]
fn close_suspend_resume_and_identity_on_own_children() {
    let mut child = spawn("window");
    let pid = child.id();
    let until = Instant::now() + Duration::from_secs(15);
    while control::windows_of(pid).is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !control::windows_of(pid).is_empty(),
        "the helper window appeared"
    );
    let b = birth(pid);
    assert!(control::alive(pid, b));
    // A recycled PID: another creation time is never acted on.
    assert_eq!(
        control::act(pid, b + 1, Op::Terminate, ANY),
        Err(Failure::Gone)
    );
    assert_eq!(control::act(pid, b - 1, Op::Close, ANY), Err(Failure::Gone));
    assert!(!control::alive(pid, b + 1));
    // Details of an own process.
    let d = control::details(pid, b).expect("details");
    assert_eq!(d.pid, pid);
    assert!(d.name.to_lowercase().ends_with(".exe"), "{}", d.name);
    assert!(
        d.path
            .as_deref()
            .is_some_and(|p| p.to_lowercase().ends_with(".exe")),
        "{d:?}"
    );
    assert!(
        d.command_line
            .as_deref()
            .is_some_and(|c| c.contains("helper_entry")),
        "{d:?}"
    );
    assert_eq!(d.parent_pid, Some(std::process::id()));
    assert!(d.parent_name.is_some(), "{d:?}");
    assert!(d.windows >= 1 && d.threads >= 1 && !d.suspended, "{d:?}");
    assert_eq!(d.sid, control::own_sid());
    assert!(d.user.is_some());
    assert_eq!(control::owner_sid(pid, b), control::own_sid());
    // Review round 1, finding 2: the child has this test's integrity (medium, or high when the test
    // runs elevated, e.g. an administrator's SSH session), read from its own token.
    let o = control::owner(pid, b).expect("owner");
    assert!(o.integrity.is_some(), "{o:?}");
    assert_eq!(o.elevated(), Some(control::own_elevated()), "{o:?}");
    // Suspend and resume, seen in the thread states (a waiting thread takes the suspend APC a moment
    // later, so poll briefly).
    let shows = |want: bool| {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let now = control::details(pid, b).unwrap().suspended;
            if now == want || Instant::now() > until {
                return now;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    assert_eq!(control::act(pid, b, Op::Suspend, ANY), Ok(1));
    assert!(shows(true), "suspended");
    assert_eq!(control::act(pid, b, Op::Resume, ANY), Ok(1));
    assert!(!shows(false), "resumed");
    // Review round 2, finding 10: the name policy is applied on the action's own handle, before the
    // action — a refusing policy leaves the child running and suspended state untouched.
    let refuse: &dyn Fn(&str) -> bool = &|name: &str| !name.to_lowercase().ends_with(".exe");
    assert_eq!(
        control::act(pid, b, Op::Terminate, refuse),
        Err(Failure::Refused)
    );
    assert_eq!(
        control::act(pid, b, Op::Suspend, refuse),
        Err(Failure::Refused)
    );
    assert!(control::alive(pid, b) && !control::details(pid, b).unwrap().suspended);
    // The polite close: WM_CLOSE to its window, the helper exits by itself with 42.
    assert_eq!(control::act(pid, b, Op::Close, ANY), Ok(1));
    assert_eq!(wait_exit(&mut child, 10), Some(42));
    assert!(!control::alive(pid, b));
    assert_eq!(control::act(pid, b, Op::Terminate, ANY), Err(Failure::Gone));
    assert!(control::details(pid, b).is_none());
}

#[test]
fn a_process_without_a_window_is_not_closed_but_can_be_terminated() {
    let mut child = spawn("sleep");
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(300));
    let b = birth(pid);
    // No window: End task says so and does nothing.
    assert_eq!(control::act(pid, b, Op::Close, ANY), Err(Failure::NoWindow));
    assert!(control::alive(pid, b));
    assert_eq!(
        control::bring_to_front(pid, b),
        Err(Failure::NoWindow),
        "nothing to bring to front"
    );
    assert_eq!(control::act(pid, b, Op::Terminate, ANY), Ok(1));
    assert_eq!(wait_exit(&mut child, 10), Some(1));
    assert!(!control::alive(pid, b));
}

#[test]
fn processes_of_the_system_are_denied_not_gone() {
    // csrss.exe: it exists, and its owner is never this user. Only queried: nothing is acted on.
    let all = control::snapshot().unwrap();
    let csrss = all
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case("csrss.exe"))
        .expect("csrss runs");
    let b = filetime_to_unix_us(csrss.create_time);
    assert!(control::alive(csrss.pid, b));
    assert_ne!(control::owner_sid(csrss.pid, b), control::own_sid());
    assert!(control::own_sid().is_some_and(|s| s.starts_with("S-1-")));
}

/// Review round 1, finding 4: a child that exited while this test still holds its handle (the
/// process object lives on) is gone for every query and action — also when its exit code is 259,
/// `STILL_ACTIVE` — and a refused action never turns into a UAC offer.
#[test]
fn an_exited_process_with_an_open_handle_is_gone() {
    let mut child = spawn("exit259");
    let pid = child.id();
    // The child waits on stdin, so it is running for as long as this takes (no timing race).
    let until = Instant::now() + Duration::from_secs(15);
    while control::entry(pid).is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let b = birth(pid);
    assert!(control::alive(pid, b));
    // Release it; its handle stays in `child`.
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(b"go\n").unwrap();
    drop(stdin);
    // `child` keeps its process handle until it is dropped at the end of this test.
    let until = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(child.try_wait().unwrap().and_then(|s| s.code()), Some(259));
    assert!(
        !control::alive(pid, b),
        "an exited process object is not running"
    );
    for op in [Op::Terminate, Op::Suspend, Op::Resume, Op::Close] {
        assert_eq!(control::act(pid, b, op, ANY), Err(Failure::Gone), "{op:?}");
    }
    assert!(control::details(pid, b).is_none());
    assert!(control::owner(pid, b).is_none());
}

//! The UAC launch chain on a real Windows volume (`update::acl`, review round 2, finding 7), on
//! files and folders this test creates under `%TEMP%` — and, read-only, the installed Thermo when
//! there is one. Nothing is launched and nothing outside the test's own folder is changed.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use thermo_core::trust;
use thermo_service::update::acl;

/// `%TEMP%\thermo-acl-<test>-<pid>\Program Files\Thermo\Thermo.exe` (not a program).
fn fixture(test: &str) -> (PathBuf, PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("thermo-acl-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let pf = base.join("Program Files");
    let exe = pf.join("Thermo").join("Thermo.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"not a program").unwrap();
    (base, pf, exe)
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// What the pins are for: after the last check nothing in the chain can be renamed or replaced
/// (an ancestor swapped for a junction, the executable for another file) until they are released.
#[test]
fn a_held_chain_cannot_be_renamed_or_replaced() {
    let (base, pf, exe) = fixture("hold");
    let thermo = exe.parent().unwrap().to_path_buf();
    {
        let _dirs = [
            acl::hold(s(&pf), false).unwrap(),
            acl::hold(s(&thermo), false).unwrap(),
        ];
        let _exe = acl::hold(s(&exe), true).unwrap();
        let moved = base.join("moved");
        assert!(std::fs::rename(&pf, &moved).is_err(), "ancestor renamed");
        assert!(
            std::fs::rename(&thermo, &moved).is_err(),
            "install dir renamed"
        );
        assert!(
            std::fs::rename(&exe, thermo.join("x.exe")).is_err(),
            "exe renamed"
        );
        assert!(std::fs::remove_file(&exe).is_err(), "exe deleted");
        assert!(
            std::fs::OpenOptions::new().write(true).open(&exe).is_err(),
            "exe opened for writing"
        );
        // Reading (what the loader does) is still possible.
        assert!(std::fs::read(&exe).is_ok());
        // Wrong kinds are refused.
        assert!(acl::hold(s(&exe), false).is_err());
        assert!(acl::hold(s(&thermo), true).is_err());
    }
    // Released: everything works again.
    std::fs::rename(&pf, base.join("moved")).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

/// A junction in the chain is refused, never followed.
#[test]
fn a_junction_in_the_chain_is_refused() {
    let (base, pf, _) = fixture("junction");
    let link = base.join("Link");
    let ok = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", s(&link), s(&pf)])
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "mklink /J (no privilege needed for a junction)");
    let e = acl::hold(s(&link), false).err().expect("a link is refused");
    assert!(e.contains("is a link"), "{e}");
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

/// The reviewer's case: trusted-looking objects under a parent the user owns. The whole chain from
/// the drive root is checked, so the user's own folder (in `%TEMP%`) refuses before any launch.
#[test]
fn a_chain_through_a_user_owned_folder_is_refused() {
    let (base, pf, exe) = fixture("owner");
    let chain = trust::launch_chain(s(&exe), s(&pf)).unwrap();
    assert!(chain.len() >= 4, "{chain:?}");
    assert!(acl::pin_chain(&chain).is_err(), "a user-owned chain passed");
    std::fs::remove_dir_all(&base).unwrap();
}

/// The normal install passes (read-only). Skipped only where Thermo is not installed: with
/// `THERMO_EXPECT_INSTALLED=1`, or a `Thermo.exe` under Program Files, any refusal fails the test
/// (review round 3: a security rejection on an installed PC must not read as a skip).
#[test]
fn the_installed_chain_passes() {
    let program_files = std::env::var("ProgramW6432")
        .or_else(|_| std::env::var("ProgramFiles"))
        .unwrap_or_else(|_| r"C:\Program Files".into());
    let installed = std::env::var("THERMO_EXPECT_INSTALLED").as_deref() == Ok("1")
        || Path::new(&program_files)
            .join("Thermo")
            .join("Thermo.exe")
            .exists();
    if !installed {
        eprintln!("skipped: Thermo is not installed here");
        return;
    }
    let (install_dir, program_files) = acl::trusted_install_locations()
        .unwrap_or_else(|e| panic!("installed, but the install locations are refused: {e}"));
    let exe = format!("{}\\Thermo.exe", install_dir.trim_end_matches('\\'));
    let chain = trust::launch_chain(&exe, &program_files).unwrap();
    let pins = acl::pin_chain(&chain).unwrap_or_else(|e| panic!("installed chain: {e}"));
    assert_eq!(pins.len(), chain.len());
    eprintln!("checked and held: {chain:?}");
}

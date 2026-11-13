//! Thermo's packages must always be installable over a newer build with a plain `dpkg -i`: the
//! updater's rollback and recovery rely on it and never remove the package (review round 3). So no
//! `preinst` (which could refuse a downgrade), and the scripts dpkg runs during an upgrade or a
//! downgrade of an installed Thermo (`prerm upgrade`, `postrm upgrade`, the error unwinds) succeed.

use std::path::{Path, PathBuf};
use std::process::Command;

fn installer() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../installer/linux")
}

#[test]
fn packages_ship_no_preinst() {
    assert!(
        !installer().join("debian/preinst").exists(),
        "a preinst could refuse the downgrade the updater's rollback depends on"
    );
    let build = std::fs::read_to_string(installer().join("build-deb.sh")).unwrap();
    assert!(
        build.contains("DEBIAN/preinst") && build.contains("never ship a preinst"),
        "build-deb.sh refuses to build a package with a preinst"
    );
}

#[test]
fn upgrade_and_downgrade_script_paths_succeed() {
    // Stub the systemd helpers so the scripts' real control flow runs without touching the host.
    let stubs = std::env::temp_dir().join(format!("thermo-script-stubs-{}", std::process::id()));
    std::fs::create_dir_all(&stubs).unwrap();
    for tool in [
        "systemctl",
        "deb-systemd-helper",
        "deb-systemd-invoke",
        "systemd-sysusers",
    ] {
        let p = stubs.join(tool);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let path = format!("{}:/usr/bin:/bin", stubs.display());
    for (script, args) in [
        ("prerm", &["upgrade", "0.17.1-120"][..]),
        ("prerm", &["failed-upgrade", "0.18.0-121"]),
        ("postrm", &["upgrade", "0.17.1-120"]),
        ("postrm", &["failed-upgrade", "0.18.0-121"]),
        ("postrm", &["abort-upgrade", "0.18.0-121"]),
        ("postinst", &["abort-upgrade", "0.18.0-121"]),
    ] {
        let out = Command::new("sh")
            .arg(installer().join("debian").join(script))
            .args(args)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{script} {args:?} must not fail a version change: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&stubs);
}

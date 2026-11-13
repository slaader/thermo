//! Running CLI commands as the daemon's user. The daemon's files (`/var/lib/thermo/Sharing`,
//! `History`) belong to `thermo` and are private (0700/0600, `PrivateDir` checks the owner). When
//! `thermo accounts add …` runs as root (`sudo`), the CLI **drops** to `thermo` (supplementary
//! groups, gid, uid — irreversibly, before touching any file), so every file it creates is the
//! daemon's and the CLI never acts on them with more rights than the daemon has.

/// (uid, gid, home) of a user.
pub fn lookup(name: &str) -> Option<(u32, u32)> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 8192];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    let r = unsafe { libc::getpwnam_r(c.as_ptr(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    if r != 0 || out.is_null() {
        return None;
    }
    Some((pw.pw_uid, pw.pw_gid))
}

pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

/// As root: become `user` for the rest of this process. Ok(false) = not root (nothing done).
pub fn drop_to(user: &str) -> Result<bool, String> {
    if euid() != 0 {
        return Ok(false);
    }
    let (uid, gid) = lookup(user).ok_or_else(|| {
        format!("the system user '{user}' does not exist (is the thermo package installed?)")
    })?;
    if uid == 0 {
        return Err(format!("the user '{user}' is root; refusing"));
    }
    unsafe {
        let groups = [gid as libc::gid_t];
        if libc::setgroups(1, groups.as_ptr()) != 0 {
            return Err(format!("setgroups: {}", std::io::Error::last_os_error()));
        }
        #[cfg(target_os = "linux")]
        let (rg, ru) = (
            libc::setresgid(gid, gid, gid),
            libc::setresuid(uid, uid, uid),
        );
        #[cfg(not(target_os = "linux"))]
        let (rg, ru) = (libc::setgid(gid), libc::setuid(uid));
        if rg != 0 {
            return Err(format!("setgid: {}", std::io::Error::last_os_error()));
        }
        if ru != 0 {
            return Err(format!("setuid: {}", std::io::Error::last_os_error()));
        }
        // Irreversible: getting root back must fail.
        if libc::setuid(0) == 0 {
            return Err("could not drop root".into());
        }
    }
    Ok(true)
}

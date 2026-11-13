//! Who may change a Windows file, directory or registry key that Thermo trusts — the OS-neutral
//! rules, so they are tested on every system. The Windows side reads the owner and DACL on a handle
//! (`thermo_service::update::acl`) and asks [`verdict`].
//!
//! * The updater's trusted keys and the elevated launch path (review round 2, finding 7) may be
//!   **written** by SYSTEM, Administrators and TrustedInstaller only ([`FILE_WRITE`]).
//! * Every ancestor directory of the launch path, up to the volume root, may give nobody else a right
//!   that **replaces** an entry ([`FILE_REPLACE`]: delete, delete-child — enough to rename a child —
//!   change permissions or owner, full control); ordinary users may still create folders in `C:\`.
//! * The registry keys the launch path comes from: no write right for anyone else ([`KEY_WRITE`]).
//!
//! Inherit-only entries (templates for children) are ignored; deny entries only take access away;
//! any other entry type, an untrusted owner (an owner may always rewrite the DACL) or a missing DACL
//! refuses.

/// Well-known SIDs that may write what Thermo trusts.
pub const SYSTEM: &str = "S-1-5-18";
pub const ADMINS: &str = "S-1-5-32-544";
pub const TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// Rights that change a file, or a directory's entries.
pub const FILE_WRITE: u32 = 0x0002 // FILE_WRITE_DATA / ADD_FILE
    | 0x0004 // FILE_APPEND_DATA / ADD_SUBDIRECTORY
    | 0x0040 // FILE_DELETE_CHILD
    | 0x0100 // FILE_WRITE_ATTRIBUTES
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_ALL
    | GENERIC_WRITE;

/// Rights on an ancestor directory that let a principal rename, delete or re-permission it or one of
/// its entries.
pub const FILE_REPLACE: u32 = 0x0040 // FILE_DELETE_CHILD
    | DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_ALL;

/// Rights that change a registry key: set value, create subkey, create link, delete, permissions,
/// owner, generic write / all.
pub const KEY_WRITE: u32 =
    0x0002 | 0x0004 | 0x0020 | DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE;

pub const ACCESS_ALLOWED: u8 = 0;
pub const ACCESS_DENIED: u8 = 1;
pub const INHERIT_ONLY: u8 = 0x08;

/// One DACL entry as read from a security descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    pub kind: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
}

/// SYSTEM, Administrators, TrustedInstaller (or `extra`, the simulation user).
pub fn trusted(sid: &str, extra: Option<&str>) -> bool {
    [SYSTEM, ADMINS, TRUSTED_INSTALLER].contains(&sid) || (!sid.is_empty() && Some(sid) == extra)
}

/// Ok when only trusted principals own `what` and hold any of `mask`. `dacl` None = a null DACL.
pub fn verdict(
    what: &str,
    owner: &str,
    dacl: Option<&[Ace]>,
    mask: u32,
    extra: Option<&str>,
) -> Result<(), String> {
    if !trusted(owner, extra) {
        return Err(format!(
            "{what} is owned by {owner}, not SYSTEM, Administrators or TrustedInstaller"
        ));
    }
    let Some(dacl) = dacl else {
        return Err(format!("{what} has no DACL (everyone may change it)"));
    };
    for ace in dacl {
        if ace.flags & INHERIT_ONLY != 0 {
            continue;
        }
        match ace.kind {
            ACCESS_DENIED => {}
            ACCESS_ALLOWED => {
                if ace.mask & mask != 0 && !trusted(&ace.sid, extra) {
                    return Err(format!("{what} can be changed by {}", ace.sid));
                }
            }
            t => return Err(format!("{what}: unexpected ACE type {t}")),
        }
    }
    Ok(())
}

/// Every object of the elevated launch path with the rights it must not give away: the volume root
/// and every directory above `program_files` ([`FILE_REPLACE`]), then `program_files`, the install
/// directory and the executable ([`FILE_WRITE`]). Only a plain `X:\…` path without `.`/`..` or empty
/// components is accepted.
pub fn launch_chain(exe: &str, program_files: &str) -> Result<Vec<(String, u32)>, String> {
    let parts = |p: &str| -> Result<Vec<String>, String> {
        let p = p.trim().trim_end_matches('\\');
        let b = p.as_bytes();
        if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return Err(format!("{p} is not a local drive path"));
        }
        let rest: Vec<String> = p[3..].split('\\').map(str::to_string).collect();
        if rest
            .iter()
            .any(|c| c.is_empty() || c == "." || c == ".." || c.contains('/'))
        {
            return Err(format!("{p} is not a plain path"));
        }
        Ok(std::iter::once(p[..2].to_string()).chain(rest).collect())
    };
    let exe_parts = parts(exe)?;
    let pf_parts = parts(program_files)?;
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if exe_parts.len() != pf_parts.len() + 2
        || !pf_parts.iter().zip(&exe_parts).all(|(a, b)| same(a, b))
    {
        return Err(format!("{exe} is not <Program Files>\\Thermo\\Thermo.exe"));
    }
    let mut out = vec![(format!("{}\\", exe_parts[0]), FILE_REPLACE)];
    let mut path = exe_parts[0].clone();
    for (i, c) in exe_parts.iter().enumerate().skip(1) {
        path = format!("{path}\\{c}");
        let mask = if i + 1 < pf_parts.len() {
            FILE_REPLACE
        } else {
            FILE_WRITE
        };
        out.push((path.clone(), mask));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1111-2222-3333-1001";
    const USERS: &str = "S-1-5-32-545";
    const AUTH_USERS: &str = "S-1-5-11";
    const CREATOR_OWNER: &str = "S-1-3-0";
    const READ_EXECUTE: u32 = 0x0012_00a9;

    fn allow(sid: &str, mask: u32) -> Ace {
        Ace {
            kind: ACCESS_ALLOWED,
            flags: 0,
            mask,
            sid: sid.into(),
        }
    }
    fn inherit_only(sid: &str, mask: u32) -> Ace {
        Ace {
            flags: INHERIT_ONLY,
            ..allow(sid, mask)
        }
    }
    /// Windows 11's `C:\`: Authenticated Users may create folders there (append/add-subdirectory).
    fn drive_root() -> Vec<Ace> {
        vec![
            allow(ADMINS, 0x1f01ff),
            allow(SYSTEM, 0x1f01ff),
            allow(USERS, READ_EXECUTE),
            allow(AUTH_USERS, 0x0004),
            inherit_only(AUTH_USERS, 0x0001_0000 | GENERIC_WRITE),
        ]
    }
    /// `C:\Program Files` and what the MSI creates below it.
    fn program_files() -> Vec<Ace> {
        vec![
            allow(TRUSTED_INSTALLER, 0x1f01ff),
            allow(SYSTEM, 0x1301bf),
            allow(ADMINS, 0x1301bf),
            allow(USERS, READ_EXECUTE),
            inherit_only(CREATOR_OWNER, GENERIC_ALL),
            allow("S-1-15-2-1", READ_EXECUTE),
        ]
    }

    /// Review round 2, finding 7: the default install passes; a user-owned or replaceable ancestor,
    /// a writable leaf and unknown or missing ACLs refuse.
    #[test]
    fn ancestors_may_not_be_replaceable_and_leaves_not_writable() {
        assert_eq!(
            verdict(
                "C:\\",
                TRUSTED_INSTALLER,
                Some(&drive_root()),
                FILE_REPLACE,
                None
            ),
            Ok(())
        );
        assert_eq!(
            verdict(
                "C:\\Program Files",
                TRUSTED_INSTALLER,
                Some(&program_files()),
                FILE_WRITE,
                None
            ),
            Ok(())
        );
        // A user-owned parent (the reviewer's D:\UserOwned): its owner may rename what is in it.
        assert!(verdict(
            "D:\\UserOwned",
            USER,
            Some(&drive_root()),
            FILE_REPLACE,
            None
        )
        .is_err());
        // Delete-child, delete, permissions or full control for an ordinary user on an ancestor.
        for mask in [0x0040, DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL] {
            let mut d = drive_root();
            d.push(allow(USERS, mask));
            assert!(
                verdict("D:\\Apps", ADMINS, Some(&d), FILE_REPLACE, None).is_err(),
                "{mask:#x}"
            );
        }
        // The same root ACL would be too open for the install directory itself.
        assert!(verdict(
            "C:\\Program Files\\Thermo",
            ADMINS,
            Some(&drive_root()),
            FILE_WRITE,
            None
        )
        .is_err());
        // Deny entries only take away; inherit-only templates do not apply to the object itself.
        let mut d = program_files();
        d.push(Ace {
            kind: ACCESS_DENIED,
            flags: 0,
            mask: GENERIC_ALL,
            sid: USERS.into(),
        });
        d.push(inherit_only(USERS, GENERIC_ALL));
        assert_eq!(verdict("x", ADMINS, Some(&d), FILE_WRITE, None), Ok(()));
        // An object-type or other entry kind, and a null DACL, refuse.
        let mut odd = program_files();
        odd.push(Ace {
            kind: 5,
            flags: 0,
            mask: 0x1,
            sid: USERS.into(),
        });
        assert!(verdict("x", ADMINS, Some(&odd), FILE_WRITE, None).is_err());
        assert!(verdict("x", ADMINS, None, FILE_WRITE, None).is_err());
    }

    /// Review round 2, finding 7: the registry keys the location comes from must not be writable by
    /// anyone else either.
    #[test]
    fn registry_keys_must_be_admin_only() {
        let key = vec![
            allow(ADMINS, 0x000f_003f),
            allow(SYSTEM, 0x000f_003f),
            allow(USERS, 0x0002_0019), // KEY_READ
            inherit_only(CREATOR_OWNER, GENERIC_ALL),
        ];
        assert_eq!(
            verdict(
                "HKLM\\SOFTWARE\\Thermo",
                ADMINS,
                Some(&key),
                KEY_WRITE,
                None
            ),
            Ok(())
        );
        for mask in [0x0002, 0x0004, 0x0020, WRITE_DAC] {
            let mut k = key.clone();
            k.push(allow(USERS, mask));
            assert!(
                verdict("k", ADMINS, Some(&k), KEY_WRITE, None).is_err(),
                "{mask:#x}"
            );
        }
        assert!(
            verdict("k", USER, Some(&key), KEY_WRITE, None).is_err(),
            "delegated owner"
        );
    }

    /// Review round 2, finding 7: every ancestor up to the volume root is in the chain, with the
    /// stricter rule from Program Files down; odd paths refuse.
    #[test]
    fn the_launch_chain_covers_every_ancestor() {
        let c = launch_chain(r"C:\Program Files\Thermo\Thermo.exe", r"C:\Program Files\").unwrap();
        assert_eq!(
            c,
            vec![
                (r"C:\".to_string(), FILE_REPLACE),
                (r"C:\Program Files".to_string(), FILE_WRITE),
                (r"C:\Program Files\Thermo".to_string(), FILE_WRITE),
                (
                    r"C:\Program Files\Thermo\Thermo.exe".to_string(),
                    FILE_WRITE
                ),
            ]
        );
        // The reviewer's example: the user-owned parent of a registered Program Files is checked.
        let c = launch_chain(
            r"D:\UserOwned\ProtectedPF\Thermo\Thermo.exe",
            r"D:\UserOwned\ProtectedPF",
        )
        .unwrap();
        let names: Vec<&str> = c.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            names,
            [
                r"D:\",
                r"D:\UserOwned",
                r"D:\UserOwned\ProtectedPF",
                r"D:\UserOwned\ProtectedPF\Thermo",
                r"D:\UserOwned\ProtectedPF\Thermo\Thermo.exe"
            ]
        );
        assert_eq!(c[1].1, FILE_REPLACE);
        assert_eq!(c[2].1, FILE_WRITE);
        for (exe, pf) in [
            (r"\\server\share\Thermo\Thermo.exe", r"\\server\share"),
            (
                r"\\?\C:\Program Files\Thermo\Thermo.exe",
                r"C:\Program Files",
            ),
            (
                r"C:\Program Files\..\Thermo\Thermo.exe",
                r"C:\Program Files\..",
            ),
            (r"C:\Program Files\\Thermo\Thermo.exe", r"C:\Program Files"),
            (r"C:\Program Files\Other\Thermo.exe\x", r"C:\Program Files"),
            (r"C:\Elsewhere\Thermo\Thermo.exe", r"C:\Program Files"),
        ] {
            assert!(launch_chain(exe, pf).is_err(), "{exe}");
        }
    }
}

//! Who may serve and who may use the collector pipe (OS-neutral policy, unit-tested everywhere).
//!
//! Review phase 1, finding 1: a client must not talk to a counterfeit pipe server. Two layers:
//! * the client opens the pipe with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, so even a
//!   counterfeit server only ever gets an *identification* token — it can read who the client is
//!   but can never act as the client (`win::pipe::CLIENT_FLAGS`);
//! * the client authenticates the endpoint before sending anything: the pipe object's **owner** must
//!   be LocalSystem or BUILTIN\Administrators. The real collector sets owner `BA` explicitly
//!   ([`pipe_sddl`]); only a SYSTEM or elevated-administrator token may assign that owner. A
//!   squatter running as an ordinary user — or as a non-elevated (filtered) administrator, whose
//!   Administrators group is deny-only — can only own the pipe as its own user SID.

/// SID strings accepted as owner of the collector pipe.
pub const TRUSTED_PIPE_OWNERS: [&str; 2] = ["S-1-5-18", "S-1-5-32-544"];

/// FILE_GENERIC_READ | FILE_WRITE_DATA. Deliberately not FILE_APPEND_DATA (= FILE_CREATE_PIPE_INSTANCE).
pub const USER_PIPE_RIGHTS: u32 = 0x0012_0089 | 0x0000_0002;

pub fn trusted_pipe_owner(sid: &str) -> bool {
    TRUSTED_PIPE_OWNERS.contains(&sid)
}

/// Owner Administrators (assignable only by SYSTEM / elevated admins, see the module docs),
/// protected DACL: SYSTEM and Administrators full access, the one configured user read/write
/// without FILE_CREATE_PIPE_INSTANCE.
pub fn pipe_sddl(user_sid: &str) -> String {
    format!("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x{USER_PIPE_RIGHTS:08x};;;{user_sid})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_system_and_administrators_may_own_the_pipe() {
        assert!(trusted_pipe_owner("S-1-5-18"));
        assert!(trusted_pipe_owner("S-1-5-32-544"));
        for sid in [
            "S-1-5-21-1004336348-1177238915-682003330-1001", // an ordinary user
            "S-1-5-32-545",                                  // BUILTIN\Users
            "S-1-1-0",                                       // Everyone
            "S-1-5-19",                                      // LocalService
            "S-1-5-20",                                      // NetworkService
            "S-1-5-11",                                      // Authenticated Users
            "S-1-5-18-1",
            "",
        ] {
            assert!(!trusted_pipe_owner(sid), "{sid}");
        }
    }

    #[test]
    fn the_real_server_assigns_a_trusted_owner_and_no_pipe_instance_right() {
        let sddl = pipe_sddl("S-1-5-21-1-2-3-1001");
        let owner = sddl
            .strip_prefix("O:")
            .and_then(|r| r.split("D:").next())
            .unwrap();
        assert_eq!(owner, "BA");
        assert!(trusted_pipe_owner("S-1-5-32-544"));
        assert!(sddl.contains("D:P("), "protected DACL");
        assert_eq!(USER_PIPE_RIGHTS & 0x4, 0, "no FILE_CREATE_PIPE_INSTANCE");
        assert!(sddl.ends_with("(A;;0x0012008b;;;S-1-5-21-1-2-3-1001)"));
    }
}

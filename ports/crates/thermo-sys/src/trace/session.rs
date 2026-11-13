//! ETW session identity (round 2, finding 14). Every Thermo session gets a GUID derived from its
//! name, so differently named sessions (the collector's, a `thermo-probe --trace`, tests) coexist,
//! while the same name always maps to the same GUID — orphan recovery by name stays consistent.
//! ETW logger names are case-insensitive, so the name is upper-cased before hashing.

/// RFC 9562 version-8 (custom) GUID, as `GUID::from_u128` expects, from the session name.
pub fn session_guid(name: &str) -> u128 {
    let key = format!("thermo-etw-session:{}", name.to_uppercase());
    // Two independent 64-bit FNV-1a hashes: uniqueness among a handful of names is all that is
    // needed (not a security property — a colliding session is refused, never stopped).
    let fnv = |offset: u64| {
        key.bytes().fold(offset, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    let hi = fnv(0xcbf2_9ce4_8422_2325);
    let lo = fnv(0x6c62_272e_07bb_0142);
    let mut u = ((hi as u128) << 64) | lo as u128;
    u = (u & !(0xf << 76)) | (0x8 << 76); // version 8
    u = (u & !(0b11 << 62)) | (0b10 << 62); // RFC variant
    u
}

/// Alias of Thermo's private object namespace for ownership locks (round 3, finding 15). Its
/// boundary requires BUILTIN\Administrators and High integrity, so a non-elevated process can
/// neither create nor open it — unlike `Global\`, which any user may populate.
pub const LOCK_NAMESPACE: &str = "ThermoEtwLocks";

/// Name of the per-session ownership lock inside [`LOCK_NAMESPACE`].
pub fn owner_token_name(name: &str) -> String {
    format!(r"{LOCK_NAMESPACE}\Owner-{:032x}", session_guid(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn guid_is_stable_case_insensitive_and_distinct_per_name() {
        let a = session_guid("Thermo Scheduler Trace");
        assert_eq!(a, session_guid("Thermo Scheduler Trace"));
        assert_eq!(a, session_guid("THERMO scheduler trace"));
        assert_ne!(a, session_guid("Thermo Probe Trace"));
        // Never the single fixed GUID every phase 1 session shared.
        assert_ne!(a, 0x7d3a8a4e_5c1b_4f2e_9b61_2f0c8e9d4a17);
        let mut seen = HashSet::new();
        for i in 0..20_000 {
            assert!(seen.insert(session_guid(&format!("Thermo Test {i}"))));
        }
        assert_eq!((a >> 76) & 0xf, 8, "version 8");
        assert_eq!((a >> 62) & 0b11, 0b10, "RFC variant");
        assert_eq!(owner_token_name("x"), owner_token_name("X"));
        assert!(owner_token_name("x").starts_with(r"ThermoEtwLocks\Owner-"));
        assert!(
            !owner_token_name("x").starts_with("Global"),
            "not in the user-writable namespace"
        );
    }
}

//! `ShareHub.local`: only private and link-local addresses may connect (string rules of the Mac).

use std::net::IpAddr;

/// The textual form the Mac checks (`NWEndpoint.Host` description, scope id stripped, lowercase).
pub fn address_text(ip: IpAddr) -> String {
    ip.to_canonical().to_string().to_lowercase()
}

/// Loopback, RFC 1918, link-local, IPv6 ULA (`fc`/`fd` prefix) and `fe80:`. IPv4-mapped IPv6
/// addresses (a dual-stack socket on Windows) are judged as IPv4.
pub fn is_local(ip: IpAddr) -> bool {
    let text = address_text(ip);
    if text == "::1"
        || text.starts_with("fe80:")
        || text.starts_with("fc")
        || text.starts_with("fd")
    {
        return true;
    }
    let p: Vec<i64> = text.split('.').filter_map(|x| x.parse().ok()).collect();
    p.len() == 4
        && p.iter().all(|x| (0..=255).contains(x))
        && (p[0] == 10
            || p[0] == 127
            || (p[0] == 192 && p[1] == 168)
            || (p[0] == 172 && (16..=31).contains(&p[1]))
            || (p[0] == 169 && p[1] == 254))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_addresses() {
        for ok in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.50.28",
            "172.16.0.1",
            "172.31.255.255",
            "169.254.1.1",
            "::1",
            "fe80::1",
            "fd12:3456::1",
            "fc00::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(is_local(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "172.32.0.1",
            "192.169.0.1",
            "2001:db8::1",
            "::",
            "0.0.0.0",
            "100.64.0.1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_local(bad.parse().unwrap()), "{bad}");
        }
    }
}

//! Small helpers that mirror Foundation behaviour the Swift validators rely on.

use base64::Engine as _;

/// `UUID(uuidString:)`: exactly `8-4-4-4-12` hexadecimal digits, either case.
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    b.iter().enumerate().all(|(i, c)| match i {
        8 | 13 | 18 | 23 => *c == b'-',
        _ => c.is_ascii_hexdigit(),
    })
}

/// Canonical (uppercase) form of a UUID string, as Swift's `UUID.uuidString` prints it.
pub fn canonical_uuid(s: &str) -> Option<String> {
    is_uuid(s).then(|| s.to_ascii_uppercase())
}

/// Formats 16 random bytes as an RFC 4122 version 4 UUID in Swift's uppercase form.
pub fn uuid_v4_from_bytes(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// `CharacterSet.controlCharacters`: Unicode general categories Cc and Cf.
/// The table is checked against Foundation by the `control-characters.json` fixture.
pub fn is_control(c: char) -> bool {
    let v = c as u32;
    // Cc
    if v <= 0x1f || (0x7f..=0x9f).contains(&v) {
        return true;
    }
    // Cf (sorted ranges)
    const CF: &[(u32, u32)] = &[
        (0x00AD, 0x00AD),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
    ];
    CF.iter().any(|(a, b)| (*a..=*b).contains(&v))
}

/// True when any Unicode scalar of `s` is a control character (`CharacterSet.controlCharacters`).
pub fn has_control(s: &str) -> bool {
    s.chars().any(is_control)
}

/// `Data(base64Encoded:)` with no options: standard alphabet, padding required, no whitespace,
/// non-zero trailing bits tolerated ("QR==" decodes like "QQ==", as Foundation does).
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    use base64::engine::{
        general_purpose::GeneralPurpose, DecodePaddingMode, GeneralPurposeConfig,
    };
    const FOUNDATION: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
    );
    FOUNDATION.decode(s).ok()
}

/// `Data.base64EncodedString()`.
pub fn base64_encode(d: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(d)
}

/// Lowercase hex of bytes (`String(format:"%02x")`).
pub fn hex(d: &[u8]) -> String {
    d.iter().map(|x| format!("{x:02x}")).collect()
}

/// `x.map{$0.isFinite && range.contains($0)} ?? true`.
pub fn opt_in(x: Option<f64>, lo: f64, hi: f64) -> bool {
    x.is_none_or(|v| v.is_finite() && v >= lo && v <= hi)
}

/// Non-optional variant of [`opt_in`].
pub fn in_range(x: f64, lo: f64, hi: f64) -> bool {
    x.is_finite() && x >= lo && x <= hi
}

/// 2^50 bytes (1 PiB), the byte ceiling used throughout the Swift validators.
pub const PIB: u64 = 1 << 50;

/// Readings.swift `validBytes`: a byte count cannot exceed physical memory (when known) nor 1 PiB.
pub fn valid_bytes(x: Option<u64>, within: Option<u64>) -> bool {
    x.is_none_or(|v| v <= within.unwrap_or(PIB).min(PIB))
}

/// Allowed rolling-window lengths in seconds.
pub const WINDOWS: [i64; 4] = [1, 5, 10, 30];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uuid() {
        assert!(is_uuid("6F9619FF-8B86-D011-B42D-00CF4FC964FF"));
        assert!(is_uuid("6f9619ff-8b86-d011-b42d-00cf4fc964ff"));
        assert!(!is_uuid("6F9619FF8B86-D011-B42D-00CF4FC964FF0"));
        assert!(!is_uuid(""));
        let u = uuid_v4_from_bytes([0xab; 16]);
        assert!(is_uuid(&u));
        assert_eq!(&u[14..15], "4");
    }
    #[test]
    fn b64() {
        assert_eq!(base64_decode("AAAA").unwrap(), vec![0, 0, 0]);
        assert!(base64_decode("AAA").is_none());
        assert!(base64_decode("AA AA").is_none());
    }
}

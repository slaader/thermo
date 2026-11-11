//! Mirror of `Sources/ThermoCore/SampleRate.swift`.

/// Collector sampling rate: 4, 2 or 1 samples per second on a 250 ms timer grid.
pub struct SampleRate;

impl SampleRate {
    pub const ALLOWED: [i64; 3] = [4, 2, 1];
    pub const DEFAULT_HZ: i64 = 4;
    pub fn valid(hz: i64) -> i64 {
        if Self::ALLOWED.contains(&hz) {
            hz
        } else {
            Self::DEFAULT_HZ
        }
    }
    pub fn interval_ns(hz: i64) -> u64 {
        1_000_000_000 / Self::valid(hz) as u64
    }
    /// Whether the 250 ms tick at `unix` takes a sample. The first sample picks a tick away from whole
    /// Unix seconds; later ones keep that phase by monotonic elapsed time (±125 ms).
    pub fn takes(tick_at_unix: f64, hz: i64, since_last_ns: Option<u64>) -> bool {
        let hz = Self::valid(hz);
        if hz >= 4 {
            return true;
        }
        match since_last_ns {
            None => Self::preferred(tick_at_unix, hz),
            Some(n) => n >= Self::interval_ns(hz) - 125_000_000,
        }
    }
    pub fn preferred(unix: f64, hz: i64) -> bool {
        if !unix.is_finite() {
            return true;
        }
        let f = if hz == 1 {
            unix - unix.floor()
        } else {
            unix * 2.0 - (unix * 2.0).floor()
        };
        if hz == 1 {
            (0.25..0.75).contains(&f)
        } else {
            (0.125..0.875).contains(&f)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates() {
        assert_eq!(SampleRate::valid(3), 4);
        assert_eq!(SampleRate::interval_ns(2), 500_000_000);
        assert!(SampleRate::takes(10.0, 4, None));
        assert!(!SampleRate::takes(10.0, 1, None));
        assert!(SampleRate::takes(10.5, 1, None));
        assert!(SampleRate::takes(10.25, 2, None));
        assert!(!SampleRate::takes(10.0, 2, None));
        assert!(SampleRate::takes(0.0, 1, Some(875_000_000)));
        assert!(!SampleRate::takes(0.0, 1, Some(874_999_999)));
    }
}

//! thermo-wire — the Thermo wire protocol and shared JSON files as a serde mirror of the Swift
//! reference (`Sources/ThermoCore/*.swift`, `ShareConfig` from `Sources/ThermoApp/Sharing.swift`).
//!
//! Compatibility rules (verified by the golden fixtures in `tests/fixtures`, produced by the Swift
//! encoder with `Tools/gen-wire-fixtures.sh`):
//! * JSON keys are the Swift property names (`spanNS`, `hostID`, `cadenceMS`, …).
//! * Swift `Optional` ⇒ `Option`, omitted when `None`, tolerated when missing.
//! * Every other key is required on decode, because Swift's synthesized `Codable` ignores property
//!   defaults when decoding. Unknown keys are ignored on both sides.
//! * Swift `Int` ⇒ `i64`, `UInt64` ⇒ `u64`, `Double` ⇒ `f64`; any JSON number is accepted for a
//!   double. Never serialize a non-finite double: serde_json writes `null`, which a Mac rejects for
//!   a non-optional field. Every `validate()` refuses non-finite values, so validate before sending.
//! * `Date` (only `WidgetSample.updatedAt`) is a double of seconds since 2001-01-01.
//! * `validate()` functions are ported rule for rule and return the same [`WireError`] kinds.
//!
//! Byte limits use UTF-8 lengths (`utf8.count`); "control characters" are Unicode Cc + Cf
//! (`CharacterSet.controlCharacters`).

pub mod accounts;
pub mod frame;
pub mod models;
pub mod monitoring;
pub mod readings;
pub mod remote_process;
pub mod remote_update;
pub mod sample_rate;
pub mod share_config;
pub mod updates;
pub mod updates_linux;
pub mod updates_windows;
pub mod util;
pub mod widget;

pub use accounts::{AccountFile, AccountRecord, AccountRules, TokenUse};
pub use frame::{ClockReference, FrameCodec, SequenceGuard};
pub use models::*;
pub use monitoring::{GpuProcessReading, GpuWindowReading, MemoryBreakdown, TrendPoint};
pub use readings::{
    DiskSpace, DisksReply, MinuteRow, MinutesReply, Reading, ReadingCursor, SamplesReply,
};
pub use remote_process::{ProcessAction, SignalReply, SignalRequest, SignalState};
pub use remote_update::{UpdateReply, UpdateState};
pub use sample_rate::SampleRate;
pub use share_config::ShareConfig;
pub use widget::{
    PowerBin, PowerSnapshot, PowerValues, ProcessWindow, WidgetHostChoice, WidgetProcess,
    WidgetSnapshot,
};

/// Swift `WireError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    Invalid,
    Oversized,
    Version,
    Replay,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            WireError::Invalid => "invalid",
            WireError::Oversized => "oversized",
            WireError::Version => "version",
            WireError::Replay => "replay",
        })
    }
}

impl std::error::Error for WireError {}

/// Which validation rules apply to measurement-source names (power `source`, `gpuLimitSource`).
///
/// * [`Rules::MAC_0_15`] (the default of every `validate()`, mirroring origin/main 6373f3e / 0.15.x):
///   `SourceLabel` in `Sources/ThermoCore/Models.swift` accepts any [`source_label_valid`] name and a
///   measured (`estimated == false`) power block. Every size, range and finite-number check is the
///   same, and `PowerValues.ane` stays required (a non-Mac host sends 0).
/// * [`Rules::MAC_0_14`]: exactly what a Mac up to 0.14 accepts — power only `powermetrics` +
///   `estimated`, `gpuLimitSource` only the three macOS sources. A host checks its own outgoing
///   snapshot with these while it may be viewed by such Macs (`send_extended_sources` off).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub extended_sources: bool,
}

impl Rules {
    pub const MAC_0_14: Rules = Rules {
        extended_sources: false,
    };
    pub const MAC_0_15: Rules = Rules {
        extended_sources: true,
    };
}

impl Default for Rules {
    fn default() -> Self {
        Rules::MAC_0_15
    }
}

/// Swift 0.15 `SourceLabel.valid`: 1–32 ASCII letters, digits or `+ . _ -` (e.g. `rapl+adl`, `wddm`).
pub fn source_label_valid(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'_' | b'-'))
}

/// The TLS port every Thermo listens on.
pub const SHARE_PORT: u16 = 49286;

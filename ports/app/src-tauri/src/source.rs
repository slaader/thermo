//! The boundary between the UI and whatever produces measurements.
//!
//! Every source hands out JSON in the exact shape the Mac app sends on the wire
//! (`SharedSnapshot` and `CoreHistory` in `Sources/ThermoCore/Models.swift`). Phase 1 uses the
//! simulator in `sim.rs`; phase 2 swaps in the collector service (named pipe) or a remote host
//! (`thermo-share`) without touching the tray, the windows or the front end.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The selected process (`OwnerIdentity` with kind "application"). `birth` is a u64 that does not
/// fit a JS number, so the front end sends it as a decimal string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Selection {
    pub pid: i64,
    pub birth: u64,
}

pub trait DataSource: Send {
    /// The snapshot for "now", in the wire shape of `SharedSnapshot`. Called at the sample rate.
    fn next(&mut self) -> Value;
    /// `CoreHistory` (10 s bins with per-owner shares) for one logical CPU, for the core detail.
    fn core_history(&self, core: usize) -> Option<Value>;
    /// Rolling window of the dashboard: 1, 5, 10 or 30 s.
    fn set_window(&mut self, seconds: u32);
    /// Sample rate of this host: 4, 2 or 1 Hz.
    fn set_rate(&mut self, hz: u32);
    /// Process the UI focuses; the source keeps it in the process list and the per-core shares.
    fn set_selection(&mut self, selection: Option<Selection>);
}

pub const WINDOWS: [u32; 4] = [1, 5, 10, 30];
pub const RATES: [u32; 3] = [4, 2, 1];

pub fn valid_window(seconds: u32) -> u32 {
    if WINDOWS.contains(&seconds) {
        seconds
    } else {
        10
    }
}

pub fn valid_rate(hz: u32) -> u32 {
    if RATES.contains(&hz) {
        hz
    } else {
        4
    }
}

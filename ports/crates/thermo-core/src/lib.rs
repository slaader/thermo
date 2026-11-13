//! thermo-core — platform-neutral Thermo logic, ported from the Swift reference.
//!
//! | Module | Swift source |
//! | --- | --- |
//! | [`accounts`] | `ThermoCore/Accounts.swift` (`AccountCrypto`, `LoginThrottle`), tokens from `ThermoApp/Sharing.swift` |
//! | [`private_files`] | `PrivateFiles` in `ThermoApp/Sharing.swift` (config.json, accounts.json + lock) |
//! | [`update`] | `ThermoCore/Updates.swift` (`UpdateSignature`, `UpdateHash`, `UpdateArchive`) |
//! | [`remote_update`] | `ThermoCore/RemoteUpdate.swift` |
//! | [`process_control`] | `ThermoCore/ProcessControl.swift`, `ThermoCore/RemoteProcessControl.swift` (process menu, "signal") |
//! | [`update_plan`] | `ThermoCore/UpdatePlan.swift` (update center) |
//! | [`trust`] | Windows only in practice: who may change a trusted file, directory or registry key (OS-neutral rules) |
//! | [`readings`] | `ThermoCore/Readings.swift`, `TrendRing`, `ThermoApp/History.swift` (`MinuteStore`, `HistoryEngine`) |
//! | [`rolling`] | `ThermoApp/Rolling.swift`, `ThermoCore/CounterWindow.swift`, `ThermoCore/TraceDemand.swift` |
//! | [`history`] | `HistoryBin` (`ThermoApp/Models.swift`) and the bin + snapshot logic of `ThermoApp/Telemetry.swift` |
//! | [`clock`] | `ContinuousTime` |
//! | [`mapping`] | collector disk / memory → wire rows (`DiskSampler`, `MemoryBreakdown.capture`), one definition for app and CLI |
//! | [`monitoring`] | `PowerAccumulator`, `GPUProcessWindow` (rate sources) |
//! | [`overview`] | `AccountOverview` (Settings → Users & devices) |
//! | [`paths`] | per-user Sharing and History directories (app + CLI) |
//! | [`host`] | `HostModel`: collector samples → `SharedSnapshot` (publishing half of `ThermoApp/Telemetry.swift`), Windows app + Linux daemon |
//!
//! The collector input types ([`rolling::CoreFrame`], [`rolling::TraceFrame`], [`readings::Sample`])
//! are documented in [`rolling`] and [`history`].

pub mod accounts;
pub mod clock;
pub mod history;
pub mod host;
pub mod mapping;
pub mod monitoring;
pub mod overview;
pub mod paths;
pub mod private_files;
pub mod process_control;
pub mod readings;
pub mod remote_update;
pub mod rolling;
pub mod trust;
pub mod update;
pub mod update_plan;

pub use thermo_wire as wire;

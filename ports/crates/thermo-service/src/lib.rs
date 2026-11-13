//! thermo-service — the privileged collector (Mac equivalent: thermo-agent + thermo-trace + power
//! daemon). Phase 1 skeleton: `--console` mode runs the collector and the on-demand ETW trace and
//! serves `\\.\pipe\thermo-collector` to SYSTEM, Administrators and the local group `Thermo Users`
//! (service mode, phase 3a) or one named user (`--console`).
//! See Docs/PORTS.md and Reports/ports/phase1-windows-collectors.md.

pub mod demand;
pub mod endpoint;
pub mod install;
pub mod overlapped;
pub mod protocol;
pub mod update;

#[cfg(windows)]
pub mod win;

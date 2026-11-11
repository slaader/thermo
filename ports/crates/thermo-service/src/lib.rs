//! thermo-service — the privileged collector (Mac equivalent: thermo-agent + thermo-trace + power
//! daemon). Phase 1 skeleton: `--console` mode runs the collector and the on-demand ETW trace and
//! serves `\\.\pipe\thermo-collector` to SYSTEM, Administrators and one configured user only.
//! See Docs/PORTS.md and Reports/ports/phase1-windows-collectors.md.

pub mod demand;
pub mod endpoint;
pub mod overlapped;
pub mod protocol;

#[cfg(windows)]
pub mod win;

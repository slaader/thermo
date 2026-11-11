//! thermo-sys — host collectors for the Windows (and later Linux) Thermo port. See Docs/PORTS.md.
//!
//! * [`model`] — platform-neutral data model and the [`model::Collector`] trait;
//! * [`ntinfo`], [`gpu`], [`sensors`], [`trace`] — OS-neutral decoders and the scheduler frame
//!   accounting, unit-tested on every OS;
//! * `windows` — the Win32/NT/PDH/ETW back end (`cfg(windows)` only).

pub mod gpu;
pub mod model;
pub mod ntinfo;
pub mod pacing;
pub mod sensors;
pub mod trace;

#[cfg(windows)]
pub mod windows;

pub use model::*;

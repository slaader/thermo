//! thermo-sys — host collectors for the Windows and Linux Thermo ports. See Docs/PORTS.md.
//!
//! * [`model`] — platform-neutral data model and the [`model::Collector`] trait;
//! * [`ntinfo`], [`gpu`], [`sensors`], [`cputhermal`], [`pawnio_proto`], [`trace`] — OS-neutral decoders and the scheduler frame
//!   accounting, unit-tested on every OS;
//! * `windows` — the Win32/NT/PDH/ETW back end (`cfg(windows)` only);
//! * [`linux`] — `/proc`, hwmon, amdgpu sysfs, powercap (`cfg(unix)`: built and fixture-tested on
//!   the Mac too, run for real on Linux).

pub mod cputhermal;
pub mod gpu;
pub mod model;
pub mod ntinfo;
pub mod pacing;
pub mod pawnio_proto;
pub mod sensors;
pub mod trace;

#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub mod linux;

pub use model::*;

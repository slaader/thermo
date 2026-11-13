//! Windows back end (`cfg(windows)`): NT system information, PDH, DXGI/D3DKMT, AMD ADL, NVIDIA NVML,
//! storage IOCTLs, the ETW scheduler trace, the PawnIO CPU temperature client and process control for
//! the process menu. Nothing here installs a driver or a service.

pub mod adl;
pub mod collector;
pub mod control;
pub mod counters;
pub mod cputemp;
pub mod d3dkmt;
pub mod disks;
pub mod gpu;
pub mod nt;
pub mod nvml;
pub mod pawnio;
pub mod pdh;
pub mod process;
pub mod topology;
pub mod trace;
pub mod util;

pub use collector::{CollectorConfig, WindowsCollector};

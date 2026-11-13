//! The local host's data path (`HostModel`): moved to `thermo_core::host` so the headless Linux
//! daemon (`thermo-linux`) builds the same `SharedSnapshot` from the same code. Re-exported here
//! under its old path for the app.

pub use thermo_core::host::*;

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) use thermo_core::host::fixtures::{sample, topology, trace_frame};
}

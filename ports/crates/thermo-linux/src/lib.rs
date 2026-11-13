//! thermo-linux — Thermo for Linux, headless v1 (Docs/LINUX-INSTALL.md, Docs/UPDATES.md "Linux").
//!
//! * [`daemon`] — `thermod` (`thermo.service`): the Linux collector, `HostModel`, the TLS share
//!   server on 49286 (accounts/login, subscribe, pull API, history, remote `update`), the status
//!   file;
//! * [`update`] — the signed-envelope updater with dpkg, health check, rollback and quarantine;
//! * [`layout`], [`status`], [`privileges`] — paths, the daemon's status file, running CLI
//!   commands as the `thermo` user.
//!
//! Builds on every Unix (the Mac runs the unit tests); the daemon and the real installer run on
//! Linux only.

pub mod daemon;
pub mod layout;
pub mod privileges;
pub mod status;
pub mod update;

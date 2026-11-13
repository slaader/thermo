//! The Linux updater (Docs/UPDATES.md, "Linux"): the Mac/Windows signed-feed update with `dpkg` as
//! the installer and root as the only installing identity.
//!
//! * [`config`] — feed and trusted keys (root-owned);
//! * [`store`] — verified packages kept for rollback (root 0700);
//! * [`effects`] — dpkg / systemd (and the simulation) behind `thermo_service::update::txn::Effects`;
//! * [`run`] — `check`, `apply`, `rollback`, `status`, recovery and the daemon's remote request.

pub mod config;
pub mod effects;
pub mod run;
pub mod store;

//! The Windows updater (Docs/UPDATES.md, "Windows"): the Mac's signed-feed update with the
//! `ThermoCollector` service as the root installer.
//!
//! * The user side ([`client`], used by the `thermo` CLI and the app) fetches the signed envelope and
//!   the MSI into the user's cache (byte caps, deadlines, SHA-256), then **streams** the bytes to the
//!   service over the collector pipe ([`proto`]).
//! * The service ([`service`]) verifies the envelope with the admin-only keys in
//!   `%ProgramFiles%\Thermo\keys`, evaluates the offer (builds strictly increase, stale-feed floor,
//!   quarantine), writes the package into its SYSTEM-only store ([`store`]) while hashing it, and
//!   starts the **runner** — a copy of its own binary in the SYSTEM-only store, so it survives the
//!   MSI stopping and replacing the service.
//! * The runner ([`runner`]) holds the update lock and drives the journaled transaction ([`txn`]):
//!   stop the apps, `msiexec /i`, health check (service running on the new build, pipe answers,
//!   version and keys match, apps back), commit — or undo by reinstalling the previous verified
//!   package, with recovery after a crash at any step.
//!
//! Nothing user-writable is executed as SYSTEM: the runner is copied from the service's own
//! admin-only image, `msiexec` is `%SystemRoot%\System32\msiexec.exe`, and the package it installs
//! is the service's own verified copy. The user can only trigger an install of a validly signed newer
//! build, or a rollback to a kept verified one.

pub mod activity;
pub mod fsutil;
pub mod layout;
pub mod policy;
pub mod proto;
pub mod sim;
pub mod store;
pub mod txn;
pub mod version;

pub mod client;
pub mod fetch;

#[cfg(windows)]
pub mod acl;
#[cfg(windows)]
pub mod apps;
#[cfg(windows)]
pub mod effects;
#[cfg(windows)]
pub mod entry;
#[cfg(windows)]
pub mod runner;
#[cfg(windows)]
pub mod service;

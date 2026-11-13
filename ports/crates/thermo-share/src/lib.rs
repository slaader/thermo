//! thermo-share — Thermo's TLS 1.3 share server and client (port 49286), wire-compatible with the
//! Mac app (`Sources/ThermoApp/Sharing.swift`, `AccountLogin.swift`).
//!
//! * [`server::ShareServer`]: accounts + tokens, live snapshots (cadence 250 ms / 30 s / pull-only),
//!   per-core history, the Home Hub pull API (`samples`, `minutes`, `disks`), remote `update` and
//!   remote `signal` (quit one process, since Mac 0.17).
//!   Data comes from a [`ShareSource`]; snapshots are pushed with [`server::ShareServer::publish`].
//! * [`client`]: `fetch_pin` → confirm → `login` (password only to a confirmed certificate), then a
//!   token connection ([`client::RemoteConnection`]) or a reconnecting [`client::RemotePeer`].
//! * Identity: self-signed P-256, CN "Thermo Local Host", `identity-v4/{key.pem,cert.der}`; pin =
//!   lowercase hex SHA-256 of the certificate DER ([`identity`], [`tls`]).

pub mod address;
pub mod client;
pub mod identity;
pub mod server;
pub mod tls;

use thermo_wire::{
    CoreHistory, DisksReply, MinutesReply, OwnerIdentity, ReadingCursor, SamplesReply, SignalReply,
    SignalRequest, UpdateReply,
};

/// What a share server serves. Every method is called on tokio's blocking pool, so it may block
/// (read files, ask the collector service, run a feed check).
pub trait ShareSource: Send + Sync + 'static {
    /// `history` request for one core; None = no reply (as when the Mac has no history handler).
    fn history(&self, _core: usize) -> Option<CoreHistory> {
        None
    }
    /// Whether `samples` / `minutes` / `disks` are served. false = such a request is invalid and
    /// closes the connection (a Mac without the pull API).
    fn supports_pull(&self) -> bool {
        false
    }
    /// 1 s readings after `after` (at most `max` ≤ 600). None closes the connection.
    fn samples(&self, _after: Option<&ReadingCursor>, _max: usize) -> Option<SamplesReply> {
        None
    }
    /// Minute rows after Unix time `after` (at most `max` ≤ 720).
    fn minutes(&self, _after: Option<f64>, _max: usize) -> Option<MinutesReply> {
        None
    }
    fn disks(&self) -> Option<DisksReply> {
        None
    }
    /// Run this host's own update now (its own feed, keys and rules) and say what happened.
    /// None = not supported here (the peer gets a `busy` reply).
    fn update(&self) -> Option<UpdateReply> {
        None
    }
    /// "signal" from another computer (since Mac 0.17): quit or force quit one process here, if this
    /// host allows it (`thermo_core::process_control::decide`). The request is already validated.
    /// None = not supported here: the peer still gets an answer, `failed` with
    /// [`server::NO_SIGNAL_HANDLER`] (the connection stays up). Clients ask only hosts whose platform
    /// and build have the handler (`thermo_core::process_control::supported`), never Linux.
    fn signal(&self, _request: &SignalRequest) -> Option<SignalReply> {
        None
    }
    /// Union of the processes authenticated viewers selected (for focus / memory rows).
    fn selection_changed(&self, _owners: Vec<OwnerIdentity>) {}
    /// true while an authenticated viewer subscribes at 250 ms (run the scheduler trace).
    fn demand_changed(&self, _live: bool) {}
}

pub use client::{
    fetch_pin, login, revoke_invite, ClientError, LoginError, PeerEvent, PeerEvents, PeerRequester,
    RemoteConnection, RemoteEvent, RemotePeer,
};
pub use server::{PreparedServer, ServerOptions, ShareServer};

//! Peer connectivity for SWARM devices.
//!
//! Implemented (Phase 2):
//! - [`identity`] — self-signed device certificate (rcgen), persisted,
//!   SHA-256 fingerprint as peer identity.
//! - [`pin`] — rustls verifiers for fingerprint pinning: one expected pin on
//!   the dialing side, a live allowed-set (swarm roster) on the accepting
//!   side. No CA, no hostname.
//! - [`endpoint`] — quinn QUIC endpoints wired to those verifiers + the
//!   one-request-per-bidi-stream peer framing from `swarm-core::peer`.
//! - [`local_addr`] — LAN-facing address self-detection (zero-packet UDP
//!   route-table probe), for a server to self-report where it can be dialed.
//! - [`reflector`] — reflexive (NAT-mapped) address discovery client, the
//!   device half of `apps/stun-server`'s UDP reflector.
//! - [`punch`] — the simultaneous `PUNCH_MAGIC` UDP hole-punch handshake.
//! - [`port_mapping`] — opens the QUIC UDP port on the home router with PCP,
//!   NAT-PMP or UPnP, renews it and closes it again. Behind the default
//!   feature `port-mapping`.
//! - [`http_tls`] — a second, independent CA (deliberately not `identity`'s
//!   pinned QUIC leaf) that issues short-lived leaves for the plain-HTTPS
//!   media surface HTTP-only clients (Roku) use instead of QUIC. See its
//!   module doc comment.
//!
//! - [`proxy`] — the loopback HTTP↔QUIC proxy a media player reads through
//!   (the Rust port of the Fire TV client's `PeerLoopbackProxy.kt`).
//!
//! The flow that ties `punch`, `reflector` and `local_addr` to the signaling
//! session lives one layer up, in `swarm-connect`. See `docs/reference/` for
//! background on the original protocol this one is modeled on.

pub mod endpoint;
pub mod http_tls;
pub mod identity;
pub mod local_addr;
pub mod pin;
#[cfg(feature = "port-mapping")]
pub mod port_mapping;
pub mod proxy;
pub mod punch;
pub mod reflector;

pub use swarm_core as core;

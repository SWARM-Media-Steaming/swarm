//! Device-side STUN client.
//!
//! - [`client`] — REST calls: register a device with a join code, join
//!   additional swarms, fetch a swarm's device roster.
//! - [`signaling`] — the persistent WSS session (presence + hole-punch
//!   signal exchange); see [`signaling::SignalingClient`].
//! - [`token_store`] — encrypted-at-rest access-token storage (OS keychain,
//!   with a permission-restricted file fallback).
//! - [`machine_id`] — stable per-install identity submitted at registration.
//!
//! The first and third sit behind the default features `rest` and
//! `token-store`, so a client that needs only signaling does not carry them.
//! Hole punching on top of `signaling` is in `swarm-connect`.

#[cfg(feature = "rest")]
pub mod client;
pub mod machine_id;
pub mod signaling;
#[cfg(feature = "token-store")]
pub mod token_store;

#[cfg(feature = "rest")]
pub use client::{StunClient, StunClientError};
/// Device-side 256-bit opaque value for managed swarm IDs and owner claims.
pub fn random_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
pub use signaling::{KeepAlive, SignalingClient, SignalingError};
#[cfg(feature = "token-store")]
pub use token_store::{TokenStore, TokenStoreError};

pub use swarm_core as core;

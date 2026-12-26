//! SWARM's connection code for the iPhone and iPad app.
//!
//! [`ffi`] is the interface an app uses: a few C functions that take and
//! return JSON. Everything behind it is ordinary Rust, and [`client::Client`]
//! is where to start reading. See this crate's README for the interface and
//! `docs/PROTOCOL.md` for the protocol.
//!
//! Nothing in this crate logs. What it reports, it reports to the app, in
//! fixed text that cannot carry a token, a key, the proxy secret or an IP
//! address (see [`error::Failure`]).

pub mod client;
pub mod error;
pub mod ffi;
pub mod network;
mod pairing;
pub mod signaling;

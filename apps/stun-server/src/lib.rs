//! SWARM STUN server library — exposed so integration tests can compose the
//! router in-process. The binary entrypoint is `main.rs`.

pub mod accounts;
pub mod authn;
pub mod config;
pub mod crypto;
pub mod db;
pub mod email;
pub mod error;
pub mod hub;
pub mod logging;
pub mod passkeys;
pub mod postgres;
pub mod reflector;
pub mod routes;
pub mod security;
pub mod state;

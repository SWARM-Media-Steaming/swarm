//! What the service may write to its log.

use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::EnvFilter;

/// Crates that handle passkey ceremonies. They print challenges and credential
/// data at some levels, and an error for every synced passkey.
const PASSKEY_LIBRARIES: &[&str] = &["webauthn_", "crypto_glue"];

/// The service's log. `filter` is the operator's choice (`RUST_LOG`); nothing
/// in it can turn the passkey libraries on. They are a separate filter because
/// in an `EnvFilter` a more specific directive, such as
/// `webauthn_rs_core=debug`, would win over switching them off. The passkey
/// routes log refusals themselves.
pub fn subscriber<W>(filter: EnvFilter, ansi: bool, writer: W) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|metadata| {
            !PASSKEY_LIBRARIES
                .iter()
                .any(|library| metadata.target().starts_with(library))
        }))
        .with(tracing_subscriber::fmt::layer().with_ansi(ansi).with_writer(writer))
}

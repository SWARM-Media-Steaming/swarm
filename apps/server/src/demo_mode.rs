//! Hidden "demo mode" for the public SWARM demo server.
//!
//! One hosted install serves many strangers at once, so in demo mode TVs can
//! browse and play only: anything that would change the shared library is
//! refused (see `swarm_media::serve::MediaService::set_demo_mode`), the
//! roster syncs faster so a newly joined TV connects within seconds, and the
//! background queues that compete with streaming (Whisper subtitles, credits
//! detection, AI tools, metadata scraping, FFmpeg transcoding) never start. The library scan
//! stays on so new demo content still appears.
//!
//! It is switched on by `SWARM_DEMO_MODE=1` in the environment (the hosted
//! server's systemd unit) or by `"demo_mode": true` in the settings file, and
//! is never shown as a setting in the normal UI.

use std::time::Duration;

/// Environment variable that turns demo mode on.
pub const ENV_VAR: &str = "SWARM_DEMO_MODE";

/// Roster sync period in demo mode (normal servers use 30 s).
pub const ROSTER_SYNC_INTERVAL: Duration = Duration::from_secs(5);

/// Why a background job refuses to start on a demo server.
pub const BACKGROUND_JOBS_OFF: &str = "Demo mode: background jobs are off on this server.";

/// Environment variable holding the public `https://` address of the demo
/// server, set when a TLS front end serves it (see the droplet setup).
pub const PUBLIC_URL_ENV_VAR: &str = "SWARM_DEMO_PUBLIC_URL";

/// Where that front end forwards to. Loopback only.
pub const HTTPS_BACKEND_ADDR: &str = "127.0.0.1:8548";

/// Roster metadata key that tells a Roku where the demo server's HTTPS is.
pub const HTTP_URL_METADATA: &str = "http_url";

/// `value` as a bare `https://host[:port]` origin, or `None` for anything else.
pub fn https_origin(value: &str) -> Option<String> {
    let value = value.trim().trim_end_matches('/');
    let authority = value.strip_prefix("https://")?;
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host_ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let port_ok = port.is_none_or(|port| port.parse::<u16>().is_ok());
    (host_ok && port_ok).then(|| value.to_string())
}

/// True for `1`, `true`, `yes` or `on` (any case, surrounding space ignored).
pub fn parse_flag(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Whether the process environment asks for demo mode.
pub fn env_enabled() -> bool {
    std::env::var(ENV_VAR).is_ok_and(|value| parse_flag(&value))
}

#[cfg(test)]
mod tests {
    use super::{https_origin, parse_flag};

    #[test]
    fn flag_accepts_only_explicit_truthy_values() {
        for (value, expected) in [
            ("1", true),
            ("true", true),
            (" TRUE ", true),
            ("yes", true),
            ("on", true),
            ("", false),
            ("0", false),
            ("false", false),
            ("off", false),
            ("2", false),
        ] {
            assert_eq!(parse_flag(value), expected, "value {value:?}");
        }
    }

    #[test]
    fn only_a_bare_https_origin_is_published() {
        for (value, expected) in [
            ("https://demo.swarm-media.tv", Some("https://demo.swarm-media.tv")),
            (" https://demo.example:8443/ ", Some("https://demo.example:8443")),
            ("http://demo.example", None),
            ("https://", None),
            ("https://demo.example/pair", None),
            ("https://user@demo.example", None),
            ("https://demo.example:99999", None),
            ("demo.example", None),
        ] {
            assert_eq!(https_origin(value).as_deref(), expected, "value {value:?}");
        }
    }
}

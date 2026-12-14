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
    use super::parse_flag;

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
}

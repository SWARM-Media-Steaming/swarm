//! Environment-driven configuration. Every knob has a sane default so
//! `cargo run` works with zero setup; deployment overrides via env.

use std::net::SocketAddr;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub http_bind: SocketAddr,
    /// Public UDP ports advertised to clients.
    pub reflector_ports: Vec<u16>,
    /// External base URL, used in verification/reset links.
    pub public_url: String,
    /// Session lifetime; sliding — extended on use.
    pub session_ttl_secs: i64,
    /// Device access tokens don't expire on a timer; this is the join-code TTL.
    pub join_code_ttl_secs: i64,
    /// TV activation codes are intentionally much shorter-lived than device
    /// credentials and are single-use.
    pub activation_ttl_secs: i64,
    /// A managed media server renews this lease whenever it provisions or
    /// authenticates an approval. It is an abuse/garbage-collection bound,
    /// not a client-membership expiry.
    pub managed_swarm_lease_secs: i64,
    pub managed_swarm_max_clients: i64,
    /// The public demo swarm (`SWARM_DEMO_SWARM_ID`, `SWARM_DEMO_MAX_MEMBERS`).
    pub demo: DemoConfig,
    /// Email delivery is disabled when no SMTP transport is configured.
    pub smtp: Option<SmtpConfig>,
    /// Accounts with these (lowercased) emails are always administrators,
    /// once the email is verified. `SWARM_ADMIN_EMAILS` (comma separated)
    /// replaces the default list.
    pub admin_emails: Vec<String>,
    /// 32-byte key that encrypts sign-in provider secrets at rest
    /// (`SWARM_SECRET_KEY`, 64 hex chars). `None` disables saving provider
    /// secrets; already-saved providers stay unusable until it is set.
    pub secret_key: Option<[u8; 32]>,
}

pub const DEFAULT_DEMO_MAX_MEMBERS: i64 = 500;

/// Public demo swarm settings. Demo is off unless a swarm id is configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoConfig {
    /// Id of the (media-server-owned) swarm TVs may join without pairing.
    pub swarm_id: Option<String>,
    /// Most demo memberships the swarm holds at once.
    pub max_members: i64,
}

impl Default for DemoConfig {
    fn default() -> Self {
        Self {
            swarm_id: None,
            max_members: DEFAULT_DEMO_MAX_MEMBERS,
        }
    }
}

impl DemoConfig {
    /// An unset, empty or whitespace-only id leaves the demo off. An unusable
    /// member cap falls back to the default rather than silently turning the
    /// demo into an unlimited one.
    pub fn parse(swarm_id: Option<&str>, max_members: Option<&str>) -> Self {
        let swarm_id = swarm_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let max_members = match max_members.map(str::trim).filter(|raw| !raw.is_empty()) {
            None => DEFAULT_DEMO_MAX_MEMBERS,
            Some(raw) => match raw.parse::<i64>() {
                Ok(value) if value >= 0 => value,
                _ => {
                    tracing::error!(
                        "SWARM_DEMO_MAX_MEMBERS must be a whole number of 0 or more; using the default"
                    );
                    DEFAULT_DEMO_MAX_MEMBERS
                }
            },
        };
        Self {
            swarm_id,
            max_members,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(
            std::env::var("SWARM_DEMO_SWARM_ID").ok().as_deref(),
            std::env::var("SWARM_DEMO_MAX_MEMBERS").ok().as_deref(),
        )
    }
}

/// Passkey (WebAuthn) relying party: the domain passkeys are bound to and the
/// one origin they are accepted from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasskeyConfig {
    /// `SWARM_PASSKEY_RP_ID`, or the host of the public URL. Changing it later
    /// makes every existing passkey unusable.
    pub rp_id: String,
    /// The public URL's origin. Other subdomains of the RP ID are not accepted.
    pub origin: url::Url,
}

impl PasskeyConfig {
    /// `None` when passkeys cannot work with these settings, which turns the
    /// feature off instead of stopping the service. Browsers only offer
    /// passkeys on HTTPS (or `http://localhost`), never for an IP address,
    /// and only for an RP ID that is the page's host or a parent domain of it.
    pub fn resolve(public_url: &str, rp_id: Option<&str>) -> Option<Self> {
        let url = url::Url::parse(public_url.trim()).ok()?;
        // `domain()` is `None` for an IP address.
        let host = url.domain()?.trim_end_matches('.').to_ascii_lowercase();
        let secure = url.scheme() == "https" || (url.scheme() == "http" && host == "localhost");
        if !secure {
            return None;
        }
        let rp_id = match rp_id.map(str::trim).filter(|raw| !raw.is_empty()) {
            Some(raw) => raw.to_ascii_lowercase(),
            None => host.clone(),
        };
        let well_formed = rp_id.len() <= 253
            && rp_id.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        // An all-numeric last label is an IP address, not a domain; a bare
        // label other than localhost is a whole top-level domain.
        let is_domain = rp_id == "localhost"
            || (rp_id.contains('.')
                && rp_id
                    .rsplit('.')
                    .next()
                    .is_some_and(|tld| !tld.bytes().all(|b| b.is_ascii_digit())));
        let covers_host = host == rp_id || host.ends_with(&format!(".{rp_id}"));
        if !(well_formed && is_domain && covers_host) {
            return None;
        }
        let origin = url::Url::parse(&url.origin().ascii_serialization()).ok()?;
        Some(Self { rp_id, origin })
    }

    pub fn from_env(public_url: &str) -> Option<Self> {
        let rp_id = std::env::var("SWARM_PASSKEY_RP_ID").ok();
        let config = Self::resolve(public_url, rp_id.as_deref());
        if config.is_none() {
            tracing::warn!(
                "passkeys are off: SWARM_PUBLIC_URL must be HTTPS (or http://localhost) on a domain name, \
                 and SWARM_PASSKEY_RP_ID must be that host or a parent domain of it"
            );
        }
        config
    }
}

pub const DEFAULT_ADMIN_EMAILS: &[&str] = &["mr_jerrodh@hotmail.com"];

pub fn parse_admin_emails(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|email| email.trim().to_lowercase())
        .filter(|email| !email.is_empty())
        .collect()
}

pub fn parse_secret_key(raw: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(raw.trim()).ok()?;
    bytes.try_into().ok()
}

#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// Implicit TLS from connect (port 465-style) vs. STARTTLS (587-style).
    pub implicit_tls: bool,
    pub from_email: String,
    pub from_name: String,
}

impl Config {
    pub fn from_env() -> Self {
        let reflector_ports = std::env::var("SWARM_PUBLIC_REFLECTOR_PORTS")
            .map(|ports| parse_ports(&ports))
            .unwrap_or_else(|_| Self::reflector_bind_ports_from_env());
        Self {
            database_url: std::env::var("SWARM_DATABASE_URL")
                .expect("SWARM_DATABASE_URL must be set to the Postgres connection URL"),
            http_bind: std::env::var("SWARM_HTTP_BIND")
                .unwrap_or_else(|_| "127.0.0.1:8080".into())
                .parse()
                .expect("SWARM_HTTP_BIND must be host:port"),
            reflector_ports,
            public_url: std::env::var("SWARM_PUBLIC_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8080".into()),
            session_ttl_secs: 30 * 24 * 3600,
            join_code_ttl_secs: 15 * 60,
            activation_ttl_secs: 10 * 60,
            managed_swarm_lease_secs: 30 * 24 * 3600,
            managed_swarm_max_clients: 20,
            demo: DemoConfig::from_env(),
            smtp: SmtpConfig::from_env(),
            admin_emails: std::env::var("SWARM_ADMIN_EMAILS")
                .map(|raw| parse_admin_emails(&raw))
                .unwrap_or_else(|_| DEFAULT_ADMIN_EMAILS.iter().map(|e| e.to_string()).collect()),
            secret_key: std::env::var("SWARM_SECRET_KEY").ok().and_then(|raw| {
                let key = parse_secret_key(&raw);
                if key.is_none() {
                    tracing::error!("SWARM_SECRET_KEY must be 64 hex characters; provider secrets disabled");
                }
                key
            }),
        }
    }

    /// UDP listeners inside the process. A deployment may forward different public ports.
    pub fn reflector_bind_ports_from_env() -> Vec<u16> {
        parse_ports(&std::env::var("SWARM_REFLECTOR_PORTS").unwrap_or_else(|_| "9443,3478".into()))
    }
}

fn parse_ports(ports: &str) -> Vec<u16> {
    ports
        .split(',')
        .filter_map(|p| p.trim().parse().ok())
        .collect()
}

impl SmtpConfig {
    /// `None` unless `SWARM_SMTP_HOST` is set — that one var gates whether
    /// email is configured at all, matching `reflector_ports` being
    /// empty-to-disable: don't require SMTP just to run tests or `cargo run`.
    fn from_env() -> Option<Self> {
        let host = std::env::var("SWARM_SMTP_HOST").ok()?;
        Some(Self {
            host,
            port: std::env::var("SWARM_SMTP_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(465),
            username: std::env::var("SWARM_SMTP_USERNAME").unwrap_or_default(),
            password: std::env::var("SWARM_SMTP_PASSWORD").unwrap_or_default(),
            implicit_tls: std::env::var("SWARM_SMTP_STARTTLS")
                .map(|v| v != "true")
                .unwrap_or(true),
            from_email: std::env::var("SWARM_EMAIL_FROM")
                .expect("SWARM_EMAIL_FROM is required when SWARM_SMTP_HOST is set"),
            from_name: std::env::var("SWARM_EMAIL_FROM_DISPLAY_NAME")
                .unwrap_or_else(|_| "SWARM".into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_is_off_without_a_swarm_id() {
        for raw in [None, Some(""), Some("   ")] {
            let demo = DemoConfig::parse(raw, None);
            assert_eq!(demo.swarm_id, None);
            assert_eq!(demo.max_members, 500);
        }
    }

    #[test]
    fn passkey_relying_party_is_resolved_or_turned_off() {
        let rp = |url, id| PasskeyConfig::resolve(url, id).map(|c| (c.rp_id, c.origin.to_string()));
        let on = |id: &str, origin: &str| Some((id.to_string(), origin.to_string()));
        for (label, url, id, expected) in [
            ("defaults to the host", "https://stun.swarm-media.tv", None, on("stun.swarm-media.tv", "https://stun.swarm-media.tv/")),
            ("parent domain", "https://stun.swarm-media.tv/", Some(" Swarm-Media.tv "), on("swarm-media.tv", "https://stun.swarm-media.tv/")),
            ("empty falls back", "https://stun.swarm-media.tv", Some(""), on("stun.swarm-media.tv", "https://stun.swarm-media.tv/")),
            ("localhost over http", "http://localhost:8080", None, on("localhost", "http://localhost:8080/")),
            ("IP address", "http://127.0.0.1:8080", None, None),
            ("IP address over https", "https://203.0.113.7", None, None),
            ("plain http", "http://stun.swarm-media.tv", None, None),
            ("unrelated domain", "https://stun.swarm-media.tv", Some("example.com"), None),
            ("look-alike suffix", "https://stun.swarm-media.tv", Some("media.tv"), None),
            ("child of the host", "https://swarm-media.tv", Some("stun.swarm-media.tv"), None),
            ("whole top-level domain", "https://stun.swarm-media.tv", Some("tv"), None),
            ("IP as the RP ID", "http://localhost:8080", Some("127.0.0.1"), None),
            ("not a host name", "https://stun.swarm-media.tv", Some("swarm-media.tv/x"), None),
            ("not a URL", "stun.swarm-media.tv", None, None),
        ] {
            assert_eq!(rp(url, id), expected, "{label}");
        }
    }

    #[test]
    fn demo_member_cap_is_parsed_or_defaulted() {
        let demo = DemoConfig::parse(Some(" abc "), Some("12"));
        assert_eq!(demo.swarm_id.as_deref(), Some("abc"));
        assert_eq!(demo.max_members, 12);
        for bad in ["-1", "many", "1.5"] {
            assert_eq!(DemoConfig::parse(Some("abc"), Some(bad)).max_members, 500);
        }
        assert_eq!(DemoConfig::parse(Some("abc"), Some("")).max_members, 500);
        assert_eq!(DemoConfig::parse(Some("abc"), Some("0")).max_members, 0);
    }
}

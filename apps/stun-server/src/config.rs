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

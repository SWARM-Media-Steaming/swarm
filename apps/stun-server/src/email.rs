//! Outbound account email (verification, password reset) over SMTP.
//!
//! Deliberately best-effort: a send failure is logged, never surfaced to
//! the caller. The account/token already exists in the DB by the time an
//! email is sent, and `request_reset` must not leak whether an address
//! has an account — an SMTP outage failing the HTTP request would do
//! exactly that (and would make registration itself depend on a third
//! party being up, which isn't a trade this makes).

use crate::config::SmtpConfig;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

pub struct Mailer {
    inner: Option<Configured>,
}

struct Configured {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Mailer {
    pub fn from_config(smtp: Option<&SmtpConfig>) -> Self {
        let Some(smtp) = smtp else {
            return Self { inner: None };
        };
        let configured = || -> Result<Configured, Box<dyn std::error::Error>> {
            let tls_params = TlsParameters::new(smtp.host.clone())?;
            let tls = if smtp.implicit_tls {
                Tls::Wrapper(tls_params)
            } else {
                Tls::Required(tls_params)
            };
            let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&smtp.host)
                .port(smtp.port)
                .tls(tls)
                .credentials(Credentials::new(
                    smtp.username.clone(),
                    smtp.password.clone(),
                ))
                .build();
            let from = Mailbox::new(Some(smtp.from_name.clone()), smtp.from_email.parse()?);
            Ok(Configured { transport, from })
        };
        match configured() {
            Ok(c) => Self { inner: Some(c) },
            Err(_) => {
                tracing::error!("SMTP configuration is invalid");
                Self { inner: None }
            }
        }
    }

    pub async fn send_verification(&self, to_email: &str, verify_url: &str) {
        self.send(
            to_email,
            "Verify your SWARM account",
            format!(
                "Confirm your email address to finish setting up your SWARM account:\n\n{verify_url}\n\n\
                 This link expires in 24 hours. If you didn't create a SWARM account, ignore this email."
            ),
            "verification link",
        )
        .await;
    }

    pub async fn send_password_reset(&self, to_email: &str, reset_url: &str) {
        self.send(
            to_email,
            "Reset your SWARM password",
            format!(
                "Someone requested a password reset for this SWARM account:\n\n{reset_url}\n\n\
                 This link expires in 1 hour. If you didn't request this, ignore this email — \
                 your password won't change."
            ),
            "password reset link",
        )
        .await;
    }

    pub async fn device_added(
        &self,
        email: &str,
        device: &str,
        server: &str,
        time: &str,
        url: &str,
    ) {
        // Plain text only. Keep untrusted labels on one line, including bidi controls.
        let label = |s: &str| {
            s.chars()
                .filter(|c| {
                    !c.is_control()
                        && !matches!(c,
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                })
                .collect::<String>()
        };
        self.send(email, "A device was added to your SWARM server",
            format!("Device: {}\nServer: {}\nApproved: {time}\n\nReview or remove this device in your account:\n{url}",
                label(device), label(server)), "device approval").await;
    }

    async fn send(&self, to_email: &str, subject: &str, body: String, kind: &str) {
        let Some(configured) = &self.inner else {
            tracing::warn!(
                kind,
                "account message not delivered because SMTP is unavailable"
            );
            return;
        };
        let to = match to_email.parse() {
            Ok(addr) => Mailbox::new(None, addr),
            Err(_) => {
                tracing::warn!(kind, "account message has an invalid recipient");
                return;
            }
        };
        let message = match Message::builder()
            .from(configured.from.clone())
            .to(to)
            .subject(subject)
            .body(body)
        {
            Ok(m) => m,
            Err(_) => {
                tracing::warn!(kind, "could not build account message");
                return;
            }
        };
        match configured.transport.send(message).await {
            Ok(_) => tracing::info!(kind, "account message sent"),
            Err(_) => tracing::warn!(kind, "account message delivery failed"),
        }
    }
}

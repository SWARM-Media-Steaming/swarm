//! Account bookkeeping shared by password, provider, and desktop sign-in:
//! login history, the bootstrap administrator list, and request metadata.

use crate::config::Config;
use crate::db::now;
use crate::security::{generate_token, token_hash};
use axum::http::HeaderMap;
use sqlx::PgPool;
use std::net::SocketAddr;

/// Sign-in history older than this is pruned as new events arrive.
const LOGIN_EVENT_RETENTION_SECS: i64 = 180 * 24 * 3600;

pub fn is_bootstrap_admin(config: &Config, email: &str) -> bool {
    let email = email.trim().to_lowercase();
    config.admin_emails.contains(&email)
}

/// Grant administrator rights to every verified account on the bootstrap
/// list. Verification is required so nobody can claim admin by registering
/// the address first. Runs at startup and whenever an email is verified.
pub async fn sync_bootstrap_admins(db: &PgPool, config: &Config) -> sqlx::Result<()> {
    if config.admin_emails.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE users SET is_admin = TRUE WHERE is_admin = FALSE AND email = ANY($1) \
         AND email_verified_at IS NOT NULL AND is_managed = FALSE",
    )
    .bind(&config.admin_emails)
    .execute(db)
    .await?;
    Ok(())
}

/// Client address and a bounded user-agent string for the login history.
pub fn client_meta(headers: &HeaderMap, addr: &SocketAddr) -> (String, String) {
    let ua = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(300)
        .collect();
    (addr.ip().to_string(), ua)
}

/// Record one sign-in attempt for a known account. Successful attempts also
/// bump the account's login counter and last-login time.
pub async fn record_login(
    db: &PgPool,
    user_id: &str,
    method: &str,
    success: bool,
    ip: &str,
    user_agent: &str,
) -> sqlx::Result<()> {
    let ts = now();
    sqlx::query(
        "INSERT INTO login_events (user_id, at, method, success, ip, user_agent) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(user_id)
    .bind(ts)
    .bind(method)
    .bind(success)
    .bind(ip)
    .bind(user_agent)
    .execute(db)
    .await?;
    if success {
        sqlx::query("UPDATE users SET last_login_at = $1, login_count = login_count + 1 WHERE id = $2")
            .bind(ts)
            .bind(user_id)
            .execute(db)
            .await?;
    }
    sqlx::query("DELETE FROM login_events WHERE at < $1")
        .bind(ts - LOGIN_EVENT_RETENTION_SECS)
        .execute(db)
        .await?;
    Ok(())
}

/// Lock the account row for the rest of the transaction. Every removal of a
/// sign-in method takes this lock first, so two removals at once cannot both
/// conclude that the other method is still there.
pub async fn lock_sign_in_methods(
    tx: &mut sqlx::PgConnection,
    user_id: &str,
) -> sqlx::Result<()> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR UPDATE")
        .bind(user_id)
        .execute(tx)
        .await?;
    Ok(())
}

/// Whether the browser session a request came with is still signed in to the
/// account. A request that adds a way to sign in asks this again under the
/// account's lock ([`lock_sign_in_methods`]) before it writes: everyone may have
/// been signed out since the request was let in.
pub async fn still_signed_in(
    tx: &mut sqlx::PgConnection,
    user_id: &str,
    session_hash: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions WHERE token_hash = $1 AND user_id = $2 AND expires_at >= $3)",
    )
    .bind(session_hash)
    .bind(user_id)
    .bind(now())
    .fetch_one(tx)
    .await
}

/// How many ways the account can still sign in: a password, each linked
/// provider, and each passkey. An account must always keep at least one.
pub async fn sign_in_methods(tx: &mut sqlx::PgConnection, user_id: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT (CASE WHEN u.has_password THEN 1 ELSE 0 END) \
            + (SELECT COUNT(*) FROM oauth_identities oi WHERE oi.user_id = u.id) \
            + (SELECT COUNT(*) FROM passkeys pk WHERE pk.user_id = u.id) \
         FROM users u WHERE u.id = $1",
    )
    .bind(user_id)
    .fetch_one(tx)
    .await
}

/// Remove every way into an account whose email was never confirmed, for the
/// person a provider just confirmed the email for. Anyone could have
/// registered the address, so nothing set up earlier may keep working. The
/// caller holds the account's lock ([`lock_sign_in_methods`]) and links the
/// provider in the same transaction.
pub async fn remove_unconfirmed_sign_in(
    tx: &mut sqlx::PgConnection,
    user_id: &str,
) -> sqlx::Result<()> {
    // Not a password hash, so no password matches it.
    sqlx::query("UPDATE users SET password_hash = $1, has_password = FALSE WHERE id = $2")
        .bind(token_hash(&generate_token()))
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    for statement in [
        "DELETE FROM sessions WHERE user_id = $1",
        "DELETE FROM desktop_sessions WHERE user_id = $1",
        // An approval its computer has not collected yet is a session to be.
        "DELETE FROM desktop_auth_flows WHERE approved_user_id = $1",
        "DELETE FROM oauth_identities WHERE user_id = $1",
        "DELETE FROM passkeys WHERE user_id = $1",
        "DELETE FROM email_tokens WHERE user_id = $1",
    ] {
        sqlx::query(statement).bind(user_id).execute(&mut *tx).await?;
    }
    Ok(())
}

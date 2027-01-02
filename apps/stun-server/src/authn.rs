//! Request authentication helpers: cookie sessions for the browser, Bearer
//! access tokens for devices, and CSRF enforcement for mutating browser
//! routes.
//!
//! Session model (ported from Batocera.Drone `auth.py`): opaque token in an
//! HttpOnly SameSite=Strict cookie, stored hashed with a sliding 30-day
//! expiry; the expiry write is throttled to once per 6h so hot sessions don't
//! write on every request. CSRF is double-submit: a non-HttpOnly `swarm_csrf`
//! cookie whose value mutating requests must echo in the `x-swarm-csrf`
//! header (SameSite=Strict already blocks cross-origin sends; the header
//! check backstops it).

use crate::db::now;
use crate::error::AppError;
use crate::security::token_hash;
use crate::state::SharedState;
use axum::http::HeaderMap;
use axum_extra::extract::cookie::CookieJar;

pub const SESSION_COOKIE: &str = "swarm_session";
pub const CSRF_COOKIE: &str = "swarm_csrf";
pub const CSRF_HEADER: &str = "x-swarm-csrf";
const TOUCH_THROTTLE_SECS: i64 = 6 * 3600;

pub struct SessionUser {
    pub user_id: String,
    pub email: String,
    pub is_admin: bool,
}

/// Resolve the session cookie to a user, sliding the expiry forward
/// (throttled). Returns None for missing/expired/unknown sessions.
pub async fn session_user(
    state: &SharedState,
    jar: &CookieJar,
) -> Result<Option<SessionUser>, AppError> {
    let Some(cookie) = jar.get(SESSION_COOKIE) else {
        return Ok(None);
    };
    let hash = token_hash(cookie.value());
    let ts = now();
    let row: Option<(String, String, i64, i64, bool, Option<i64>)> = sqlx::query_as(
        "SELECT u.id, u.email, s.expires_at, s.last_seen_at, u.is_admin, u.disabled_at FROM sessions s \
         JOIN users u ON u.id = s.user_id WHERE s.token_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(&state.db)
    .await?;
    let Some((user_id, email, expires_at, last_seen_at, is_admin, disabled_at)) = row else {
        return Ok(None);
    };
    if expires_at < ts || disabled_at.is_some() {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(&hash)
            .execute(&state.db)
            .await?;
        return Ok(None);
    }
    if ts - last_seen_at > TOUCH_THROTTLE_SECS {
        sqlx::query("UPDATE sessions SET last_seen_at = $1, expires_at = $2 WHERE token_hash = $3")
            .bind(ts)
            .bind(ts + state.config.session_ttl_secs)
            .bind(&hash)
            .execute(&state.db)
            .await?;
    }
    Ok(Some(SessionUser {
        user_id,
        email,
        is_admin,
    }))
}

pub async fn require_session(
    state: &SharedState,
    jar: &CookieJar,
) -> Result<SessionUser, AppError> {
    session_user(state, jar)
        .await?
        .ok_or_else(|| AppError::unauthorized("login required"))
}

/// A fresh sign-in for a sensitive action must be for this account.
pub async fn check_reauthentication(state: &SharedState, jar: &CookieJar, headers: &HeaderMap, account: &str) -> Result<(), AppError> {
    if headers.contains_key("x-swarm-reauthenticate") {
        require_csrf(jar, headers)?;
        if require_session(state, jar).await?.user_id != account {
            return Err(AppError::forbidden("Use a sign-in linked to this account."));
        }
    }
    Ok(())
}

/// A signed-in administrator, or 403. Callers of mutating routes still run
/// [`require_csrf`] first.
pub async fn require_admin(
    state: &SharedState,
    jar: &CookieJar,
) -> Result<SessionUser, AppError> {
    let user = require_session(state, jar).await?;
    if !user.is_admin {
        return Err(AppError::forbidden("administrator access required"));
    }
    Ok(user)
}

/// Double-submit CSRF check for mutating session-authenticated routes.
/// Device Bearer routes are exempt (no ambient cookie credential to ride).
pub fn require_csrf(jar: &CookieJar, headers: &HeaderMap) -> Result<(), AppError> {
    let cookie = jar.get(CSRF_COOKIE).map(|c| c.value().to_string());
    let header = headers
        .get(CSRF_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    match (cookie, header) {
        (Some(c), Some(h)) if !c.is_empty() && c == h => Ok(()),
        _ => Err(AppError::forbidden("missing or mismatched CSRF token")),
    }
}

#[derive(sqlx::FromRow)]
pub struct DeviceAuth {
    pub device_id: String,
    pub device_type: String,
    /// The device joined through the public demo. Its token is good for the
    /// demo swarm only, so a route that would add a device to another swarm
    /// must refuse it.
    pub is_demo: bool,
}

/// Resolve `Authorization: Bearer <access_token>` to a non-revoked device,
/// updating its last-seen timestamp.
pub async fn require_device(
    state: &SharedState,
    headers: &HeaderMap,
) -> Result<DeviceAuth, AppError> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::unauthorized("bearer token required"))?;
    authenticate_device(state, token, None).await
}

/// Bearer requests and signaling use the same device identity. A demo token
/// stops working when the membership goes away or the configured demo changes.
pub(crate) async fn authenticate_device(
    state: &SharedState,
    token: &str,
    claimed_id: Option<&str>,
) -> Result<DeviceAuth, AppError> {
    sqlx::query_as(
        "UPDATE devices d SET last_seen_at = $1
         WHERE d.access_token_hash = $2 AND d.revoked_at IS NULL
           AND ($3::text IS NULL OR d.id = $3)
           AND (NOT d.is_demo OR EXISTS (
               SELECT 1 FROM swarm_devices sd JOIN managed_swarm_owners m ON m.swarm_id = sd.swarm_id
               WHERE sd.device_id = d.id AND sd.is_demo AND sd.swarm_id = $4
           ))
         RETURNING d.id AS device_id, d.device_type, d.is_demo",
    )
    .bind(now())
    .bind(token_hash(token))
    .bind(claimed_id)
    .bind(&state.config.demo.swarm_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::unauthorized("unknown access token"))
}

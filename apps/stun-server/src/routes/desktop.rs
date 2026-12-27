//! Desktop media server sign-in.
//!
//! 1. The app calls `start` with a PKCE-style challenge and opens the
//!    returned `verification_url` (`/#desktop=<flow_id>`) in the browser.
//! 2. The person signs in (password or provider) and approves the request
//!    on that page, after matching the short code the app shows.
//! 3. The app polls `token` with its verifier and receives a long-lived
//!    desktop token, which it checks with `whoami` on every launch.
//!
//! Tokens are stored hashed. Disabling or deleting the account, or signing
//! the computer out from the account page, makes `whoami` fail, and the app
//! then blocks until the person signs in again.

use crate::accounts::{client_meta, lock_sign_in_methods, record_login};
use crate::authn::{require_csrf, require_session, SESSION_COOKIE};
use crate::db::{now, rfc3339};
use crate::error::{ApiResult, AppError};
use crate::routes::auth::StatusResponse;
use crate::security::{generate_token, new_id, token_hash};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use axum_extra::extract::cookie::CookieJar;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use swarm_core::rest::{
    DesktopAccount, DesktopAuthStartRequest, DesktopAuthStartResponse, DesktopAuthStatus,
    DesktopAuthTokenRequest, DesktopAuthTokenResponse, MoveProofRequest, MoveProofResponse,
    MoveProofStatus, MoveRole,
};
use utoipa::ToSchema;

/// A desktop sign-in flow row as the token endpoint reads it.
type FlowRow = (String, Option<String>, i64, String, String, String, String);

const FLOW_TTL_SECS: i64 = 600;
const MOVE_PROOF_TTL_SECS: i64 = 600;
/// Live move checks one account may hold, so a signed-in client cannot fill
/// the table.
const MOVE_PROOFS_PER_ACCOUNT: i64 = 32;

fn bounded(value: &str, max: usize, field: &'static str) -> ApiResult<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > max {
        return Err(AppError::bad_request(
            "invalid_field",
            format!("{field} must be 1-{max} characters"),
        ));
    }
    Ok(value.to_string())
}

/// 8 characters from an unambiguous alphabet, shown as `ABCD-EFGH`.
fn user_code() -> String {
    const ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ23456789";
    let mut rng = OsRng;
    let raw: String = (0..8)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect();
    format!("{}-{}", &raw[..4], &raw[4..])
}

#[utoipa::path(post, path = "/api/v1/desktop-auth/start", request_body = DesktopAuthStartRequest,
    responses((status = 201, body = DesktopAuthStartResponse)), tag = "desktop sign-in")]
pub async fn start(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<DesktopAuthStartRequest>,
) -> ApiResult<(StatusCode, Json<DesktopAuthStartResponse>)> {
    if !state.desktop_auth_allocations.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let device_name = bounded(&req.device_name, 64, "device_name")?;
    let machine_id = bounded(&req.machine_id, 128, "machine_id")?;
    let platform = bounded(&req.platform, 64, "platform")?;
    let app_version = bounded(&req.app_version, 64, "app_version")?;
    if req.code_challenge.len() != 43
        || !req
            .code_challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AppError::bad_request(
            "invalid_challenge",
            "code_challenge must be base64url SHA-256",
        ));
    }
    let ts = now();
    sqlx::query("DELETE FROM desktop_auth_flows WHERE expires_at < $1")
        .bind(ts)
        .execute(&state.db)
        .await?;
    let flow_id = new_id();
    let code = user_code();
    sqlx::query(
        "INSERT INTO desktop_auth_flows (id, challenge, user_code, device_name, machine_id, platform, app_version, expires_at, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&flow_id)
    .bind(&req.code_challenge)
    .bind(&code)
    .bind(&device_name)
    .bind(&machine_id)
    .bind(&platform)
    .bind(&app_version)
    .bind(ts + FLOW_TTL_SECS)
    .bind(ts)
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(DesktopAuthStartResponse {
            verification_url: format!(
                "{}/#desktop={flow_id}",
                state.config.public_url.trim_end_matches('/')
            ),
            flow_id,
            user_code: code,
            expires_in_seconds: FLOW_TTL_SECS as u64,
            poll_interval_seconds: 2,
        }),
    ))
}

#[derive(Serialize, ToSchema)]
pub struct DesktopFlowPreview {
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub user_code: String,
    pub expires_at: String,
    pub approved: bool,
}

/// `GET /api/v1/desktop-auth/{flow_id}` — what the approval page shows.
pub async fn preview(
    State(state): State<SharedState>,
    jar: CookieJar,
    Path(flow_id): Path<String>,
) -> ApiResult<Json<DesktopFlowPreview>> {
    require_session(&state, &jar).await?;
    let row: Option<(String, String, String, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT device_name, platform, app_version, user_code, expires_at, approved_user_id \
         FROM desktop_auth_flows WHERE id = $1",
    )
    .bind(&flow_id)
    .fetch_optional(&state.db)
    .await?;
    match row {
        Some((device_name, platform, app_version, user_code, expires_at, approved))
            if expires_at >= now() =>
        {
            Ok(Json(DesktopFlowPreview {
                device_name,
                platform,
                app_version,
                user_code,
                expires_at: rfc3339(expires_at),
                approved: approved.is_some(),
            }))
        }
        _ => Err(AppError::not_found(
            "this sign-in request has expired; start again from the SWARM app",
        )),
    }
}

/// `POST /api/v1/desktop-auth/{flow_id}/approve`
pub async fn approve(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(flow_id): Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let session = jar.get(SESSION_COOKIE).map(|cookie| token_hash(cookie.value()));
    // Under the account's lock the session must still be there, so signing
    // everyone out of the account cannot miss an approval made meanwhile.
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user.user_id).await?;
    let updated = sqlx::query(
        "UPDATE desktop_auth_flows SET approved_user_id = $1 \
         WHERE id = $2 AND expires_at >= $3 AND approved_user_id IS NULL \
           AND EXISTS (SELECT 1 FROM sessions WHERE token_hash = $4 AND user_id = $1)",
    )
    .bind(&user.user_id)
    .bind(&flow_id)
    .bind(now())
    .bind(session)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::not_found(
            "this sign-in request has expired or was already approved",
        ));
    }
    let (ip, ua) = client_meta(&headers, &addr);
    record_login(&state.db, &user.user_id, "desktop", true, &ip, &ua).await?;
    Ok(Json(StatusResponse {
        status: "ok".into(),
    }))
}

#[utoipa::path(post, path = "/api/v1/desktop-auth/token", request_body = DesktopAuthTokenRequest,
    responses((status = 200, body = DesktopAuthTokenResponse)), tag = "desktop sign-in")]
pub async fn token(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<DesktopAuthTokenRequest>,
) -> ApiResult<Json<DesktopAuthTokenResponse>> {
    if state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let row: Option<FlowRow> = sqlx::query_as(
        "SELECT challenge, approved_user_id, expires_at, device_name, machine_id, platform, app_version \
         FROM desktop_auth_flows WHERE id = $1",
    )
    .bind(&req.flow_id)
    .fetch_optional(&state.db)
    .await?;
    let expired = || {
        Json(DesktopAuthTokenResponse {
            status: DesktopAuthStatus::Expired,
            token: None,
            account: None,
        })
    };
    let Some((challenge, approved, expires_at, device_name, machine_id, platform, app_version)) = row
    else {
        return Ok(expired());
    };
    let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(req.code_verifier.as_bytes()));
    if computed != challenge {
        state.blocker.record_failure(addr.ip());
        return Err(AppError::forbidden("code verifier does not match"));
    }
    if expires_at < now() {
        return Ok(expired());
    }
    let Some(user_id) = approved else {
        return Ok(Json(DesktopAuthTokenResponse {
            status: DesktopAuthStatus::Pending,
            token: None,
            account: None,
        }));
    };
    // Single use: the delete is the claim. Claiming and signing in happen
    // together under the account's lock, so signing everyone out of the
    // account removes either the approval or the session it became.
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user_id).await?;
    let claimed = sqlx::query("DELETE FROM desktop_auth_flows WHERE id = $1 AND approved_user_id = $2")
        .bind(&req.flow_id)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    if claimed.rows_affected() == 0 {
        return Ok(expired());
    }
    let desktop_token = generate_token();
    let ts = now();
    // One session per computer and account: signing in again replaces it.
    sqlx::query("DELETE FROM desktop_sessions WHERE user_id = $1 AND machine_id = $2")
        .bind(&user_id)
        .bind(&machine_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO desktop_sessions (token_hash, id, user_id, device_name, machine_id, platform, app_version, created_at, last_verified_at, last_ip) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9)",
    )
    .bind(token_hash(&desktop_token))
    .bind(new_id())
    .bind(&user_id)
    .bind(&device_name)
    .bind(&machine_id)
    .bind(&platform)
    .bind(&app_version)
    .bind(ts)
    .bind(addr.ip().to_string())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let (email, is_admin): (String, bool) =
        sqlx::query_as("SELECT email, is_admin FROM users WHERE id = $1")
            .bind(&user_id)
            .fetch_one(&state.db)
            .await?;
    Ok(Json(DesktopAuthTokenResponse {
        status: DesktopAuthStatus::Approved,
        token: Some(desktop_token),
        account: Some(DesktopAccount { email, is_admin }),
    }))
}

pub struct DesktopUser {
    pub user_id: String,
    pub email: String,
    pub is_admin: bool,
}

/// Resolve a desktop token to an enabled account.
pub async fn resolve_desktop_token(state: &SharedState, token: &str) -> ApiResult<DesktopUser> {
    let row: Option<(String, String, bool, Option<i64>)> = sqlx::query_as(
        "SELECT u.id, u.email, u.is_admin, u.disabled_at FROM desktop_sessions d \
         JOIN users u ON u.id = d.user_id WHERE d.token_hash = $1",
    )
    .bind(token_hash(token))
    .fetch_optional(&state.db)
    .await?;
    match row {
        Some((_, _, _, Some(_))) => Err(AppError::new(
            StatusCode::FORBIDDEN,
            "account_disabled",
            "this account has been disabled",
        )),
        Some((user_id, email, is_admin, None)) => Ok(DesktopUser {
            user_id,
            email,
            is_admin,
        }),
        None => Err(AppError::unauthorized("signed out; sign in again")),
    }
}

fn bearer(headers: &HeaderMap) -> ApiResult<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::unauthorized("bearer token required"))
}

#[utoipa::path(get, path = "/api/v1/desktop-auth/whoami",
    responses((status = 200, body = DesktopAccount), (status = 401, body = swarm_core::rest::ApiError)),
    security(("bearerAuth" = [])), tag = "desktop sign-in")]
pub async fn whoami(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> ApiResult<Json<DesktopAccount>> {
    let token = bearer(&headers)?;
    let user = resolve_desktop_token(&state, token).await?;
    sqlx::query("UPDATE desktop_sessions SET last_verified_at = $1, last_ip = $2 WHERE token_hash = $3")
        .bind(now())
        .bind(addr.ip().to_string())
        .bind(token_hash(token))
        .execute(&state.db)
        .await?;
    Ok(Json(DesktopAccount {
        email: user.email,
        is_admin: user.is_admin,
    }))
}

#[utoipa::path(post, path = "/api/v1/desktop-auth/logout",
    responses((status = 200, body = StatusResponse)), security(("bearerAuth" = [])), tag = "desktop sign-in")]
pub async fn logout(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> ApiResult<Json<StatusResponse>> {
    let token = bearer(&headers)?;
    sqlx::query("DELETE FROM desktop_sessions WHERE token_hash = $1")
        .bind(token_hash(token))
        .execute(&state.db)
        .await?;
    Ok(Json(StatusResponse {
        status: "ok".into(),
    }))
}

#[utoipa::path(post, path = "/api/v1/desktop-auth/move-proof", request_body = MoveProofRequest,
    responses((status = 200, body = MoveProofResponse), (status = 401, body = swarm_core::rest::ApiError)),
    security(("bearerAuth" = [])), tag = "desktop sign-in")]
/// Moving a media server: both computers call this with their own sign-in and
/// the id of the encrypted session between them, and the service says whether
/// the two sign-ins belong to one account. Neither computer sees the other's
/// token or account. The caller only ever learns about a session whose id it
/// already knows, and that id is derived from the session's secret.
pub async fn move_proof(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(req): Json<MoveProofRequest>,
) -> ApiResult<Json<MoveProofResponse>> {
    let user = resolve_desktop_token(&state, bearer(&headers)?).await?;
    if req.session.len() != 64 || !req.session.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::bad_request(
            "invalid_session",
            "session must be 64 hexadecimal characters",
        ));
    }
    let session = token_hash(&req.session.to_ascii_lowercase());
    let (role, other) = match req.role {
        MoveRole::Source => ("source", "destination"),
        MoveRole::Destination => ("destination", "source"),
    };
    let ts = now();
    sqlx::query("DELETE FROM server_move_proofs WHERE expires_at < $1")
        .bind(ts)
        .execute(&state.db)
        .await?;
    // The first sign-in to claim a side of the session keeps it; a later one
    // cannot replace it.
    sqlx::query(
        "INSERT INTO server_move_proofs (session_hash, role, user_id, expires_at) \
         SELECT $1, $2, $3, $4 \
         WHERE (SELECT COUNT(*) FROM server_move_proofs WHERE user_id = $3) < $5 \
         ON CONFLICT (session_hash, role) DO NOTHING",
    )
    .bind(&session)
    .bind(role)
    .bind(&user.user_id)
    .bind(ts + MOVE_PROOF_TTL_SECS)
    .bind(MOVE_PROOFS_PER_ACCOUNT)
    .execute(&state.db)
    .await?;
    let sides: Vec<(String, String)> =
        sqlx::query_as("SELECT role, user_id FROM server_move_proofs WHERE session_hash = $1")
            .bind(&session)
            .fetch_all(&state.db)
            .await?;
    let side = |wanted: &str| {
        sides
            .iter()
            .find(|(role, _)| role == wanted)
            .map(|(_, user_id)| user_id == &user.user_id)
    };
    let status = match (side(role), side(other)) {
        // Over the per-account limit: the row was never written.
        (None, _) => return Err(AppError::too_many_requests()),
        (Some(false), _) | (_, Some(false)) => MoveProofStatus::Mismatched,
        (Some(true), None) => MoveProofStatus::Waiting,
        (Some(true), Some(true)) => MoveProofStatus::Matched,
    };
    Ok(Json(MoveProofResponse { status }))
}

#[derive(Serialize, ToSchema)]
pub struct DesktopSessionEntry {
    pub id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
    pub created_at: String,
    pub last_verified_at: String,
}

#[derive(Serialize, ToSchema)]
pub struct DesktopSessionsResponse {
    pub sessions: Vec<DesktopSessionEntry>,
}

pub async fn list_for_user(state: &SharedState, user_id: &str) -> ApiResult<Vec<DesktopSessionEntry>> {
    let rows: Vec<(String, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT id, device_name, platform, app_version, created_at, last_verified_at \
         FROM desktop_sessions WHERE user_id = $1 ORDER BY last_verified_at DESC",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, device_name, platform, app_version, created_at, last_verified_at)| DesktopSessionEntry {
                id,
                device_name,
                platform,
                app_version,
                created_at: rfc3339(created_at),
                last_verified_at: rfc3339(last_verified_at),
            },
        )
        .collect())
}

/// `GET /api/v1/me/desktop-sessions` — media servers signed in as me.
pub async fn my_sessions(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<DesktopSessionsResponse>> {
    let user = require_session(&state, &jar).await?;
    Ok(Json(DesktopSessionsResponse {
        sessions: list_for_user(&state, &user.user_id).await?,
    }))
}

/// `DELETE /api/v1/me/desktop-sessions/{id}` — sign a computer out.
pub async fn revoke_my_session(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let deleted = sqlx::query("DELETE FROM desktop_sessions WHERE id = $1 AND user_id = $2")
        .bind(&id)
        .bind(&user.user_id)
        .execute(&state.db)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::not_found("no such signed-in computer"));
    }
    Ok(Json(StatusResponse {
        status: "ok".into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_codes_are_grouped_and_unambiguous() {
        for _ in 0..50 {
            let code = user_code();
            assert_eq!(code.len(), 9);
            assert_eq!(&code[4..5], "-");
            assert!(!code.contains(['O', '0', 'I', '1', 'A', 'E', 'U']));
        }
    }
}

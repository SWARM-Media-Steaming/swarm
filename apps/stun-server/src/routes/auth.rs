//! Account routes: register, login/logout, session introspection, password
//! change, email verification, and password reset.
//!
//! Verification and password recovery use short-lived, single-use email links.

use crate::accounts::{
    client_meta as record_meta, lock_sign_in_methods, record_login, sign_in_methods,
    still_signed_in, sync_bootstrap_admins,
};
use crate::authn::{require_csrf, require_session, session_user, CSRF_COOKIE, SESSION_COOKIE};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::security::{
    generate_token, hash_password, new_id, password_work, token_hash, validate_password,
    verify_password, AllocationLimiter,
};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::Json;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;
use utoipa::ToSchema;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegisterUserRequest {
    pub email: String,
    pub password: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Serialize, ToSchema, Default)]
pub struct SessionResponse {
    pub authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_admin: Option<bool>,
    /// False for accounts created through a sign-in provider that never set
    /// a password; the account page then offers "Set a password".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_password: Option<bool>,
    /// Sign-in providers linked to this account (google, microsoft, github).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_providers: Option<Vec<String>>,
}

#[derive(Serialize, ToSchema)]
pub struct ProvidersResponse {
    /// Providers an administrator has enabled, in display order.
    pub providers: Vec<String>,
    /// Whether this service offers passkey sign-in.
    pub passkeys: bool,
}

#[derive(Serialize, ToSchema)]
pub struct StatusResponse {
    pub status: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PasswordChangeRequest {
    /// Ignored (may be empty) when the account has no password yet.
    #[serde(default)]
    pub current_password: String,
    pub new_password: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyEmailRequest {
    pub token: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestResetRequest {
    pub email: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

static LOGIN_ATTEMPTS: LazyLock<AllocationLimiter> =
    LazyLock::new(|| AllocationLimiter::strict(30, Duration::from_secs(60)));
static EMAIL_ATTEMPTS: LazyLock<AllocationLimiter> =
    LazyLock::new(|| AllocationLimiter::strict(20, Duration::from_secs(60)));

fn ok() -> Json<StatusResponse> {
    Json(StatusResponse {
        status: "ok".into(),
    })
}

fn valid_email(email: &str) -> bool {
    email.len() <= 254
        && !email.chars().any(|c| c.is_control() || c.is_whitespace())
        && email.rsplit_once('@').is_some_and(|(_, domain)| {
            domain.contains('.') && !domain.ends_with('.') && !domain.ends_with(".invalid")
        })
        && email.parse::<lettre::Address>().is_ok()
}

pub(crate) fn session_cookies(
    state: &SharedState,
    session_token: &str,
    csrf_token: &str,
) -> (Cookie<'static>, Cookie<'static>) {
    let secure = state.config.public_url.starts_with("https://");
    let session = Cookie::build((SESSION_COOKIE, session_token.to_string()))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Strict)
        .max_age(time::Duration::seconds(state.config.session_ttl_secs))
        .secure(secure)
        .build();
    // Deliberately not HttpOnly — the UI JS reads it to echo in x-swarm-csrf.
    let csrf = Cookie::build((CSRF_COOKIE, csrf_token.to_string()))
        .path("/")
        .same_site(SameSite::Strict)
        .max_age(time::Duration::seconds(state.config.session_ttl_secs))
        .secure(secure)
        .build();
    (session, csrf)
}

/// Create a session. `password_hash` is the hash a password sign-in verified;
/// when given, a concurrent password change or reset refuses the session.
async fn create_session(
    state: &SharedState,
    user_id: &str,
    password_hash: Option<&str>,
    replaced_token: Option<&str>,
) -> ApiResult<(String, String)> {
    let mut tx = state.db.begin().await?;
    if let Some(password_hash) = password_hash {
        // Lock the credential row against a concurrent password change/reset.
        let unchanged = sqlx::query(
            "UPDATE users SET password_hash = password_hash WHERE id = $1 AND password_hash = $2",
        )
        .bind(user_id)
        .bind(password_hash)
        .execute(&mut *tx)
        .await?;
        if unchanged.rows_affected() == 0 {
            return Err(AppError::unauthorized("invalid email or password"));
        }
    }
    let tokens = insert_session(&mut tx, state, user_id, replaced_token).await?;
    tx.commit().await?;
    Ok(tokens)
}

/// Add a session in the caller's transaction, replacing the one this browser
/// had. Returns the session and CSRF tokens for [`session_cookies`].
pub(crate) async fn insert_session(
    tx: &mut sqlx::PgConnection,
    state: &SharedState,
    user_id: &str,
    replaced_token: Option<&str>,
) -> sqlx::Result<(String, String)> {
    let token = generate_token();
    let ts = now();
    if let Some(previous) = replaced_token {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1 AND user_id = $2")
            .bind(token_hash(previous))
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(token_hash(&token)).bind(user_id).bind(ts).bind(ts).bind(ts + state.config.session_ttl_secs)
    .execute(&mut *tx).await?;
    Ok((token, generate_token()))
}

/// Create a session for `user_id` and add its cookies to `jar`.
pub(crate) async fn start_session(
    state: &SharedState,
    jar: CookieJar,
    user_id: &str,
) -> ApiResult<CookieJar> {
    session_jar(state, jar, user_id, None).await
}

async fn session_jar(
    state: &SharedState,
    jar: CookieJar,
    user_id: &str,
    password_hash: Option<&str>,
) -> ApiResult<CookieJar> {
    let replaced = jar.get(SESSION_COOKIE).map(|cookie| cookie.value().to_string());
    let (session_token, csrf_token) =
        create_session(state, user_id, password_hash, replaced.as_deref()).await?;
    let (session_cookie, csrf_cookie) = session_cookies(state, &session_token, &csrf_token);
    Ok(jar.add(session_cookie).add(csrf_cookie))
}

/// The session payload the UI renders from: identity, admin flag, and
/// which sign-in methods the account has.
pub(crate) async fn describe_session(state: &SharedState, user_id: &str) -> ApiResult<SessionResponse> {
    let (email, verified_at, is_admin, has_password): (String, Option<i64>, bool, bool) =
        sqlx::query_as("SELECT email, email_verified_at, is_admin, has_password FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&state.db)
            .await?;
    let linked: Vec<String> = sqlx::query_scalar(
        "SELECT provider FROM oauth_identities WHERE user_id = $1 ORDER BY provider",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(SessionResponse {
        authenticated: true,
        email: Some(email),
        email_verified: Some(verified_at.is_some()),
        is_admin: Some(is_admin),
        has_password: Some(has_password),
        linked_providers: Some(linked),
    })
}

#[utoipa::path(post, path = "/api/v1/auth/register", request_body = RegisterUserRequest,
    responses((status = 201, body = StatusResponse), (status = 400, body = swarm_core::rest::ApiError)), tag = "auth")]
pub async fn register(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<RegisterUserRequest>,
) -> ApiResult<(axum::http::StatusCode, Json<StatusResponse>)> {
    let email = req.email.trim().to_lowercase();
    if !EMAIL_ATTEMPTS.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    if !valid_email(&email) {
        return Err(AppError::bad_request(
            "invalid_email",
            "enter a valid email address",
        ));
    }
    validate_password(&req.password).map_err(|m| AppError::bad_request("weak_password", m))?;
    let password_hash = password_work(move || hash_password(&req.password))
        .await?
        .map_err(|_| AppError::internal("hashing failed"))?;
    let user_id = new_id();
    let mut tx = state.db.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO users (id, email, password_hash, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT(email) DO NOTHING",
    )
    .bind(&user_id)
    .bind(&email)
    .bind(&password_hash)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        // Same response as success — don't leak which emails exist.
        return Ok((axum::http::StatusCode::CREATED, ok()));
    }
    let verify_token = generate_token();
    sqlx::query("INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) VALUES ($1, $2, 'verify', $3)")
        .bind(token_hash(&verify_token))
        .bind(&user_id)
        .bind(now() + 24 * 3600)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let verify_url = format!("{}/#verify={verify_token}", state.config.public_url);
    state.mailer.send_verification(&email, &verify_url).await;
    Ok((axum::http::StatusCode::CREATED, ok()))
}

#[utoipa::path(post, path = "/api/v1/auth/login", request_body = LoginRequest,
    responses((status = 200, body = SessionResponse), (status = 401, body = swarm_core::rest::ApiError)), tag = "auth")]
pub async fn login(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(req): Json<LoginRequest>,
) -> ApiResult<(CookieJar, Json<SessionResponse>)> {
    if !LOGIN_ATTEMPTS.allow(addr.ip()) || state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let (ip, user_agent) = record_meta(&headers, &addr);
    let email = req.email.trim().to_lowercase();
    if req.password.len() > 512 || email.len() > 254 {
        return Err(AppError::unauthorized("invalid email or password"));
    }
    let row: Option<(String, String, Option<i64>, bool)> = sqlx::query_as(
        "SELECT id, password_hash, disabled_at, is_managed FROM users WHERE email = $1",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?;
    let row = row.filter(|(_, _, _, managed)| !managed);
    // Unknown emails and accounts with no usable password still burn
    // comparable time, so they aren't distinguishable.
    let hash = row.as_ref().map(|(_, hash, _, _)| hash.clone())
        .filter(|hash| hash.starts_with("$argon2id$"))
        .unwrap_or_else(|| "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into());
    let valid = password_work(move || verify_password(&req.password, &hash)).await?;
    let Some((user_id, password_hash, disabled_at, _)) = row else {
        state.blocker.record_failure(addr.ip());
        return Err(AppError::unauthorized("invalid email or password"));
    };
    if !valid {
        state.blocker.record_failure(addr.ip());
        record_login(&state.db, &user_id, "password", false, &ip, &user_agent).await?;
        return Err(AppError::unauthorized("invalid email or password"));
    }
    state.blocker.record_success(addr.ip());
    if disabled_at.is_some() {
        record_login(&state.db, &user_id, "password", false, &ip, &user_agent).await?;
        return Err(AppError::forbidden("this account has been disabled"));
    }
    crate::authn::check_reauthentication(&state, &jar, &headers, &user_id).await?;
    let jar = session_jar(&state, jar, &user_id, Some(&password_hash)).await?;
    record_login(&state.db, &user_id, "password", true, &ip, &user_agent).await?;
    Ok((jar, Json(describe_session(&state, &user_id).await?)))
}

#[utoipa::path(get, path = "/api/v1/auth/session", responses((status = 200, body = SessionResponse)), tag = "auth")]
pub async fn session(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<SessionResponse>> {
    match session_user(&state, &jar).await? {
        Some(user) => Ok(Json(describe_session(&state, &user.user_id).await?)),
        None => Ok(Json(SessionResponse::default())),
    }
}

#[utoipa::path(post, path = "/api/v1/auth/logout", responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn logout(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<(CookieJar, Json<StatusResponse>)> {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
            .bind(token_hash(cookie.value()))
            .execute(&state.db)
            .await?;
    }
    Ok((clear_cookies(jar), ok()))
}

fn clear_cookies(jar: CookieJar) -> CookieJar {
    jar.remove(Cookie::build(SESSION_COOKIE).path("/").build())
        .remove(Cookie::build(CSRF_COOKIE).path("/").build())
}

#[utoipa::path(post, path = "/api/v1/auth/password", request_body = PasswordChangeRequest,
    responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn change_password(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(req): Json<PasswordChangeRequest>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let (stored, has_password): (String, bool) =
        sqlx::query_as("SELECT password_hash, has_password FROM users WHERE id = $1")
            .bind(&user.user_id)
            .fetch_one(&state.db)
            .await?;
    // An account created through a provider sets its first password here.
    let stored = if has_password {
        current_password(&state, &user.user_id, req.current_password).await?
    } else {
        stored
    };
    validate_password(&req.new_password)
        .map_err(|message| AppError::bad_request("weak_password", message))?;
    let new_hash = password_work(move || hash_password(&req.new_password))
        .await?
        .map_err(|_| AppError::internal("hashing failed"))?;
    let session = jar
        .get(SESSION_COOKIE)
        .map(|cookie| token_hash(cookie.value()))
        .unwrap_or_default();
    // The reads above are only good while this session is. One that has been
    // signed out since, by a takeover or a reset, must not set a password.
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user.user_id).await?;
    if !still_signed_in(&mut tx, &user.user_id, &session).await? {
        return Err(AppError::unauthorized("login required"));
    }
    let changed = sqlx::query(
        "UPDATE users SET password_hash = $1, has_password = TRUE WHERE id = $2 AND password_hash = $3",
    )
    .bind(new_hash)
    .bind(&user.user_id)
    .bind(stored)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::unauthorized("password changed"));
    }
    // Sign out every other session but keep the caller's (auth.py pattern).
    sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND token_hash != $2")
        .bind(&user.user_id)
        .bind(session)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM email_tokens WHERE user_id = $1 AND purpose = 'reset'")
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

#[utoipa::path(post, path = "/api/v1/auth/verify", request_body = VerifyEmailRequest,
    responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn verify_email(
    State(state): State<SharedState>,
    Json(req): Json<VerifyEmailRequest>,
) -> ApiResult<Json<StatusResponse>> {
    let mut tx = state.db.begin().await?;
    let changed = sqlx::query(
        "UPDATE users SET email_verified_at = $1
         WHERE email_verified_at IS NULL AND id = (
            SELECT user_id FROM email_tokens WHERE token_hash = $2 AND purpose = 'verify' AND expires_at >= $1
         )",
    ).bind(now()).bind(token_hash(&req.token)).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::bad_request(
            "invalid_token",
            "verification link is invalid or expired",
        ));
    }
    sqlx::query("DELETE FROM email_tokens WHERE token_hash = $1")
        .bind(token_hash(&req.token))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    sync_bootstrap_admins(&state.db, &state.config).await?;
    Ok(ok())
}

#[utoipa::path(get, path = "/api/v1/auth/providers",
    responses((status = 200, body = ProvidersResponse)), tag = "auth")]
pub async fn providers(
    State(state): State<SharedState>,
    axum::Extension(passkeys): axum::Extension<crate::passkeys::Passkeys>,
) -> ApiResult<Json<ProvidersResponse>> {
    Ok(Json(ProvidersResponse {
        providers: crate::routes::oauth::enabled_providers(&state).await?,
        passkeys: passkeys.enabled(),
    }))
}

#[utoipa::path(post, path = "/api/v1/auth/request-reset", request_body = RequestResetRequest,
    responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn request_reset(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<RequestResetRequest>,
) -> ApiResult<Json<StatusResponse>> {
    if !EMAIL_ATTEMPTS.allow(addr.ip()) || state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let email = req.email.trim().to_lowercase();
    let row: Option<(String,)> = sqlx::query_as("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_optional(&state.db)
        .await?;
    // Always answer ok — never reveal whether the email exists.
    if let Some((user_id,)) = row {
        let reset_token = generate_token();
        let ts = now();
        let inserted = sqlx::query(
            "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
             SELECT $1, users.id, 'reset', $2 FROM users WHERE id = $3
               AND NOT EXISTS (SELECT 1 FROM email_tokens
                   WHERE user_id = users.id AND purpose = 'reset' AND expires_at > $4)",
        )
        .bind(token_hash(&reset_token))
        .bind(ts + 3600)
        .bind(&user_id)
        .bind(ts + 3540)
        .execute(&state.db)
        .await?;
        if inserted.rows_affected() == 1 {
            let reset_url = format!("{}/#reset={reset_token}", state.config.public_url);
            state.mailer.send_password_reset(&email, &reset_url).await;
        }
    }
    Ok(ok())
}

#[utoipa::path(post, path = "/api/v1/auth/reset", request_body = ResetPasswordRequest,
    responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn reset_password(
    State(state): State<SharedState>,
    Json(req): Json<ResetPasswordRequest>,
) -> ApiResult<Json<StatusResponse>> {
    validate_password(&req.new_password)
        .map_err(|message| AppError::bad_request("weak_password", message))?;
    let hash = token_hash(&req.token);
    let valid: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM email_tokens WHERE token_hash = $1 AND purpose = 'reset' AND expires_at >= $2",
    ).bind(&hash).bind(now()).fetch_optional(&state.db).await?;
    let invalid = || AppError::bad_request("invalid_token", "reset link is invalid or expired");
    let user_id = valid.ok_or_else(invalid)?;
    let new_hash = password_work(move || hash_password(&req.new_password))
        .await?
        .map_err(|_| AppError::internal("hashing failed"))?;
    let mut tx = state.db.begin().await?;
    let locked = sqlx::query("UPDATE users SET password_hash = password_hash WHERE id = $1")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    if locked.rows_affected() == 0 {
        return Err(invalid());
    }
    let consumed = sqlx::query(
        "DELETE FROM email_tokens WHERE token_hash = $1 AND purpose = 'reset' AND expires_at >= $2",
    )
    .bind(hash)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    if consumed.rows_affected() == 0 {
        return Err(invalid());
    }
    sqlx::query("UPDATE users SET password_hash = $1, has_password = TRUE WHERE id = $2")
        .bind(new_hash)
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM email_tokens WHERE user_id = $1 AND purpose = 'reset'")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

async fn current_password(state: &SharedState, user: &str, password: String) -> ApiResult<String> {
    if password.len() > 512 {
        return Err(AppError::unauthorized("current password is incorrect"));
    }
    let (stored,): (String,) = sqlx::query_as("SELECT password_hash FROM users WHERE id = $1")
        .bind(user)
        .fetch_one(&state.db)
        .await?;
    let hash = stored.clone();
    if !password_work(move || verify_password(&password, &hash)).await? {
        return Err(AppError::unauthorized("current password is incorrect"));
    }
    Ok(stored)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteAccount {
    password: String,
}

pub async fn delete_account(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<DeleteAccount>,
) -> ApiResult<(CookieJar, Json<StatusResponse>)> {
    require_csrf(&jar, &headers)?;
    if !LOGIN_ATTEMPTS.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let user = require_session(&state, &jar).await?;
    let stored = current_password(&state, &user.user_id, request.password).await?;
    let mut tx = state.db.begin().await?;
    let locked = sqlx::query(
        "UPDATE users SET password_hash = password_hash WHERE id = $1 AND password_hash = $2",
    )
    .bind(&user.user_id)
    .bind(stored)
    .execute(&mut *tx)
    .await?;
    if locked.rows_affected() == 0 {
        return Err(AppError::unauthorized("password changed"));
    }
    sqlx::query(
        "DELETE FROM server_enrollments WHERE swarm_id IN
                 (SELECT swarm_id FROM media_servers WHERE owner_user_id = $1)",
    )
    .bind(&user.user_id)
    .execute(&mut *tx)
    .await?;
    // A TV that someone else's media server also approved stays approved there.
    super::devices::rehome_shared_devices(&mut tx, std::slice::from_ref(&user.user_id), None)
        .await?;
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((clear_cookies(jar), ok()))
}

#[utoipa::path(post, path = "/api/v1/auth/resend-verification",
    responses((status = 200, body = StatusResponse)), tag = "auth")]
pub async fn resend_verification(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    if !EMAIL_ATTEMPTS.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let user = require_session(&state, &jar).await?;
    let token = generate_token();
    let result = sqlx::query(
        "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
         SELECT $1, users.id, 'verify', $2 FROM users
         WHERE id = $3 AND email_verified_at IS NULL AND NOT EXISTS (
            SELECT 1 FROM email_tokens WHERE user_id = users.id AND purpose = 'verify' AND expires_at > $4
         )",
    ).bind(token_hash(&token)).bind(now() + 86400).bind(&user.user_id).bind(now() + 86340)
        .execute(&state.db).await?;
    if result.rows_affected() == 1 {
        let link = format!("{}/#verify={token}", state.config.public_url);
        state.mailer.send_verification(&user.email, &link).await;
    }
    Ok(ok())
}

/// `DELETE /api/v1/me/providers/{provider}` — unlink a sign-in provider.
/// Refused when it is the account's only way to sign in: no password, no
/// other provider and no passkey would remain.
pub async fn unlink_provider(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    axum::extract::Path(provider): axum::extract::Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user.user_id).await?;
    sqlx::query("DELETE FROM oauth_identities WHERE user_id = $1 AND provider = $2")
        .bind(&user.user_id)
        .bind(&provider)
        .execute(&mut *tx)
        .await?;
    // A password, another provider, or a passkey must remain. Dropping the
    // transaction undoes the removal.
    if sign_in_methods(&mut tx, &user.user_id).await? == 0 {
        return Err(AppError::bad_request(
            "last_sign_in_method",
            "set a password, link another provider, or create a passkey before removing this one",
        ));
    }
    tx.commit().await?;
    Ok(ok())
}

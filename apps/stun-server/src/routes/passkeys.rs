//! Passkey routes: create, list and remove passkeys on the signed-in account,
//! and sign in with one without typing an email.
//!
//! `webauthn-rs` verifies every registration and sign-in. Each ceremony's
//! state is kept in `passkey_challenges` for five minutes and deleted as it is
//! read, so a challenge works once. A creation challenge only works for the
//! signed-in user it was issued to; a sign-in challenge only works from the
//! browser that asked for it, which holds a short-lived HttpOnly cookie.
//!
//! Challenges and credential data are never logged: refusals log the library's
//! fixed message (`%error`), because its debug form can quote what was sent.

use crate::accounts::{client_meta, lock_sign_in_methods, record_login, sign_in_methods, still_signed_in};
use crate::authn::{require_csrf, require_session, SESSION_COOKIE};
use crate::db::{now, rfc3339};
use crate::error::{ApiResult, AppError};
use crate::passkeys::{automatic_name, Passkeys};
use crate::routes::auth::{describe_session, start_session, SessionResponse, StatusResponse};
use crate::security::{generate_token, new_id, token_hash, AllocationLimiter};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;
use std::time::Duration;
use utoipa::ToSchema;
use webauthn_rs::prelude::{
    Credential, DiscoverableAuthentication, Passkey, PasskeyRegistration, PublicKeyCredential,
    RegisterPublicKeyCredential, Uuid,
};

const CHALLENGE_TTL_SECS: i64 = 300;
/// Ties a sign-in challenge to the browser that asked for it.
const BROWSER_COOKIE: &str = "swarm_passkey";
const BROWSER_COOKIE_PATH: &str = "/api/v1/auth/passkey";
const MAX_PASSKEYS_PER_ACCOUNT: i64 = 20;

/// Starting a ceremony stores a row, so anonymous callers get a budget.
static CEREMONY_STARTS: LazyLock<AllocationLimiter> =
    LazyLock::new(|| AllocationLimiter::strict(60, Duration::from_secs(60)));
static SIGN_IN_ATTEMPTS: LazyLock<AllocationLimiter> =
    LazyLock::new(|| AllocationLimiter::strict(30, Duration::from_secs(60)));

#[derive(Serialize, ToSchema)]
pub struct PasskeyChallenge {
    /// Opaque id to send back with the browser's answer.
    pub ceremony: String,
    /// WebAuthn options for `navigator.credentials`, with binary values as base64url.
    #[serde(rename = "publicKey")]
    #[schema(value_type = Object)]
    pub public_key: serde_json::Value,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PasskeyAnswer {
    pub ceremony: String,
    /// The browser's `PublicKeyCredential`, with binary values as base64url.
    #[schema(value_type = Object)]
    pub credential: serde_json::Value,
}

#[derive(Serialize, ToSchema)]
pub struct PasskeyView {
    pub id: String,
    /// Chosen by the service: the passkey provider, or the browser and system.
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PasskeyListResponse {
    pub passkeys: Vec<PasskeyView>,
}

fn expired() -> AppError {
    AppError::new(
        StatusCode::UNAUTHORIZED,
        "challenge_expired",
        "That took too long. Please try again.",
    )
}

fn malformed() -> AppError {
    AppError::bad_request("invalid_passkey", "that passkey response could not be read")
}

/// Create the opaque handle a user's passkeys carry, once, and reuse it.
async fn user_handle(state: &SharedState, user_id: &str) -> ApiResult<Uuid> {
    let handle: String = sqlx::query_scalar(
        "UPDATE users SET passkey_user_handle = COALESCE(passkey_user_handle, $1) WHERE id = $2 \
         RETURNING passkey_user_handle",
    )
    .bind(Uuid::from_bytes(rand::random()).to_string())
    .bind(user_id)
    .fetch_one(&state.db)
    .await?;
    Uuid::parse_str(&handle).map_err(|_| AppError::internal("passkey handle is unreadable"))
}

async fn store_challenge(
    state: &SharedState,
    purpose: &str,
    user_id: Option<&str>,
    browser: Option<&str>,
    ceremony_state: String,
) -> ApiResult<String> {
    let ts = now();
    sqlx::query("DELETE FROM passkey_challenges WHERE expires_at < $1")
        .bind(ts)
        .execute(&state.db)
        .await?;
    let ceremony = generate_token();
    sqlx::query(
        "INSERT INTO passkey_challenges (id_hash, purpose, user_id, browser_hash, state, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(token_hash(&ceremony))
    .bind(purpose)
    .bind(user_id)
    .bind(browser.map(token_hash))
    .bind(ceremony_state)
    .bind(ts + CHALLENGE_TTL_SECS)
    .execute(&state.db)
    .await?;
    Ok(ceremony)
}

/// Only a confirmed, ordinary account may hold passkeys. Password resets keep
/// passkeys, so an unconfirmed account could otherwise keep a way in after
/// the real owner of the email takes it back.
async fn require_confirmed_account(state: &SharedState, user_id: &str) -> ApiResult<String> {
    let (email, verified_at, is_managed): (String, Option<i64>, bool) =
        sqlx::query_as("SELECT email, email_verified_at, is_managed FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&state.db)
            .await?;
    if is_managed {
        return Err(AppError::forbidden("this account cannot use passkeys"));
    }
    if verified_at.is_none() {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "email_unverified",
            "Confirm your email address before creating a passkey.",
        ));
    }
    Ok(email)
}

fn passkey_limit() -> AppError {
    AppError::bad_request(
        "passkey_limit",
        "This account has the most passkeys it can hold. Remove one first.",
    )
}

#[utoipa::path(post, path = "/api/v1/me/passkeys/start",
    responses((status = 200, body = PasskeyChallenge), (status = 403, body = swarm_core::rest::ApiError),
        (status = 404, body = swarm_core::rest::ApiError)),
    security(("sessionCookie" = [])), tag = "passkeys")]
pub async fn register_start(
    State(state): State<SharedState>,
    Extension(passkeys): Extension<Passkeys>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
) -> ApiResult<Json<PasskeyChallenge>> {
    require_csrf(&jar, &headers)?;
    let webauthn = passkeys.require()?;
    let user = require_session(&state, &jar).await?;
    if !CEREMONY_STARTS.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let email = require_confirmed_account(&state, &user.user_id).await?;
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT credential_id FROM passkeys WHERE user_id = $1")
            .bind(&user.user_id)
            .fetch_all(&state.db)
            .await?;
    if existing.len() as i64 >= MAX_PASSKEYS_PER_ACCOUNT {
        return Err(passkey_limit());
    }
    // Naming the account's passkeys lets the device say "already has one"
    // instead of creating a duplicate.
    let exclude = existing
        .iter()
        .filter_map(|id| URL_SAFE_NO_PAD.decode(id).ok())
        .collect();
    let handle = user_handle(&state, &user.user_id).await?;
    let (challenge, registration) = webauthn
        .start_passkey_registration(handle, &email, &email, Some(exclude))
        .map_err(|_| AppError::internal("could not start passkey creation"))?;
    let mut options = serde_json::to_value(&challenge)
        .map_err(|_| AppError::internal("could not start passkey creation"))?["publicKey"]
        .take();
    // The library asks for a non-discoverable credential by default. Sign-in
    // here has no email to look a credential up by, so the passkey must be
    // discoverable, and the device must verify the person.
    options["authenticatorSelection"] = serde_json::json!({
        "residentKey": "required",
        "requireResidentKey": true,
        "userVerification": "required",
    });
    let ceremony = store_challenge(
        &state,
        "register",
        Some(&user.user_id),
        None,
        serde_json::to_string(&registration)
            .map_err(|_| AppError::internal("could not start passkey creation"))?,
    )
    .await?;
    Ok(Json(PasskeyChallenge {
        ceremony,
        public_key: options,
    }))
}

#[utoipa::path(post, path = "/api/v1/me/passkeys/finish", request_body = PasskeyAnswer,
    responses((status = 201, body = PasskeyView), (status = 400, body = swarm_core::rest::ApiError),
        (status = 401, body = swarm_core::rest::ApiError), (status = 409, body = swarm_core::rest::ApiError)),
    security(("sessionCookie" = [])), tag = "passkeys")]
pub async fn register_finish(
    State(state): State<SharedState>,
    Extension(passkeys): Extension<Passkeys>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(answer): Json<PasskeyAnswer>,
) -> ApiResult<(StatusCode, Json<PasskeyView>)> {
    require_csrf(&jar, &headers)?;
    let webauthn = passkeys.require()?;
    let user = require_session(&state, &jar).await?;
    let credential: RegisterPublicKeyCredential =
        serde_json::from_value(answer.credential).map_err(|_| malformed())?;
    // Single use, and only for the user it was issued to.
    let challenge: Option<(String, i64)> = sqlx::query_as(
        "DELETE FROM passkey_challenges WHERE id_hash = $1 AND purpose = 'register' AND user_id = $2 \
         RETURNING state, expires_at",
    )
    .bind(token_hash(&answer.ceremony))
    .bind(&user.user_id)
    .fetch_optional(&state.db)
    .await?;
    let ts = now();
    let Some((ceremony_state, _)) = challenge.filter(|(_, expires_at)| *expires_at >= ts) else {
        return Err(expired());
    };
    require_confirmed_account(&state, &user.user_id).await?;
    let registration: PasskeyRegistration =
        serde_json::from_str(&ceremony_state).map_err(|_| expired())?;
    let passkey = webauthn
        .finish_passkey_registration(&credential, &registration)
        .map_err(|error| {
            tracing::warn!(user_id = %user.user_id, reason = %error, "passkey creation was refused");
            AppError::bad_request("passkey_rejected", "That passkey could not be saved. Please try again.")
        })?;
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let view = PasskeyView {
        id: new_id(),
        name: automatic_name(&credential.response.attestation_object, user_agent),
        created_at: rfc3339(ts),
        last_used_at: None,
    };
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user.user_id).await?;
    let session = jar.get(SESSION_COOKIE).map(|cookie| token_hash(cookie.value())).unwrap_or_default();
    if !still_signed_in(&mut tx, &user.user_id, &session).await? {
        return Err(AppError::unauthorized("login required"));
    }
    let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM passkeys WHERE user_id = $1")
        .bind(&user.user_id)
        .fetch_one(&mut *tx)
        .await?;
    if held >= MAX_PASSKEYS_PER_ACCOUNT {
        return Err(passkey_limit());
    }
    let inserted = sqlx::query(
        "INSERT INTO passkeys (id, user_id, credential_id, credential, name, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (credential_id) DO NOTHING",
    )
    .bind(&view.id)
    .bind(&user.user_id)
    .bind(URL_SAFE_NO_PAD.encode(passkey.cred_id()))
    .bind(serde_json::to_string(&passkey).map_err(|_| AppError::internal("could not save the passkey"))?)
    .bind(&view.name)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "passkey_exists",
            "This device's passkey is already on your account.",
        ));
    }
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(view)))
}

#[utoipa::path(get, path = "/api/v1/me/passkeys",
    responses((status = 200, body = PasskeyListResponse)),
    security(("sessionCookie" = [])), tag = "passkeys")]
pub async fn list(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<PasskeyListResponse>> {
    let user = require_session(&state, &jar).await?;
    let rows: Vec<(String, String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, name, created_at, last_used_at FROM passkeys WHERE user_id = $1 \
         ORDER BY created_at, id",
    )
    .bind(&user.user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(PasskeyListResponse {
        passkeys: rows
            .into_iter()
            .map(|(id, name, created_at, last_used_at)| PasskeyView {
                id,
                name,
                created_at: rfc3339(created_at),
                last_used_at: last_used_at.map(rfc3339),
            })
            .collect(),
    }))
}

#[utoipa::path(delete, path = "/api/v1/me/passkeys/{id}",
    params(("id" = String, Path, description = "Passkey id from the list")),
    responses((status = 200, body = StatusResponse), (status = 400, body = swarm_core::rest::ApiError),
        (status = 404, body = swarm_core::rest::ApiError)),
    security(("sessionCookie" = [])), tag = "passkeys")]
pub async fn remove(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let mut tx = state.db.begin().await?;
    lock_sign_in_methods(&mut tx, &user.user_id).await?;
    let deleted = sqlx::query("DELETE FROM passkeys WHERE id = $1 AND user_id = $2")
        .bind(&id)
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(AppError::not_found("no such passkey"));
    }
    // A password, a provider, or another passkey must remain. Dropping the
    // transaction undoes the removal.
    if sign_in_methods(&mut tx, &user.user_id).await? == 0 {
        return Err(AppError::bad_request(
            "last_sign_in_method",
            "set a password or link a provider before removing your only passkey",
        ));
    }
    tx.commit().await?;
    Ok(Json(StatusResponse {
        status: "ok".into(),
    }))
}

fn browser_cookie(state: &SharedState, value: String) -> Cookie<'static> {
    Cookie::build((BROWSER_COOKIE, value))
        .path(BROWSER_COOKIE_PATH)
        .http_only(true)
        .same_site(SameSite::Strict)
        .max_age(time::Duration::seconds(CHALLENGE_TTL_SECS))
        .secure(state.config.public_url.starts_with("https://"))
        .build()
}

fn valid_token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[utoipa::path(post, path = "/api/v1/auth/passkey/start",
    responses((status = 200, body = PasskeyChallenge), (status = 404, body = swarm_core::rest::ApiError),
        (status = 429, body = swarm_core::rest::ApiError)), tag = "passkeys")]
pub async fn login_start(
    State(state): State<SharedState>,
    Extension(passkeys): Extension<Passkeys>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
) -> ApiResult<(CookieJar, Json<PasskeyChallenge>)> {
    let webauthn = passkeys.require()?;
    if !CEREMONY_STARTS.allow(addr.ip()) || state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    // No email is asked for: the passkey itself says whose it is.
    let (challenge, authentication) = webauthn
        .start_discoverable_authentication()
        .map_err(|_| AppError::internal("could not start passkey sign-in"))?;
    // The page decides whether the prompt is a dialog or autofill, so only
    // the WebAuthn options are sent.
    let options = serde_json::to_value(&challenge)
        .map_err(|_| AppError::internal("could not start passkey sign-in"))?["publicKey"]
        .take();
    // One cookie covers every sign-in tab this browser has open.
    let browser = jar
        .get(BROWSER_COOKIE)
        .map(|cookie| cookie.value().to_string())
        .filter(|value| valid_token(value))
        .unwrap_or_else(generate_token);
    let ceremony = store_challenge(
        &state,
        "login",
        None,
        Some(&browser),
        serde_json::to_string(&authentication)
            .map_err(|_| AppError::internal("could not start passkey sign-in"))?,
    )
    .await?;
    Ok((
        jar.add(browser_cookie(&state, browser)),
        Json(PasskeyChallenge {
            ceremony,
            public_key: options,
        }),
    ))
}

/// A refused sign-in counts toward the address's brute-force block and, when
/// the passkey names a known account, goes in that account's sign-in history.
async fn refuse(
    state: &SharedState,
    ip: IpAddr,
    account: Option<&str>,
    meta: &(String, String),
    error: AppError,
) -> AppError {
    state.blocker.record_failure(ip);
    if let Some(user_id) = account {
        if let Err(db_error) = record_login(&state.db, user_id, "passkey", false, &meta.0, &meta.1).await {
            return db_error.into();
        }
    }
    error
}

#[utoipa::path(post, path = "/api/v1/auth/passkey/finish", request_body = PasskeyAnswer,
    responses((status = 200, body = SessionResponse), (status = 401, body = swarm_core::rest::ApiError),
        (status = 403, body = swarm_core::rest::ApiError), (status = 429, body = swarm_core::rest::ApiError)),
    tag = "passkeys")]
pub async fn login_finish(
    State(state): State<SharedState>,
    Extension(passkeys): Extension<Passkeys>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(answer): Json<PasskeyAnswer>,
) -> ApiResult<(CookieJar, Json<SessionResponse>)> {
    let webauthn = passkeys.require()?;
    let ip = addr.ip();
    if !SIGN_IN_ATTEMPTS.allow(ip) || state.blocker.is_blocked(ip) {
        return Err(AppError::too_many_requests());
    }
    let meta = client_meta(&headers, &addr);
    let credential: PublicKeyCredential =
        serde_json::from_value(answer.credential).map_err(|_| malformed())?;
    let failed = || AppError::unauthorized("passkey sign-in failed");

    type Owner = (String, String, String, i64, Option<i64>, bool, Option<String>);
    let owner: Option<Owner> = sqlx::query_as(
        "SELECT p.id, p.user_id, p.credential, p.sign_count, u.disabled_at, u.is_managed, u.passkey_user_handle \
         FROM passkeys p JOIN users u ON u.id = p.user_id WHERE p.credential_id = $1",
    )
    .bind(URL_SAFE_NO_PAD.encode(credential.get_credential_id()))
    .fetch_optional(&state.db)
    .await?;
    let owner = owner.filter(|(_, _, _, _, _, is_managed, _)| !is_managed);
    let account = owner.as_ref().map(|(_, user_id, ..)| user_id.as_str());

    // Single use, and only from the browser that asked for it.
    let browser = jar.get(BROWSER_COOKIE).map(|cookie| cookie.value().to_string());
    let challenge: Option<(String, i64)> = match browser.filter(|value| valid_token(value)) {
        Some(browser) => {
            sqlx::query_as(
                "DELETE FROM passkey_challenges WHERE id_hash = $1 AND purpose = 'login' AND browser_hash = $2 \
                 RETURNING state, expires_at",
            )
            .bind(token_hash(&answer.ceremony))
            .bind(token_hash(&browser))
            .fetch_optional(&state.db)
            .await?
        }
        None => None,
    };
    let ts = now();
    let Some((ceremony_state, _)) = challenge.filter(|(_, expires_at)| *expires_at >= ts) else {
        return Err(refuse(&state, ip, account, &meta, expired()).await);
    };
    let Some((passkey_id, user_id, stored, sign_count, disabled_at, _, handle)) = owner else {
        let unknown = AppError::new(
            StatusCode::UNAUTHORIZED,
            "unknown_passkey",
            "That passkey isn't linked to a SWARM account.",
        );
        return Err(refuse(&state, ip, None, &meta, unknown).await);
    };
    let account = Some(user_id.as_str());

    // The passkey must say it belongs to the account that holds it.
    let claimed = webauthn
        .identify_discoverable_authentication(&credential)
        .map(|(claimed, _)| claimed.to_string());
    if !matches!((claimed.ok(), handle), (Some(claimed), Some(handle)) if claimed == handle) {
        return Err(refuse(&state, ip, account, &meta, failed()).await);
    }
    let (Ok(authentication), Ok(mut passkey)) = (
        serde_json::from_str::<DiscoverableAuthentication>(&ceremony_state),
        serde_json::from_str::<Passkey>(&stored),
    ) else {
        return Err(refuse(&state, ip, account, &meta, failed()).await);
    };
    // A signature counter that fails to advance must not lock the passkey
    // out: synced passkeys commonly report 0, and some never count. Verifying
    // against a zero counter leaves the library nothing to refuse on.
    let mut verifier = Credential::from(passkey.clone());
    verifier.counter = 0;
    let result = match webauthn.finish_discoverable_authentication_v2(&credential, authentication, &verifier) {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(user_id = %user_id, reason = %error, "passkey sign-in was refused");
            return Err(refuse(&state, ip, account, &meta, failed()).await);
        }
    };
    state.blocker.record_success(ip);
    if disabled_at.is_some() {
        record_login(&state.db, &user_id, "passkey", false, &meta.0, &meta.1).await?;
        return Err(AppError::forbidden("this account has been disabled"));
    }
    let counter = i64::from(result.counter());
    if counter > 0 && counter <= sign_count {
        tracing::warn!(user_id = %user_id, passkey_id = %passkey_id, "passkey signature counter did not advance");
    }
    passkey.update_credential(&result);
    let used = sqlx::query(
        "UPDATE passkeys SET last_used_at = $1, sign_count = GREATEST(sign_count, $2), credential = $3 \
         WHERE id = $4 AND user_id = $5",
    )
    .bind(ts)
    .bind(counter)
    .bind(serde_json::to_string(&passkey).map_err(|_| AppError::internal("could not update the passkey"))?)
    .bind(&passkey_id)
    .bind(&user_id)
    .execute(&state.db)
    .await?;
    if used.rows_affected() == 0 {
        // Removed while this sign-in was in flight.
        return Err(refuse(&state, ip, account, &meta, failed()).await);
    }
    crate::authn::check_reauthentication(&state, &jar, &headers, &user_id).await?;
    let jar = start_session(&state, jar, &user_id).await?;
    record_login(&state.db, &user_id, "passkey", true, &meta.0, &meta.1).await?;
    let jar = jar.remove(Cookie::build(BROWSER_COOKIE).path(BROWSER_COOKIE_PATH).build());
    Ok((jar, Json(describe_session(&state, &user_id).await?)))
}

//! Sign-in with Google, Microsoft, and GitHub (OAuth 2.0 authorization code
//! flow with PKCE). Administrators configure each provider's client ID and
//! secret in the admin page; secrets are stored encrypted (`crypto.rs`).
//!
//! Account matching: a provider identity already linked to an account signs
//! into it, whatever its email. Otherwise it is linked to the account with its
//! email when the provider speaks for that address: GitHub for any it has
//! verified, Google only for Gmail and Workspace addresses, Microsoft never.
//! For any other match the person signs in their usual way and links the
//! provider from the account page. New emails create a new account.
//!
//! An account whose email was never confirmed may have been registered by
//! someone else. When a provider confirms that email while being linked, every
//! earlier way into the account is removed in the same transaction.
//!
//! The identity is read from each provider's user-info API with the access
//! token returned straight from its token endpoint over TLS, so no ID-token
//! signature validation (JWKS) is needed.

use crate::accounts::{
    client_meta, record_login, remove_unconfirmed_sign_in, still_signed_in, sync_bootstrap_admins,
};
use crate::authn::{session_user, SESSION_COOKIE};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::routes::auth::{insert_session, session_cookies};
use crate::security::{generate_token, new_id, token_hash, AllocationLimiter};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDERS: [&str; 3] = ["google", "microsoft", "github"];
const STATE_COOKIE: &str = "swarm_oauth";
const STATE_TTL_SECS: i64 = 600;

/// How a router reaches the providers, and its budget for starting sign-ins.
/// The default uses the providers' own fixed addresses. No setting, database
/// row or request can change them: only code that builds a router can.
#[derive(Clone)]
pub struct ProviderAccess {
    fake_origin: Option<Arc<str>>,
    /// Starting a sign-in stores a row, so anonymous callers get a budget.
    starts: Arc<AllocationLimiter>,
}

impl Default for ProviderAccess {
    fn default() -> Self {
        Self {
            fake_origin: None,
            starts: Arc::new(AllocationLimiter::strict(60, Duration::from_secs(60))),
        }
    }
}

impl ProviderAccess {
    /// For tests: send every provider request to a fake one on this computer.
    /// `https://host/path` becomes `{origin}/host/path`.
    ///
    /// # Panics
    /// If `origin` is not a port on 127.0.0.1.
    pub fn fake(origin: &str) -> Self {
        let port = origin.strip_prefix("http://127.0.0.1:");
        assert!(
            port.is_some_and(|port| port.parse::<u16>().is_ok()),
            "a fake sign-in provider must be on 127.0.0.1"
        );
        Self {
            fake_origin: Some(origin.into()),
            ..Self::default()
        }
    }

    fn url<'a>(&self, url: &'a str) -> Cow<'a, str> {
        match &self.fake_origin {
            None => url.into(),
            Some(origin) => url.replacen("https:/", origin, 1).into(),
        }
    }
}

pub fn valid_provider(provider: &str) -> bool {
    PROVIDERS.contains(&provider)
}

pub fn valid_tenant(tenant: &str) -> bool {
    !tenant.is_empty()
        && tenant.len() <= 64
        && tenant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

pub fn redirect_uri(state: &SharedState, provider: &str) -> String {
    format!(
        "{}/api/v1/oauth/{provider}/callback",
        state.config.public_url.trim_end_matches('/')
    )
}

struct ProviderConfig {
    client_id: String,
    client_secret: String,
    tenant: String,
}

/// Providers that are enabled and fully configured, in display order.
pub async fn enabled_providers(state: &SharedState) -> ApiResult<Vec<String>> {
    if state.config.secret_key.is_none() {
        return Ok(Vec::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT provider FROM oauth_providers WHERE enabled AND client_id <> '' AND client_secret_enc IS NOT NULL",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(PROVIDERS
        .iter()
        .filter(|p| rows.iter().any(|r| r == *p))
        .map(|p| p.to_string())
        .collect())
}

async fn load_provider(state: &SharedState, provider: &str) -> ApiResult<ProviderConfig> {
    let key = state
        .config
        .secret_key
        .ok_or_else(|| AppError::not_found("sign-in provider is not configured"))?;
    let row: Option<(bool, String, Option<String>, String)> = sqlx::query_as(
        "SELECT enabled, client_id, client_secret_enc, tenant FROM oauth_providers WHERE provider = $1",
    )
    .bind(provider)
    .fetch_optional(&state.db)
    .await?;
    match row {
        Some((true, client_id, Some(sealed), tenant)) if !client_id.is_empty() => {
            let client_secret = crate::crypto::decrypt(&key, &sealed)
                .ok_or_else(|| AppError::internal("sign-in provider secret could not be read"))?;
            Ok(ProviderConfig {
                client_id,
                client_secret,
                tenant,
            })
        }
        _ => Err(AppError::not_found("sign-in provider is not enabled")),
    }
}

fn authorize_url(provider: &str, tenant: &str) -> String {
    match provider {
        "google" => "https://accounts.google.com/o/oauth2/v2/auth".into(),
        "microsoft" => format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"),
        _ => "https://github.com/login/oauth/authorize".into(),
    }
}

fn token_url(provider: &str, tenant: &str) -> String {
    match provider {
        "google" => "https://oauth2.googleapis.com/token".into(),
        "microsoft" => format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"),
        _ => "https://github.com/login/oauth/access_token".into(),
    }
}

fn scope(provider: &str) -> &'static str {
    match provider {
        "github" => "read:user user:email",
        _ => "openid email profile",
    }
}

/// Only the desktop sign-in deep link survives a provider round trip.
fn sanitize_return(raw: &str) -> String {
    match raw.strip_prefix("desktop=") {
        Some(id) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => raw.to_string(),
        _ => String::new(),
    }
}

fn error_redirect(code: &str) -> Response {
    Redirect::to(&format!("/#oauth_error={code}")).into_response()
}

#[derive(Deserialize)]
pub struct StartQuery {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default, rename = "return")]
    return_to: Option<String>,
}

/// `GET /api/v1/oauth/{provider}/start` — redirect the browser to the
/// provider. `mode=link` attaches the provider to the signed-in account.
pub async fn start(
    State(state): State<SharedState>,
    Extension(access): Extension<ProviderAccess>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Path(provider): Path<String>,
    Query(query): Query<StartQuery>,
    jar: CookieJar,
) -> ApiResult<Response> {
    if !valid_provider(&provider) {
        return Err(AppError::not_found("unknown sign-in provider"));
    }
    if !access.starts.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let config = match load_provider(&state, &provider).await {
        Ok(config) => config,
        Err(_) => return Ok(error_redirect("provider_unavailable")),
    };
    let reauthenticate = query.mode.as_deref() == Some("reauth");
    let (link_user_id, link_session_hash) = if reauthenticate || query.mode.as_deref() == Some("link") {
        let session = jar.get(SESSION_COOKIE).map(|cookie| token_hash(cookie.value()));
        match session_user(&state, &jar).await? {
            Some(user) => (Some(user.user_id), session),
            None => return Ok(error_redirect("login_required")),
        }
    } else {
        (None, None)
    };
    let ts = now();
    sqlx::query("DELETE FROM oauth_states WHERE expires_at < $1")
        .bind(ts)
        .execute(&state.db)
        .await?;
    let oauth_state = generate_token();
    let verifier = generate_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    sqlx::query(
        "INSERT INTO oauth_states (state_hash, provider, pkce_verifier, link_user_id, return_hash, expires_at, \
         link_session_hash, reauthenticate) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(token_hash(&oauth_state))
    .bind(&provider)
    .bind(&verifier)
    .bind(&link_user_id)
    .bind(sanitize_return(query.return_to.as_deref().unwrap_or("")))
    .bind(ts + STATE_TTL_SECS)
    .bind(&link_session_hash)
    .bind(reauthenticate)
    .execute(&state.db)
    .await?;

    let mut url = url::Url::parse(&access.url(&authorize_url(&provider, &config.tenant)))
        .map_err(|_| AppError::internal("bad provider URL"))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &redirect_uri(&state, &provider))
            .append_pair("response_type", "code")
            .append_pair("scope", scope(&provider))
            .append_pair("state", &oauth_state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if provider == "google" {
            q.append_pair("prompt", "select_account");
        }
        if provider == "microsoft" {
            q.append_pair("response_mode", "query");
            q.append_pair("prompt", "select_account");
        }
    }
    // Lax so the provider's top-level redirect back carries it; bound to the
    // callback path and short-lived. It ties the state to this browser.
    let cookie = Cookie::build((STATE_COOKIE, oauth_state))
        .path("/api/v1/oauth")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(state.config.public_url.starts_with("https://"))
        .build();
    Ok((jar.add(cookie), Redirect::to(url.as_str())).into_response())
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

pub struct ProviderIdentity {
    pub subject: String,
    pub email: String,
    /// The provider has checked the address, now or in the past.
    pub email_verified: bool,
    /// The provider speaks for the address today, so an account that already
    /// uses it belongs to this person. Implies `email_verified`.
    pub owns_email: bool,
}

/// `GET /api/v1/oauth/{provider}/callback`
pub async fn callback(
    State(state): State<SharedState>,
    Extension(access): Extension<ProviderAccess>,
    Path(provider): Path<String>,
    Query(query): Query<CallbackQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
) -> ApiResult<Response> {
    if !valid_provider(&provider) {
        return Err(AppError::not_found("unknown sign-in provider"));
    }
    let cookie_state = jar.get(STATE_COOKIE).map(|c| c.value().to_string());
    let jar = jar.remove(Cookie::build(STATE_COOKIE).path("/api/v1/oauth"));
    if query.error.is_some() {
        return Ok((jar, error_redirect("cancelled")).into_response());
    }
    let (Some(code), Some(oauth_state)) = (query.code, query.state) else {
        return Ok((jar, error_redirect("bad_request")).into_response());
    };
    if cookie_state.as_deref() != Some(oauth_state.as_str()) {
        return Ok((jar, error_redirect("state_mismatch")).into_response());
    }
    let row: Option<StateRow> = sqlx::query_as(
        "DELETE FROM oauth_states WHERE state_hash = $1 \
         RETURNING provider, pkce_verifier, link_user_id, link_session_hash, return_hash, expires_at, reauthenticate",
    )
    .bind(token_hash(&oauth_state))
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
        return Ok((jar, error_redirect("state_mismatch")).into_response());
    };
    if row.provider != provider || row.expires_at < now() {
        return Ok((jar, error_redirect("expired")).into_response());
    }
    let config = match load_provider(&state, &provider).await {
        Ok(config) => config,
        Err(_) => return Ok((jar, error_redirect("provider_unavailable")).into_response()),
    };
    let identity = match fetch_identity(&state, &access, &provider, &config, &code, &row.pkce_verifier).await {
        Ok(identity) => identity,
        Err(err) => {
            tracing::warn!(%provider, error = %err, "provider sign-in failed");
            return Ok((jar, error_redirect("provider_failed")).into_response());
        }
    };
    let (ip, user_agent) = client_meta(&headers, &addr);
    let linking = row.link_user_id.is_some() && !row.reauthenticate;
    let link = row.link_user_id.map(|user_id| LinkRequest {
        user_id,
        session_hash: row.link_session_hash.unwrap_or_default(),
        reauthenticate: row.reauthenticate,
    });
    let replaced = jar.get(SESSION_COOKIE).map(|cookie| cookie.value().to_string());

    let (user_id, session) = match settle(&state, &provider, &identity, link, replaced).await? {
        Outcome::Accepted { user_id, session } => (user_id, session),
        Outcome::Refused(code) => return Ok((jar, error_redirect(code)).into_response()),
        Outcome::Disabled { user_id } => {
            record_login(&state.db, &user_id, &provider, false, &ip, &user_agent).await?;
            return Ok((jar, error_redirect("disabled")).into_response());
        }
    };
    if identity.email_verified {
        sync_bootstrap_admins(&state.db, &state.config).await?;
    }
    let jar = match session {
        Some((token, csrf)) => {
            let (session, csrf) = session_cookies(&state, &token, &csrf);
            jar.add(session).add(csrf)
        }
        None => jar,
    };
    if linking {
        return Ok((jar, Redirect::to(&format!("/#linked={provider}"))).into_response());
    }
    record_login(&state.db, &user_id, &provider, true, &ip, &user_agent).await?;
    let target = if row.reauthenticate {
        "/#/account".to_string()
    } else if row.return_hash.is_empty() {
        "/#signed-in".to_string()
    } else {
        format!("/#{}", row.return_hash)
    };
    Ok((jar, Redirect::to(&target)).into_response())
}

#[derive(sqlx::FromRow)]
struct StateRow {
    provider: String,
    pkce_verifier: String,
    link_user_id: Option<String>,
    link_session_hash: Option<String>,
    reauthenticate: bool,
    return_hash: String,
    expires_at: i64,
}

/// A link asked for on the account page, and the session that asked.
struct LinkRequest {
    reauthenticate: bool,
    user_id: String,
    session_hash: String,
}

enum Outcome {
    /// `session` holds the new session and CSRF tokens. A link that leaves
    /// the browser's own session alone has none.
    Accepted {
        user_id: String,
        session: Option<(String, String)>,
    },
    /// Turned down with a code the account page explains.
    Refused(&'static str),
    Disabled {
        user_id: String,
    },
}

/// Something else changed the account or the link at the same moment. The page
/// answers with its "didn't complete, try again" message.
const INTERRUPTED: Outcome = Outcome::Refused("interrupted");

#[derive(sqlx::FromRow)]
struct Account {
    id: String,
    email: String,
    email_verified_at: Option<i64>,
    disabled_at: Option<i64>,
    is_managed: bool,
}

/// Read an account by `id` or `email` and lock it for the rest of the
/// transaction, like [`crate::accounts::lock_sign_in_methods`].
async fn lock_account(
    tx: &mut sqlx::PgConnection,
    column: &'static str,
    value: &str,
) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(&format!(
        "SELECT id, email, email_verified_at, disabled_at, is_managed FROM users WHERE {column} = $1 FOR UPDATE"
    ))
    .bind(value)
    .fetch_optional(tx)
    .await
}

/// The account this provider identity is linked to.
async fn linked_account(
    tx: &mut sqlx::PgConnection,
    provider: &str,
    subject: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT user_id FROM oauth_identities WHERE provider = $1 AND subject = $2")
        .bind(provider)
        .bind(subject)
        .fetch_optional(tx)
        .await
}

/// Decide which account a provider identity belongs to, link it if it is new,
/// and open the session, all in one transaction.
async fn settle(
    state: &SharedState,
    provider: &str,
    identity: &ProviderIdentity,
    link: Option<LinkRequest>,
    replaced_session: Option<String>,
) -> ApiResult<Outcome> {
    let ts = now();
    let mut tx = state.db.begin().await?;
    let owner = linked_account(&mut tx, provider, &identity.subject).await?;
    let found = match (&link, &owner) {
        (Some(link), _) => lock_account(&mut tx, "id", &link.user_id).await?,
        (None, Some(owner)) => lock_account(&mut tx, "id", owner).await?,
        (None, None) => lock_account(&mut tx, "email", &identity.email).await?,
    };
    // Waiting for the lock may have let another request change the link.
    if linked_account(&mut tx, provider, &identity.subject).await? != owner {
        return Ok(INTERRUPTED);
    }

    let account = match (found, &link) {
        (Some(account), Some(link)) => {
            // Signing out, a reset or a takeover ends the session and with it
            // any link it left unfinished.
            if !still_signed_in(&mut tx, &account.id, &link.session_hash).await? {
                return Ok(Outcome::Refused("login_required"));
            }
            if link.reauthenticate && owner.as_deref() != Some(&account.id) {
                return Ok(Outcome::Refused("interrupted"));
            }
            if owner.as_ref().is_some_and(|owner| *owner != account.id) {
                return Ok(Outcome::Refused("already_linked"));
            }
            account
        }
        (Some(account), None) => {
            if owner.is_none() && account.is_managed {
                return Ok(Outcome::Refused("bad_request"));
            }
            if owner.is_none() && !identity.owns_email {
                return Ok(Outcome::Refused("email_unverified"));
            }
            account
        }
        (None, None) if owner.is_none() => {
            match create_account(&mut tx, identity, ts).await? {
                Some(account) => account,
                None => return Ok(INTERRUPTED),
            }
        }
        (None, _) => return Ok(INTERRUPTED),
    };
    if account.disabled_at.is_some() {
        return Ok(Outcome::Disabled { user_id: account.id });
    }

    let confirms = account.email_verified_at.is_none()
        && identity.email_verified
        && identity.email == account.email;
    let takes_over = confirms && owner.is_none();
    if takes_over {
        remove_unconfirmed_sign_in(&mut tx, &account.id).await?;
    }
    if confirms {
        sqlx::query("UPDATE users SET email_verified_at = $1 WHERE id = $2")
            .bind(ts)
            .bind(&account.id)
            .execute(&mut *tx)
            .await?;
    }
    // Only this account's row is locked, so the same identity can still be
    // linked elsewhere at this moment. Then nothing here is kept.
    let linked = sqlx::query(
        "INSERT INTO oauth_identities (provider, subject, user_id, email, created_at, last_used_at) \
         VALUES ($1, $2, $3, $4, $5, $5) ON CONFLICT (provider, subject) \
         DO UPDATE SET last_used_at = excluded.last_used_at WHERE oauth_identities.user_id = excluded.user_id",
    )
    .bind(provider)
    .bind(&identity.subject)
    .bind(&account.id)
    .bind(&identity.email)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    if linked.rows_affected() == 0 {
        return Ok(INTERRUPTED);
    }
    // A takeover also signed out the browser that asked for the link.
    let session = if let Some(request) = link.as_ref().filter(|l| l.reauthenticate) {
        // A Strict session cookie is absent on the provider callback. Rotate
        // the exact session that started the flow, even on a cross-site return.
        let removed = sqlx::query("DELETE FROM sessions WHERE token_hash = $1 AND user_id = $2")
            .bind(&request.session_hash).bind(&account.id).execute(&mut *tx).await?;
        if removed.rows_affected() != 1 {
            return Ok(INTERRUPTED);
        }
        Some(insert_session(&mut tx, state, &account.id, None).await?)
    } else if link.is_none() || takes_over {
        Some(insert_session(&mut tx, state, &account.id, replaced_session.as_deref()).await?)
    } else {
        None
    };
    tx.commit().await?;
    if takes_over {
        tracing::info!(user_id = %account.id, %provider, "email confirmed by a provider; earlier sign-in methods removed");
    }
    Ok(Outcome::Accepted {
        user_id: account.id,
        session,
    })
}

/// A new account for a provider identity, without a password. `None` when the
/// email was registered at the same moment.
async fn create_account(
    tx: &mut sqlx::PgConnection,
    identity: &ProviderIdentity,
    ts: i64,
) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(
        "INSERT INTO users (id, email, password_hash, email_verified_at, created_at, has_password) \
         VALUES ($1, $2, $3, $4, $5, FALSE) ON CONFLICT (email) DO NOTHING \
         RETURNING id, email, email_verified_at, disabled_at, is_managed",
    )
    .bind(new_id())
    .bind(&identity.email)
    .bind(token_hash(&generate_token()))
    .bind(identity.email_verified.then_some(ts))
    .bind(ts)
    .fetch_optional(tx)
    .await
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
}

async fn fetch_identity(
    state: &SharedState,
    access: &ProviderAccess,
    provider: &str,
    config: &ProviderConfig,
    code: &str,
    verifier: &str,
) -> Result<ProviderIdentity, String> {
    let http = &state.http;
    let redirect = redirect_uri(state, provider);
    let token: TokenResponse = http
        .post(access.url(&token_url(provider, &config.tenant)).as_ref())
        .header("accept", "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
            ("client_id", config.client_id.as_str()),
            ("client_secret", config.client_secret.as_str()),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let token = token
        .access_token
        .ok_or_else(|| token.error.unwrap_or_else(|| "no access token".into()))?;
    let get = |url: &'static str| get_json(http, access.url(url), &token);
    let identity = match provider {
        "google" => {
            let info = get("https://openidconnect.googleapis.com/v1/userinfo").await?;
            let email = json_str(&info, "email")?.trim().to_lowercase();
            let verified = info["email_verified"].as_bool().unwrap_or(false);
            let workspace = info["hd"].as_str().is_some_and(|domain| !domain.is_empty());
            // Google's own rule. It checked any other address once, but the
            // address may have changed hands since.
            // https://developers.google.com/identity/sign-in/web/backend-auth
            let owns_email = email.ends_with("@gmail.com") || (verified && workspace);
            ProviderIdentity {
                subject: json_str(&info, "sub")?,
                email,
                email_verified: verified || owns_email,
                owns_email,
            }
        }
        "microsoft" => {
            let info = get("https://graph.microsoft.com/oidc/userinfo").await?;
            let email = match info["email"].as_str() {
                Some(email) if !email.is_empty() => email.to_string(),
                _ => {
                    let me = get("https://graph.microsoft.com/v1.0/me").await?;
                    me["mail"]
                        .as_str()
                        .or_else(|| me["userPrincipalName"].as_str())
                        .ok_or("Microsoft account has no email")?
                        .to_string()
                }
            };
            // Microsoft does not assert email ownership, so its address
            // never auto-links to an existing account.
            ProviderIdentity {
                subject: json_str(&info, "sub")?,
                email,
                email_verified: false,
                owns_email: false,
            }
        }
        _ => {
            let user = get("https://api.github.com/user").await?;
            let emails = get("https://api.github.com/user/emails").await?;
            let list = emails.as_array().cloned().unwrap_or_default();
            let pick = list
                .iter()
                .find(|e| e["primary"].as_bool() == Some(true) && e["verified"].as_bool() == Some(true))
                .or_else(|| list.iter().find(|e| e["verified"].as_bool() == Some(true)))
                .ok_or("GitHub account has no verified email")?;
            ProviderIdentity {
                subject: user["id"]
                    .as_i64()
                    .map(|id| id.to_string())
                    .ok_or("GitHub user has no id")?,
                email: json_str(pick, "email")?,
                email_verified: true,
                owns_email: true,
            }
        }
    };
    Ok(ProviderIdentity {
        email: identity.email.trim().to_lowercase(),
        ..identity
    })
}

async fn get_json(http: &reqwest::Client, url: Cow<'_, str>, token: &str) -> Result<serde_json::Value, String> {
    let response = http
        .get(url.as_ref())
        .bearer_auth(token)
        .header("accept", "application/json")
        .header("user-agent", "swarm-rendezvous")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("{url} returned {}", response.status()));
    }
    response.json().await.map_err(|e| e.to_string())
}

fn json_str(value: &serde_json::Value, key: &str) -> Result<String, String> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("provider response missing {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_desktop_deep_links_survive_the_round_trip() {
        let id = "ab".repeat(16);
        assert_eq!(sanitize_return(&format!("desktop={id}")), format!("desktop={id}"));
        assert_eq!(sanitize_return("desktop=../../evil"), "");
        assert_eq!(sanitize_return("https://evil.example"), "");
    }

    #[test]
    fn tenant_validation() {
        assert!(valid_tenant("common"));
        assert!(valid_tenant("contoso.onmicrosoft.com"));
        assert!(!valid_tenant("a/b"));
        assert!(!valid_tenant(""));
    }
}

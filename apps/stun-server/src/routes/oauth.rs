//! Sign-in with Google, Microsoft, and GitHub (OAuth 2.0 authorization code
//! flow with PKCE). Administrators configure each provider's client ID and
//! secret in the admin page; secrets are stored encrypted (`crypto.rs`).
//!
//! Account matching: a provider identity already linked to an account signs
//! into it. Otherwise, if the provider confirms the email is verified and an
//! account with that email exists, the identity is linked to it. An
//! unverified provider email that matches an existing account is refused;
//! the person signs in with their password and links the provider from the
//! account page instead. New emails create a new account.
//!
//! The identity is read from each provider's user-info API with the access
//! token returned straight from its token endpoint over TLS, so no ID-token
//! signature validation (JWKS) is needed.

use crate::accounts::{client_meta, record_login, sync_bootstrap_admins};
use crate::authn::session_user;
use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::routes::auth::start_session;
use crate::security::{generate_token, new_id, token_hash};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;

pub const PROVIDERS: [&str; 3] = ["google", "microsoft", "github"];
const STATE_COOKIE: &str = "swarm_oauth";
const STATE_TTL_SECS: i64 = 600;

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
    Path(provider): Path<String>,
    Query(query): Query<StartQuery>,
    jar: CookieJar,
) -> ApiResult<Response> {
    if !valid_provider(&provider) {
        return Err(AppError::not_found("unknown sign-in provider"));
    }
    let config = match load_provider(&state, &provider).await {
        Ok(config) => config,
        Err(_) => return Ok(error_redirect("provider_unavailable")),
    };
    let link_user_id = if query.mode.as_deref() == Some("link") {
        match session_user(&state, &jar).await? {
            Some(user) => Some(user.user_id),
            None => return Ok(error_redirect("login_required")),
        }
    } else {
        None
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
        "INSERT INTO oauth_states (state_hash, provider, pkce_verifier, link_user_id, return_hash, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(token_hash(&oauth_state))
    .bind(&provider)
    .bind(&verifier)
    .bind(&link_user_id)
    .bind(sanitize_return(query.return_to.as_deref().unwrap_or("")))
    .bind(ts + STATE_TTL_SECS)
    .execute(&state.db)
    .await?;

    let mut url = url::Url::parse(&authorize_url(&provider, &config.tenant))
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
    pub email_verified: bool,
}

/// `GET /api/v1/oauth/{provider}/callback`
pub async fn callback(
    State(state): State<SharedState>,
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
    let row: Option<(String, String, Option<String>, String, i64)> = sqlx::query_as(
        "DELETE FROM oauth_states WHERE state_hash = $1 \
         RETURNING provider, pkce_verifier, link_user_id, return_hash, expires_at",
    )
    .bind(token_hash(&oauth_state))
    .fetch_optional(&state.db)
    .await?;
    let Some((state_provider, verifier, link_user_id, return_hash, expires_at)) = row else {
        return Ok((jar, error_redirect("state_mismatch")).into_response());
    };
    if state_provider != provider || expires_at < now() {
        return Ok((jar, error_redirect("expired")).into_response());
    }
    let config = match load_provider(&state, &provider).await {
        Ok(config) => config,
        Err(_) => return Ok((jar, error_redirect("provider_unavailable")).into_response()),
    };
    let identity = match fetch_identity(&state, &provider, &config, &code, &verifier).await {
        Ok(identity) => identity,
        Err(err) => {
            tracing::warn!(%provider, error = %err, "provider sign-in failed");
            return Ok((jar, error_redirect("provider_failed")).into_response());
        }
    };
    let (ip, user_agent) = client_meta(&headers, &addr);
    let ts = now();

    let existing: Option<String> = sqlx::query_scalar(
        "SELECT user_id FROM oauth_identities WHERE provider = $1 AND subject = $2",
    )
    .bind(&provider)
    .bind(&identity.subject)
    .fetch_optional(&state.db)
    .await?;

    if let Some(link_user) = link_user_id {
        if let Some(owner) = &existing {
            if *owner != link_user {
                return Ok((jar, error_redirect("already_linked")).into_response());
            }
        } else {
            insert_identity(&state, &provider, &identity, &link_user).await?;
        }
        return Ok((jar, Redirect::to(&format!("/#linked={provider}"))).into_response());
    }

    let user_id = match existing {
        Some(user_id) => user_id,
        None => {
            let by_email: Option<(String, bool)> =
                sqlx::query_as("SELECT id, is_managed FROM users WHERE email = $1")
                    .bind(&identity.email)
                    .fetch_optional(&state.db)
                    .await?;
            match by_email {
                Some((_, true)) => return Ok((jar, error_redirect("bad_request")).into_response()),
                Some((user_id, false)) if identity.email_verified => {
                    insert_identity(&state, &provider, &identity, &user_id).await?;
                    user_id
                }
                Some(_) => {
                    return Ok((jar, error_redirect("email_unverified")).into_response());
                }
                None => {
                    let user_id = new_id();
                    sqlx::query(
                        "INSERT INTO users (id, email, password_hash, email_verified_at, created_at, has_password) \
                         VALUES ($1, $2, $3, $4, $5, FALSE)",
                    )
                    .bind(&user_id)
                    .bind(&identity.email)
                    .bind(token_hash(&generate_token()))
                    .bind(identity.email_verified.then_some(ts))
                    .bind(ts)
                    .execute(&state.db)
                    .await?;
                    insert_identity(&state, &provider, &identity, &user_id).await?;
                    sync_bootstrap_admins(&state.db, &state.config).await?;
                    user_id
                }
            }
        }
    };
    sqlx::query("UPDATE oauth_identities SET last_used_at = $1 WHERE provider = $2 AND subject = $3")
        .bind(ts)
        .bind(&provider)
        .bind(&identity.subject)
        .execute(&state.db)
        .await?;
    let disabled: Option<i64> = sqlx::query_scalar("SELECT disabled_at FROM users WHERE id = $1")
        .bind(&user_id)
        .fetch_one(&state.db)
        .await?;
    if disabled.is_some() {
        record_login(&state.db, &user_id, &provider, false, &ip, &user_agent).await?;
        return Ok((jar, error_redirect("disabled")).into_response());
    }
    // A provider that verified the email also verifies the account.
    if identity.email_verified {
        sqlx::query(
            "UPDATE users SET email_verified_at = $1 WHERE id = $2 AND email_verified_at IS NULL AND email = $3",
        )
        .bind(ts)
        .bind(&user_id)
        .bind(&identity.email)
        .execute(&state.db)
        .await?;
        sync_bootstrap_admins(&state.db, &state.config).await?;
    }
    record_login(&state.db, &user_id, &provider, true, &ip, &user_agent).await?;
    let jar = start_session(&state, jar, &user_id).await?;
    let target = if return_hash.is_empty() {
        "/#signed-in".to_string()
    } else {
        format!("/#{return_hash}")
    };
    Ok((jar, Redirect::to(&target)).into_response())
}

async fn insert_identity(
    state: &SharedState,
    provider: &str,
    identity: &ProviderIdentity,
    user_id: &str,
) -> ApiResult<()> {
    let ts = now();
    sqlx::query(
        "INSERT INTO oauth_identities (provider, subject, user_id, email, created_at, last_used_at) \
         VALUES ($1, $2, $3, $4, $5, $5) ON CONFLICT (provider, subject) DO NOTHING",
    )
    .bind(provider)
    .bind(&identity.subject)
    .bind(user_id)
    .bind(&identity.email)
    .bind(ts)
    .execute(&state.db)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
}

async fn fetch_identity(
    state: &SharedState,
    provider: &str,
    config: &ProviderConfig,
    code: &str,
    verifier: &str,
) -> Result<ProviderIdentity, String> {
    let http = &state.http;
    let redirect = redirect_uri(state, provider);
    let token: TokenResponse = http
        .post(token_url(provider, &config.tenant))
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
    let access = token
        .access_token
        .ok_or_else(|| token.error.unwrap_or_else(|| "no access token".into()))?;
    let identity = match provider {
        "google" => {
            let info: serde_json::Value = get_json(http, "https://openidconnect.googleapis.com/v1/userinfo", &access).await?;
            ProviderIdentity {
                subject: json_str(&info, "sub")?,
                email: json_str(&info, "email")?,
                email_verified: info["email_verified"].as_bool().unwrap_or(false),
            }
        }
        "microsoft" => {
            let info: serde_json::Value = get_json(http, "https://graph.microsoft.com/oidc/userinfo", &access).await?;
            let email = match info["email"].as_str() {
                Some(email) if !email.is_empty() => email.to_string(),
                _ => {
                    let me: serde_json::Value =
                        get_json(http, "https://graph.microsoft.com/v1.0/me", &access).await?;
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
            }
        }
        _ => {
            let user: serde_json::Value = get_json(http, "https://api.github.com/user", &access).await?;
            let emails: serde_json::Value =
                get_json(http, "https://api.github.com/user/emails", &access).await?;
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
            }
        }
    };
    Ok(ProviderIdentity {
        email: identity.email.trim().to_lowercase(),
        ..identity
    })
}

async fn get_json(http: &reqwest::Client, url: &str, token: &str) -> Result<serde_json::Value, String> {
    let response = http
        .get(url)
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

//! Account-owned server management. A short-lived browser link joins two
//! existing trust paths: a media server's managed claim and a verified user.

use crate::authn::{require_csrf, require_session};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::security::{generate_token, new_id, token_hash, AllocationLimiter};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{header::AUTHORIZATION, HeaderMap, StatusCode};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

mod admin;
pub(super) mod pairing;
mod telemetry;

const ENROLLMENT_TTL: i64 = 900;
const MAX_SERVERS: i64 = 64;
const ONLINE_WINDOW: i64 = 180;

#[derive(Clone)]
pub(super) struct PlatformState {
    app: SharedState,
    telemetry: PgPool,
    enrollment_limit: Arc<AllocationLimiter>,
    telemetry_limit: Arc<AllocationLimiter>,
    lookup_limit: Arc<AllocationLimiter>,
    admin: Option<Arc<admin::Credentials>>,
}

pub(super) fn router(app: SharedState, telemetry: PgPool) -> Router<SharedState> {
    let state = PlatformState {
        app,
        telemetry,
        enrollment_limit: Arc::new(AllocationLimiter::strict(20, Duration::from_secs(60))),
        telemetry_limit: Arc::new(AllocationLimiter::strict(240, Duration::from_secs(60))),
        lookup_limit: Arc::new(AllocationLimiter::strict(30, Duration::from_secs(60))),
        admin: admin::Credentials::from_env().map(Arc::new),
    };
    Router::new()
        .route("/enrollments", post(start_enrollment))
        .route("/enrollments/claim", post(claim_enrollment))
        .route("/heartbeat", post(heartbeat))
        .route("/website-approval", put(pairing::set_setting))
        .route("/activations/lookup", post(pairing::lookup))
        .route("/activations/approve", post(pairing::approve))
        .route("/telemetry", post(telemetry::ingest))
        .route("/preferences", get(preferences).put(set_preferences))
        .route("/servers", get(list_servers))
        .route("/servers/{id}", put(rename_server).delete(remove_server))
        .route("/servers/{id}/devices", get(list_devices))
        .route("/servers/{id}/statistics", get(server_statistics))
        .route("/servers/{id}/devices/{device}", delete(remove_device))
        .merge(admin::router())
        .layer(DefaultBodyLimit::max(8192))
        .with_state(state)
}

pub fn spawn_maintenance(pool: PgPool) {
    tokio::spawn(async move {
        loop {
            if telemetry::maintain(&pool, now()).await.is_err() {
                tracing::warn!("platform retention job failed");
            }
            tokio::time::sleep(Duration::from_secs(600)).await;
        }
    });
}

pub(super) fn valid_hex(input: &str, length: usize) -> bool {
    input.len() == length
        && input
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn bearer_hash(headers: &HeaderMap) -> ApiResult<String> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "))
        .filter(|token| valid_hex(token, 64))
        .ok_or_else(|| AppError::unauthorized("server credential required"))?;
    Ok(token_hash(token))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollmentRequest {
    swarm_id: String,
    claim_token: String,
    credential_hash: String,
}

#[derive(Serialize)]
struct EnrollmentLink {
    token: String,
}

async fn start_enrollment(
    State(state): State<PlatformState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(request): Json<EnrollmentRequest>,
) -> ApiResult<Json<EnrollmentLink>> {
    if !state.enrollment_limit.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    if !valid_hex(&request.swarm_id, 64)
        || !valid_hex(&request.claim_token, 64)
        || !valid_hex(&request.credential_hash, 64)
    {
        return Err(AppError::bad_request(
            "invalid_enrollment",
            "invalid server enrollment",
        ));
    }
    let token = generate_token();
    let changed = sqlx::query(
        "INSERT INTO server_enrollments (swarm_id, link_hash, credential_hash, expires_at)
         SELECT swarm_id, $1, $2, $3 FROM managed_swarm_owners
         WHERE swarm_id = $4 AND claim_token_hash = $5
         ON CONFLICT (swarm_id) DO UPDATE SET link_hash = excluded.link_hash,
             credential_hash = excluded.credential_hash, expires_at = excluded.expires_at",
    )
    .bind(token_hash(&token))
    .bind(request.credential_hash)
    .bind(now() + ENROLLMENT_TTL)
    .bind(request.swarm_id)
    .bind(token_hash(&request.claim_token))
    .execute(&state.app.db)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(AppError::unauthorized("managed server claim is invalid"));
    }
    Ok(Json(EnrollmentLink { token }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnrollmentClaim {
    token: String,
}

async fn claim_enrollment(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<EnrollmentClaim>,
) -> ApiResult<Json<Server>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    if !valid_hex(&request.token, 64) {
        return Err(AppError::bad_request(
            "invalid_enrollment",
            "server link is invalid",
        ));
    }
    let mut tx = state.app.db.begin().await?;
    // This write locks the account until commit, serializing enrollment
    // limits with claims and account deletion on either database.
    let verified = sqlx::query(
        "UPDATE users SET email_verified_at = email_verified_at
         WHERE id = $1 AND email_verified_at IS NOT NULL",
    )
    .bind(&user.user_id)
    .execute(&mut *tx)
    .await?;
    if verified.rows_affected() == 0 {
        return Err(AppError::forbidden(
            "verify your email before linking a server",
        ));
    }

    let (swarm_id, credential_hash): (String, String) = sqlx::query_as(
        "DELETE FROM server_enrollments WHERE link_hash = $1 AND expires_at > $2
         RETURNING swarm_id, credential_hash",
    )
    .bind(token_hash(&request.token))
    .bind(now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::not_found("server link expired or already used"))?;
    let current: Option<(String,)> =
        sqlx::query_as("SELECT owner_user_id FROM media_servers WHERE swarm_id = $1")
            .bind(&swarm_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some((owner,)) = current {
        if owner != user.user_id {
            return Err(AppError::forbidden(
                "this server already belongs to another account",
            ));
        }
    } else {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM media_servers WHERE owner_user_id = $1")
                .bind(&user.user_id)
                .fetch_one(&mut *tx)
                .await?;
        if count >= MAX_SERVERS {
            return Err(AppError::forbidden(
                "this account has reached its server limit",
            ));
        }
    }
    let server = sqlx::query_as(
        "INSERT INTO media_servers
         (id, swarm_id, owner_user_id, name, credential_hash, platform, app_version, registered_at)
         SELECT $1, m.swarm_id, $2, s.name, $3,
           CASE WHEN d.platform IN ('macos','linux','windows') THEN d.platform ELSE 'other' END,
           'unknown', $4
         FROM managed_swarm_owners m JOIN swarms s ON s.id = m.swarm_id
         JOIN devices d ON d.id = m.owner_device_id WHERE m.swarm_id = $5
         ON CONFLICT (swarm_id) DO UPDATE SET credential_hash = excluded.credential_hash
         WHERE media_servers.owner_user_id = excluded.owner_user_id
         RETURNING id, name, platform, app_version, registered_at, heartbeat_at, website_approval",
    )
    .bind(new_id())
    .bind(&user.user_id)
    .bind(credential_hash)
    .bind(now())
    .bind(&swarm_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::forbidden("server enrollment is no longer available"))?;
    tx.commit().await?;
    Ok(Json(server))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Heartbeat {
    app_version: String,
}

#[derive(Serialize)]
struct HeartbeatStatus {
    server_id: String,
    analytics: bool,
    connection_reports: bool,
    website_approval: bool,
}

async fn heartbeat(
    State(state): State<PlatformState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<Heartbeat>,
) -> ApiResult<Json<HeartbeatStatus>> {
    if !state.telemetry_limit.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let hash = bearer_hash(&headers)?;
    if !valid_version(&request.app_version) {
        return Err(AppError::bad_request(
            "invalid_version",
            "invalid app version",
        ));
    }
    let (server_id, owner, website_approval): (String, String, bool) = sqlx::query_as(
        "UPDATE media_servers SET heartbeat_at = $1, app_version = $2
         WHERE credential_hash = $3 RETURNING id, owner_user_id, website_approval",
    )
    .bind(now())
    .bind(request.app_version)
    .bind(&hash)
    .fetch_optional(&state.app.db)
    .await?
    .ok_or_else(|| AppError::unauthorized("server credential is inactive"))?;
    let analytics = read_preference(&state.app.db, &owner).await?;
    if let Some(count) = headers
        .get("x-swarm-quic-connections")
        .and_then(|header| header.to_str().ok())
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|_| analytics)
    {
        if telemetry::record_quic_count(&state.telemetry, &owner, &server_id, &hash, count)
            .await
            .is_err()
        {
            tracing::warn!("could not record optional connection count");
        }
    }
    Ok(Json(HeartbeatStatus {
        server_id,
        analytics,
        connection_reports: true,
        website_approval,
    }))
}

fn valid_version(version: &str) -> bool {
    // Only ship numeric release components. Build metadata is free-form and
    // can carry identifying data, so it is excluded from this contract.
    version.len() <= 24
        && version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

#[derive(Serialize, sqlx::FromRow)]
struct Server {
    id: String,
    name: String,
    platform: String,
    app_version: String,
    registered_at: i64,
    heartbeat_at: Option<i64>,
    website_approval: bool,
}

async fn list_servers(
    State(state): State<PlatformState>,
    jar: CookieJar,
) -> ApiResult<Json<Vec<Server>>> {
    let user = require_session(&state.app, &jar).await?;
    let servers = sqlx::query_as(
        "SELECT id, name, platform, app_version, registered_at, heartbeat_at, website_approval
         FROM media_servers WHERE owner_user_id = $1 ORDER BY registered_at, id",
    )
    .bind(&user.user_id)
    .fetch_all(&state.app.db)
    .await?;
    Ok(Json(servers))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerName {
    name: String,
}

async fn rename_server(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(request): Json<ServerName>,
) -> ApiResult<StatusCode> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    let name = request.name.trim();
    if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request(
            "invalid_name",
            "enter a name of 1 to 64 bytes",
        ));
    }
    let result =
        sqlx::query("UPDATE media_servers SET name = $1 WHERE id = $2 AND owner_user_id = $3")
            .bind(name)
            .bind(id)
            .bind(user.user_id)
            .execute(&state.app.db)
            .await?;
    modified(result.rows_affected())
}

async fn remove_server(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    let mut tx = state.app.db.begin().await?;
    sqlx::query("UPDATE users SET password_hash = password_hash WHERE id = $1")
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    let swarm: Option<String> = sqlx::query_scalar(
        "DELETE FROM media_servers WHERE id = $1 AND owner_user_id = $2 RETURNING swarm_id",
    )
    .bind(id)
    .bind(user.user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let swarm = swarm.ok_or_else(|| AppError::not_found("server not found"))?;
    sqlx::query("DELETE FROM server_enrollments WHERE swarm_id = $1")
        .bind(swarm)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Device {
    id: String,
    name: String,
    platform: String,
    joined_at: i64,
    last_seen_at: Option<i64>,
    online: bool,
}

async fn list_devices(
    State(state): State<PlatformState>,
    jar: CookieJar,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Device>>> {
    let user = require_session(&state.app, &jar).await?;
    let rows: Vec<(String, String, String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT d.id, d.name, d.platform, sd.joined_at, d.last_seen_at
         FROM media_servers m JOIN swarm_devices sd ON sd.swarm_id = m.swarm_id
         JOIN devices d ON d.id = sd.device_id
         JOIN managed_swarm_owners owner ON owner.swarm_id = m.swarm_id
         WHERE m.id = $1 AND m.owner_user_id = $2 AND d.id <> owner.owner_device_id
         AND d.revoked_at IS NULL
         UNION ALL
         SELECT $3 || a.device_id, a.device_name, a.platform, a.approved_at, l.last_seen_at
         FROM website_approvals a JOIN media_servers m ON a.server_id = m.id
         JOIN managed_swarm_owners owner ON owner.swarm_id = m.swarm_id
         LEFT JOIN lan_clients l ON l.server_device_id = owner.owner_device_id AND l.client_key = a.device_id
         WHERE m.id = $1 AND m.owner_user_id = $2 AND a.local_pairing AND a.removed_at IS NULL
           AND a.device_id <> ''
         ORDER BY 4",
    )
    .bind(id)
    .bind(user.user_id)
    .bind(pairing::LOCAL_PREFIX)
    .fetch_all(&state.app.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, name, platform, joined_at, last_seen_at)| Device {
                // A home device has no session with the service. Its server
                // reports when it last connected.
                online: state.app.hub.is_online(&id)
                    || id.starts_with(pairing::LOCAL_PREFIX)
                        && last_seen_at.is_some_and(|ts| ts >= now() - ONLINE_WINDOW),
                id,
                name,
                platform,
                joined_at,
                last_seen_at,
            })
            .collect(),
    ))
}

#[derive(Serialize, sqlx::FromRow)]
struct ServerStatistics {
    connections: i64,
    duration_seconds: i64,
}

async fn server_statistics(
    State(state): State<PlatformState>,
    jar: CookieJar,
    Path(id): Path<String>,
) -> ApiResult<Json<ServerStatistics>> {
    let user = require_session(&state.app, &jar).await?;
    let row = sqlx::query_as(
        "SELECT COUNT(e.event_id) AS connections,
         CAST(COALESCE(SUM(e.duration_seconds), 0) AS BIGINT) AS duration_seconds
         FROM media_servers m LEFT JOIN connection_events e ON e.server_id = m.id AND e.occurred_at >= $1
         WHERE m.id = $2 AND m.owner_user_id = $3 GROUP BY m.id",
    ).bind(now() - 7 * telemetry::DAY).bind(id).bind(user.user_id)
        .fetch_optional(&state.telemetry).await?
        .ok_or_else(|| AppError::not_found("server not found"))?;
    Ok(Json(row))
}

async fn remove_device(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((id, device)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    if let Some(local) = device.strip_prefix(pairing::LOCAL_PREFIX) {
        return pairing::remove_local(&state, &user.user_id, &id, local).await;
    }
    let result = sqlx::query(
        "DELETE FROM swarm_devices WHERE device_id = $1 AND swarm_id IN (
           SELECT m.swarm_id FROM media_servers m
           JOIN managed_swarm_owners o ON o.swarm_id = m.swarm_id
           WHERE m.id = $2 AND m.owner_user_id = $3 AND o.owner_device_id <> $1
         )",
    )
    .bind(device)
    .bind(id)
    .bind(user.user_id)
    .execute(&state.app.db)
    .await?;
    modified(result.rows_affected())
}

fn modified(rows: u64) -> ApiResult<StatusCode> {
    if rows == 0 {
        return Err(AppError::not_found("resource not found"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    analytics: bool,
}

async fn read_preference(pool: &PgPool, user_id: &str) -> ApiResult<bool> {
    let value: Option<i64> =
        sqlx::query_scalar("SELECT analytics FROM user_preferences WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await?;
    Ok(value == Some(1))
}

async fn preferences(
    State(state): State<PlatformState>,
    jar: CookieJar,
) -> ApiResult<Json<Preferences>> {
    let user = require_session(&state.app, &jar).await?;
    Ok(Json(Preferences {
        analytics: read_preference(&state.app.db, &user.user_id).await?,
    }))
}

async fn set_preferences(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<Preferences>,
) -> ApiResult<StatusCode> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    let mut tx = state.app.db.begin().await?;
    sqlx::query(
        "INSERT INTO user_preferences (user_id, analytics) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET analytics = excluded.analytics",
    )
    .bind(&user.user_id)
    .bind(i64::from(request.analytics))
    .execute(&mut *tx)
    .await?;
    if !request.analytics {
        sqlx::query(
            "DELETE FROM connection_reports WHERE server_id IN
                (SELECT id FROM media_servers WHERE owner_user_id = $1)",
        )
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM server_connection_counts WHERE server_id IN
                (SELECT id FROM media_servers WHERE owner_user_id = $1)",
        )
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM connection_events WHERE server_id IN
                (SELECT id FROM media_servers WHERE owner_user_id = $1)",
        )
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

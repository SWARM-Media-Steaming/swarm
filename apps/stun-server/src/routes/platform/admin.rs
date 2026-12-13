//! Operator sessions are independent of customer identities and require a
//! password and a one-time authenticator code.

use super::{telemetry, telemetry::DAY, PlatformState, ONLINE_WINDOW};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::security::{generate_token, new_id, token_hash, verify_password, AllocationLimiter};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;
use subtle::ConstantTimeEq;

const COOKIE: &str = "swarm_platform_admin";
const SESSION_TTL: i64 = 1800;

pub(super) struct Credentials {
    password_hash: String,
    totp: [u8; 32],
    version: String,
    attempts: AllocationLimiter,
    global_attempts: AllocationLimiter,
}

impl Credentials {
    pub(super) fn from_env() -> Option<Self> {
        let password_hash = std::env::var("SWARM_ADMIN_PASSWORD_HASH").ok()?;
        let secret = std::env::var("SWARM_ADMIN_TOTP_HEX").ok()?;
        let totp = hex::decode(&secret).ok()?.try_into().ok()?;
        if !password_hash.starts_with("$argon2id$") || password_hash.len() > 200 {
            return None;
        }
        Some(Self {
            version: token_hash(&format!("{password_hash}:{secret}")),
            password_hash,
            totp,
            attempts: AllocationLimiter::strict(5, Duration::from_secs(300)),
            global_attempts: AllocationLimiter::strict(30, Duration::from_secs(300)),
        })
    }
}

fn code(secret: &[u8], step: i64) -> String {
    let mut hmac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    hmac.update(&step.to_be_bytes());
    let hash = hmac.finalize().into_bytes();
    let offset = usize::from(hash[31] & 0x0f);
    let value = u32::from_be_bytes(hash[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    format!("{:06}", value % 1_000_000)
}

pub(super) fn router() -> Router<PlatformState> {
    Router::new()
        .route("/admin/login", post(login))
        .route("/admin/logout", post(logout))
        .route("/admin/metrics", get(metrics))
}

fn mutation(headers: &HeaderMap) -> ApiResult<()> {
    if headers
        .get("x-swarm-admin-request")
        .and_then(|value| value.to_str().ok())
        != Some("1")
    {
        return Err(AppError::forbidden("missing admin request header"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    password: String,
    code: String,
}

async fn login(
    State(state): State<PlatformState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<Login>,
) -> ApiResult<(CookieJar, StatusCode)> {
    mutation(&headers)?;
    let credentials = state
        .admin
        .clone()
        .ok_or_else(|| AppError::not_found("admin is disabled"))?;
    if !credentials.attempts.allow(addr.ip())
        || !credentials
            .global_attempts
            .allow(std::net::Ipv4Addr::UNSPECIFIED.into())
    {
        return Err(AppError::too_many_requests());
    }
    let invalid = || AppError::unauthorized("invalid administrator credentials");
    if request.password.len() > 512 || request.code.len() != 6 {
        return Err(invalid());
    }
    let step = now() / 30;
    let matching_step = [step, step - 1, step + 1].into_iter().find(|candidate| {
        bool::from(
            code(&credentials.totp, *candidate)
                .as_bytes()
                .ct_eq(request.code.as_bytes()),
        )
    });
    let hash = credentials.password_hash.clone();
    let password_ok =
        crate::security::password_work(move || verify_password(&request.password, &hash)).await?;
    let matched = matching_step.filter(|_| password_ok).ok_or_else(invalid)?;
    let token = generate_token();
    let mut tx = state.app.db.begin().await?;
    let claimed = sqlx::query(
        "INSERT INTO platform_admin_steps (step) VALUES ($1) ON CONFLICT (step) DO NOTHING",
    )
    .bind(matched)
    .execute(&mut *tx)
    .await?;
    if claimed.rows_affected() == 0 {
        return Err(invalid());
    }
    sqlx::query(
        "INSERT INTO platform_admin_sessions (token_hash, credentials_version, expires_at)
                 VALUES ($1, $2, $3)",
    )
    .bind(token_hash(&token))
    .bind(&credentials.version)
    .bind(now() + SESSION_TTL)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let cookie = Cookie::build((COOKIE, token))
        .path("/api/platform/v1/admin")
        .http_only(true)
        .secure(state.app.config.public_url.starts_with("https://"))
        .same_site(SameSite::Strict)
        .build();
    Ok((jar.add(cookie), StatusCode::NO_CONTENT))
}

async fn logout(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
) -> ApiResult<(CookieJar, StatusCode)> {
    mutation(&headers)?;
    if let Some(cookie) = jar.get(COOKIE) {
        sqlx::query("DELETE FROM platform_admin_sessions WHERE token_hash = $1")
            .bind(token_hash(cookie.value()))
            .execute(&state.app.db)
            .await?;
    }
    Ok((
        jar.remove(Cookie::build(COOKIE).path("/api/platform/v1/admin").build()),
        StatusCode::NO_CONTENT,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    days: Option<i64>,
}

#[derive(Serialize, sqlx::FromRow)]
struct Day {
    day: i64,
    transport: String,
    connections: i64,
    duration_seconds: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct Distribution {
    platform: String,
    app_version: String,
    total: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct DevicePlatform {
    platform: String,
    total: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct Population {
    day: i64,
    accounts: i64,
    servers: i64,
    devices: i64,
    demo_devices: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct ConnectionTotals {
    day: i64,
    direct: i64,
    relayed: i64,
    handshake_failures: i64,
    punch_failures: i64,
    stream_errors: i64,
    bytes: i64,
}

#[derive(Serialize, sqlx::FromRow)]
struct Activity {
    daily: i64,
    weekly: i64,
    monthly: i64,
}

#[derive(Serialize)]
struct Metrics {
    accounts: i64,
    new_accounts: i64,
    servers: i64,
    devices: i64,
    /// Demo TVs, counted apart from `devices`.
    demo_devices: i64,
    online_servers: i64,
    active_servers: Activity,
    active_remote_devices: Activity,
    server_versions: Vec<Distribution>,
    device_platforms: Vec<DevicePlatform>,
    device_versions: Vec<Distribution>,
    population_trend: Vec<Population>,
    connection_reports: Vec<ConnectionTotals>,
    current_quic_connections: Option<i64>,
    peak_connections: Option<i64>,
    connection_trend: Vec<Day>,
}

async fn metrics(
    State(state): State<PlatformState>,
    jar: CookieJar,
    Query(range): Query<Range>,
) -> ApiResult<Json<Metrics>> {
    let config = state
        .admin
        .as_ref()
        .ok_or_else(|| AppError::not_found("admin is disabled"))?;
    let token = jar
        .get(COOKIE)
        .ok_or_else(|| AppError::unauthorized("admin login required"))?;
    let exists: Option<i64> = sqlx::query_scalar(
        "SELECT expires_at FROM platform_admin_sessions
         WHERE token_hash = $1 AND credentials_version = $2 AND expires_at > $3",
    )
    .bind(token_hash(token.value()))
    .bind(&config.version)
    .bind(now())
    .fetch_optional(&state.app.db)
    .await?;
    if exists.is_none() {
        return Err(AppError::unauthorized("admin login required"));
    }
    let days = range.days.unwrap_or(30);
    if !(1..=90).contains(&days) {
        return Err(AppError::bad_request(
            "invalid_range",
            "choose between 1 and 90 days",
        ));
    }
    let ts = now();
    let since = ((ts / DAY) - days + 1) * DAY;
    let (accounts, new_accounts): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(CASE WHEN created_at >= $1 THEN 1 END)
         FROM users WHERE NOT EXISTS (
             SELECT 1 FROM swarms s JOIN managed_swarm_owners m ON s.id = m.swarm_id
             WHERE s.owner_user_id = users.id
         )",
    )
    .bind(since)
    .fetch_one(&state.app.db)
    .await?;
    let (servers, online_servers): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(CASE WHEN heartbeat_at >= $1 THEN 1 END) FROM media_servers",
    )
    .bind(ts - ONLINE_WINDOW)
    .fetch_one(&state.app.db)
    .await?;
    let active_servers = sqlx::query_as(
        "SELECT COUNT(CASE WHEN heartbeat_at >= $1 THEN 1 END) AS daily,
                COUNT(CASE WHEN heartbeat_at >= $2 THEN 1 END) AS weekly,
                COUNT(CASE WHEN heartbeat_at >= $3 THEN 1 END) AS monthly FROM media_servers",
    )
    .bind(ts - DAY)
    .bind(ts - 7 * DAY)
    .bind(ts - 30 * DAY)
    .fetch_one(&state.app.db)
    .await?;
    let platforms: Vec<(String, String, i64, i64, i64, i64)> = sqlx::query_as(
        "WITH remote_devices AS (
             SELECT CASE
                 WHEN d.platform IN ('android-tv', 'fire-tv', 'roku', 'tvos', 'android', 'ios',
                                     'macos', 'windows', 'linux', 'web') THEN d.platform
                 ELSE 'other'
             END AS platform, d.app_version, d.last_seen_at FROM registered_remote_clients d
         )
         SELECT platform, app_version, COUNT(*), COUNT(CASE WHEN last_seen_at >= $1 THEN 1 END),
                COUNT(CASE WHEN last_seen_at >= $2 THEN 1 END),
                COUNT(CASE WHEN last_seen_at >= $3 THEN 1 END)
         FROM remote_devices GROUP BY platform, app_version",
    )
    .bind(ts - DAY)
    .bind(ts - 7 * DAY)
    .bind(ts - 30 * DAY)
    .fetch_all(&state.app.db)
    .await?;
    let mut devices = 0;
    let mut active_remote_devices = Activity {
        daily: 0,
        weekly: 0,
        monthly: 0,
    };
    let mut versions = BTreeMap::new();
    let mut platform_counts = BTreeMap::new();
    for (platform, raw_version, total, daily, weekly, monthly) in platforms {
        devices += total;
        active_remote_devices.daily += daily;
        active_remote_devices.weekly += weekly;
        active_remote_devices.monthly += monthly;
        *platform_counts.entry(platform.clone()).or_insert(0) += total;
        let version = raw_version
            .split(['-', '+'])
            .next()
            .filter(|v| super::valid_version(v))
            .unwrap_or("unknown");
        *versions.entry((platform, version.to_owned())).or_insert(0) += total;
    }
    let device_platforms = platform_counts
        .into_iter()
        .map(|(platform, total)| DevicePlatform { platform, total })
        .collect();
    let device_versions = versions
        .into_iter()
        .map(|((platform, app_version), total)| Distribution {
            platform,
            app_version,
            total,
        })
        .collect();
    let today = ts / DAY * DAY;
    let mut population_trend: Vec<Population> = sqlx::query_as(
        "SELECT day, accounts, servers, devices, demo_devices FROM daily_population WHERE day >= $1 AND day < $2 ORDER BY day",
    ).bind(since).bind(today).fetch_all(&state.telemetry).await?;
    let demo_devices: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE is_demo AND revoked_at IS NULL")
            .fetch_one(&state.app.db)
            .await?;
    population_trend.push(Population {
        day: today,
        accounts,
        servers,
        devices,
        demo_devices,
    });
    let connection_reports = sqlx::query_as(
        "SELECT day, CAST(SUM(direct) AS BIGINT) AS direct, CAST(SUM(relayed) AS BIGINT) AS relayed,
                CAST(SUM(handshake_failures) AS BIGINT) AS handshake_failures,
                CAST(SUM(punch_failures) AS BIGINT) AS punch_failures,
                CAST(SUM(stream_errors) AS BIGINT) AS stream_errors, CAST(SUM(bytes) AS BIGINT) AS bytes
         FROM (SELECT day, direct, relayed, handshake_failures, punch_failures, stream_errors, bytes
               FROM connection_reports WHERE day >= $1
               UNION ALL SELECT day, direct, relayed, handshake_failures, punch_failures, stream_errors, bytes
               FROM daily_connection_reports WHERE day >= $1) AS reports GROUP BY day ORDER BY day",
    ).bind(since).fetch_all(&state.telemetry).await?;
    let server_versions = sqlx::query_as(
        "SELECT platform, app_version, COUNT(*) AS total FROM media_servers GROUP BY platform, app_version",
    ).fetch_all(&state.app.db).await?;
    let connection_trend = sqlx::query_as(
        "SELECT day, transport, CAST(SUM(connections) AS BIGINT) AS connections,
                CAST(SUM(duration_seconds) AS BIGINT) AS duration_seconds
         FROM (
             SELECT day, transport, connections, duration_seconds FROM daily_metrics WHERE day >= $1
             UNION ALL
             SELECT (occurred_at / 86400) * 86400, transport, COUNT(*),
                    CAST(SUM(duration_seconds) AS BIGINT)
             FROM connection_events WHERE occurred_at >= $1 GROUP BY (occurred_at / 86400) * 86400, transport
         ) AS daily GROUP BY day, transport ORDER BY day, transport",
    ).bind(since).fetch_all(&state.telemetry).await?;
    let current_quic_connections =
        telemetry::current_quic_connections(&state.telemetry, ts).await?;
    let peak_connections = telemetry::peak_connections(&state.telemetry, since, ts)
        .await?
        .max(current_quic_connections);
    sqlx::query(
        "INSERT INTO platform_admin_audit (id, created_at, action) VALUES ($1, $2, 'view_metrics')",
    )
    .bind(new_id())
    .bind(ts)
    .execute(&state.app.db)
    .await?;
    Ok(Json(Metrics {
        accounts,
        new_accounts,
        servers,
        devices,
        demo_devices,
        online_servers,
        active_servers,
        active_remote_devices,
        server_versions,
        device_platforms,
        device_versions,
        population_trend,
        connection_reports,
        current_quic_connections,
        peak_connections,
        connection_trend,
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn totp_sha256_matches_rfc_vector() {
        assert_eq!(
            super::code(b"12345678901234567890123456789012", 1),
            "119246"
        );
    }
}

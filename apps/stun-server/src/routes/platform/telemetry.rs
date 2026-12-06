use super::{bearer_hash, valid_hex, PlatformState};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use sqlx::AnyPool;
use std::collections::HashSet;
use std::net::SocketAddr;

pub(super) const DAY: i64 = 86400;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Transport {
    Quic,
    Http,
}

impl Transport {
    fn as_str(self) -> &'static str {
        match self {
            Self::Quic => "quic",
            Self::Http => "http",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    id: String,
    ended_at: i64,
    duration_seconds: i64,
    transport: Transport,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    events: Vec<Event>,
}

pub(super) async fn ingest(
    State(state): State<PlatformState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(batch): Json<Batch>,
) -> ApiResult<StatusCode> {
    if !state.telemetry_limit.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let hash = bearer_hash(&headers)?;
    let ts = now();
    let mut ids = HashSet::new();
    if batch.events.is_empty()
        || batch.events.len() > 32
        || batch.events.iter().any(|event| {
            !valid_hex(&event.id, 32)
                || !ids.insert(&event.id)
                || !(0..=DAY).contains(&event.duration_seconds)
                || !(ts - DAY..=ts + 300).contains(&event.ended_at)
        })
    {
        return Err(AppError::bad_request(
            "invalid_events",
            "invalid connection metrics batch",
        ));
    }

    let mut tx = state.telemetry.begin().await?;
    let (server, user): (String, String) =
        sqlx::query_as("SELECT id, owner_user_id FROM media_servers WHERE credential_hash = $1")
            .bind(&hash)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| AppError::unauthorized("server credential is inactive"))?;
    // Serialize preference changes with ingestion. A concurrent opt-out
    // either clears this batch or closes the ingestion gate before it writes.
    let allowed = sqlx::query(
        "UPDATE user_preferences SET analytics = analytics WHERE user_id = $1 AND analytics = 1",
    )
    .bind(user)
    .execute(&mut *tx)
    .await?;
    if allowed.rows_affected() == 0 {
        return Err(AppError::forbidden("optional analytics are disabled"));
    }
    let previous: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connection_events WHERE server_id = $1 AND occurred_at >= $2",
    )
    .bind(&server)
    .bind(ts - 2 * DAY)
    .fetch_one(&mut *tx)
    .await?;
    if previous >= 4096 {
        return Err(AppError::too_many_requests());
    }
    // Stable client event IDs make retries idempotent. Values are bound.
    let mut values = Vec::with_capacity(batch.events.len());
    for index in 0..batch.events.len() {
        let p = index * 4 + 3;
        values.push(format!(
            "({d}{p}, {d}{}, {d}{}, {d}{})",
            p + 1,
            p + 2,
            p + 3,
            d = "$"
        ));
    }
    let statement = format!(
        "WITH batch(event_id, occurred_at, transport, duration_seconds) AS (VALUES {})
         INSERT INTO connection_events (server_id, event_id, occurred_at, transport, duration_seconds)
         SELECT id, CAST(batch.event_id AS TEXT), CAST(batch.occurred_at AS BIGINT),
                CAST(batch.transport AS TEXT), CAST(batch.duration_seconds AS BIGINT)
         FROM media_servers CROSS JOIN batch WHERE id = $1 AND credential_hash = $2
         ON CONFLICT (server_id, event_id) DO NOTHING", values.join(", ")
    );
    let mut query = sqlx::query(&statement).bind(server).bind(hash);
    for event in batch.events {
        query = query
            .bind(event.id)
            .bind(event.ended_at)
            .bind(event.transport.as_str())
            .bind(event.duration_seconds);
    }
    query.execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn maintain(pool: &AnyPool, ts: i64) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    let lock =
        sqlx::query("UPDATE platform_maintenance SET last_run = $1 WHERE id = 1 AND last_run < $2")
            .bind(ts)
            .bind(ts - 300)
            .execute(&mut *tx)
            .await?;
    if lock.rows_affected() == 0 {
        return Ok(());
    }
    // Use complete UTC days and leave headroom for the job interval.
    let cutoff = ((ts / DAY) - 28) * DAY;
    sqlx::query(
        "INSERT INTO daily_metrics (day, transport, connections, duration_seconds)
         SELECT (occurred_at / 86400) * 86400, transport, COUNT(*),
                CAST(SUM(duration_seconds) AS BIGINT)
         FROM connection_events WHERE occurred_at < $1
         GROUP BY (occurred_at / 86400) * 86400, transport
         ON CONFLICT (day, transport) DO UPDATE SET
           connections = daily_metrics.connections + excluded.connections,
           duration_seconds = daily_metrics.duration_seconds + excluded.duration_seconds",
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM connection_events WHERE occurred_at < $1")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    for statement in [
        "DELETE FROM sessions WHERE expires_at < $1",
        "DELETE FROM email_tokens WHERE expires_at < $1",
        "DELETE FROM server_enrollments WHERE expires_at < $1",
        "DELETE FROM platform_admin_sessions WHERE expires_at < $1",
        "DELETE FROM join_codes WHERE expires_at < $1",
        "DELETE FROM device_activations WHERE expires_at < $1",
    ] {
        sqlx::query(statement).bind(ts).execute(&mut *tx).await?;
    }
    sqlx::query("DELETE FROM platform_admin_audit WHERE created_at < $1")
        .bind(ts - 90 * DAY)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM platform_admin_steps WHERE step < $1")
        .bind(ts / 30 - 10)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retention_rolls_up_old_events_once_and_keeps_recent_events() {
        let path = std::env::temp_dir().join(format!(
            "swarm-retention-{}.sqlite",
            crate::security::new_id()
        ));
        let pool = crate::db::connect(path.to_str().unwrap()).await.unwrap();
        let ts = 100 * DAY;
        sqlx::raw_sql(
            "INSERT INTO users (id, email, password_hash, created_at)
                VALUES ('owner', 'owner@fixture.test', 'fixture', 0);
             INSERT INTO swarms (id, owner_user_id, name, created_at)
                VALUES ('swarm', 'owner', 'fixture', 0);
             INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint,
                                  platform, app_version, access_token_hash, created_at)
                VALUES ('desktop', 'owner', 'fixture', 'server', 'machine', 'cert', 'linux', '0.1.0', 'access', 0);
             INSERT INTO managed_swarm_owners
                VALUES ('swarm', 'desktop', 'claim', 8640000, 0, 0);
             INSERT INTO media_servers (id, swarm_id, owner_user_id, name, credential_hash, platform,
                                        app_version, registered_at)
                VALUES ('server', 'swarm', 'owner', 'fixture',
                  'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'linux', '0.1.0', 0);
             INSERT INTO connection_events VALUES
                ('server', '11111111111111111111111111111111', 1728000, 'quic', 12),
                ('server', '22222222222222222222222222222222', 1728050, 'quic', 30),
                ('server', '33333333333333333333333333333333', 8630000, 'quic', 5);",
        ).execute(&pool).await.unwrap();
        maintain(&pool, ts).await.unwrap();
        maintain(&pool, ts + 600).await.unwrap();
        let raw: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connection_events")
            .fetch_one(&pool)
            .await
            .unwrap();
        let daily: Vec<(i64, i64, i64)> =
            sqlx::query_as("SELECT day, connections, duration_seconds FROM daily_metrics")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(raw, 1);
        assert_eq!(daily, vec![(20 * DAY, 2, 42)]);
        pool.close().await;
        std::fs::remove_file(path).unwrap();
    }
}

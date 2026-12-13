use super::{bearer_hash, valid_hex, PlatformState, ONLINE_WINDOW};
use crate::db::now;
use crate::error::{ApiResult, AppError};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use sqlx::PgPool;
use std::collections::HashSet;
use std::net::SocketAddr;
use swarm_core::rest::ConnectionReport;

pub(super) const DAY: i64 = 86400;

/// Intervals are half-open. Combining all changes at each second avoids
/// counting a connection ending when another one starts as an overlap.
pub(super) async fn peak_connections(
    pool: &PgPool,
    since: i64,
    until: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "WITH intervals AS (
             SELECT CASE WHEN occurred_at - duration_seconds < $1 THEN $1
                         ELSE occurred_at - duration_seconds END AS started_at,
                    occurred_at AS ended_at
             FROM connection_events
             WHERE occurred_at > $1 AND occurred_at <= $2 AND duration_seconds > 0
         ), changes AS (
             SELECT started_at AS at, 1 AS delta FROM intervals
             UNION ALL
             SELECT ended_at, -1 FROM intervals
         ), by_time AS (
             SELECT at, SUM(delta) AS delta FROM changes GROUP BY at
         ), running AS (
             SELECT SUM(delta) OVER (ORDER BY at) AS connections FROM by_time WHERE at < $2
         )
         SELECT CAST(MAX(connections) AS BIGINT) FROM (
             SELECT connections FROM running UNION ALL
             SELECT peak FROM daily_peak_connections WHERE day >= $1 AND day <= $2
         ) AS observed",
    )
    .bind(since)
    .bind(until)
    .fetch_one(pool)
    .await
}

pub(super) async fn record_quic_count(
    pool: &PgPool,
    user: &str,
    server: &str,
    credential_hash: &str,
    count: u16,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    // Take the same preference lock as opt-out before accepting a sample.
    let allowed = sqlx::query(
        "UPDATE user_preferences SET analytics = analytics WHERE user_id = $1 AND analytics = 1",
    )
    .bind(user)
    .execute(&mut *tx)
    .await?;
    if allowed.rows_affected() != 0 {
        let ts = now();
        let day = ts / DAY * DAY;
        // Serialize samples across servers before computing the fleet total.
        sqlx::query(
            "INSERT INTO daily_peak_connections (day, peak) VALUES ($1, 0)
             ON CONFLICT (day) DO UPDATE SET peak = daily_peak_connections.peak",
        )
        .bind(day)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO server_connection_counts (server_id, sampled_at, active_quic)
             SELECT id, CAST($1 AS BIGINT), CAST($2 AS BIGINT)
             FROM media_servers WHERE id = $3 AND credential_hash = $4
             ON CONFLICT (server_id) DO UPDATE SET
                 sampled_at = excluded.sampled_at, active_quic = excluded.active_quic",
        )
        .bind(ts)
        .bind(i64::from(count))
        .bind(server)
        .bind(credential_hash)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE daily_peak_connections SET peak = (
                SELECT CAST(CASE WHEN SUM(active_quic) > peak THEN SUM(active_quic) ELSE peak END AS BIGINT)
                FROM server_connection_counts WHERE sampled_at >= $1
             ) WHERE day = $2",
        ).bind(ts - ONLINE_WINDOW).bind(day).execute(&mut *tx).await?;
    }
    tx.commit().await
}

pub(super) async fn current_quic_connections(pool: &PgPool, ts: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "SELECT CAST(SUM(active_quic) AS BIGINT) FROM server_connection_counts WHERE sampled_at >= $1",
    )
    .bind(ts - ONLINE_WINDOW)
    .fetch_one(pool)
    .await
}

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
    #[serde(default)]
    reports: Vec<ConnectionReport>,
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
    if (batch.events.is_empty() && batch.reports.is_empty())
        || batch.events.len() > 32
        || batch.events.iter().any(|event| {
            !valid_hex(&event.id, 32)
                || !ids.insert(&event.id)
                || !(0..=DAY).contains(&event.duration_seconds)
                || !(ts - DAY..=ts + 300).contains(&event.ended_at)
        })
        || batch.reports.len() > 3
        || batch.reports.iter().any(|report| {
            let completed = u64::from(report.direct) + u64::from(report.relayed);
            let observations = completed
                + u64::from(report.handshake_failures)
                + u64::from(report.punch_failures)
                + u64::from(report.stream_errors);
            !valid_hex(&report.id, 32)
                || report.day % DAY != 0
                || !(ts / DAY * DAY - DAY..=ts + 300).contains(&report.day)
                || !(1..=32).contains(&observations)
                || report.bytes > completed * (1_u64 << 42)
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
        "SELECT (SELECT COUNT(*) FROM connection_events WHERE server_id = $1 AND occurred_at >= $2)
              + (SELECT COUNT(*) FROM connection_reports WHERE server_id = $1 AND day >= $2)",
    )
    .bind(&server)
    .bind(ts - 2 * DAY)
    .fetch_one(&mut *tx)
    .await?;
    if previous >= 4096 {
        return Err(AppError::too_many_requests());
    }
    for report in batch.reports {
        sqlx::query(
            "INSERT INTO connection_reports (server_id, report_id, day, direct, relayed,
                handshake_failures, punch_failures, stream_errors, bytes)
             SELECT id, $1, $2, $3, $4, $5, $6, $7, $8 FROM media_servers
             WHERE id = $9 AND credential_hash = $10 ON CONFLICT (server_id, report_id) DO NOTHING",
        )
        .bind(report.id)
        .bind(report.day)
        .bind(i64::from(report.direct))
        .bind(i64::from(report.relayed))
        .bind(i64::from(report.handshake_failures))
        .bind(i64::from(report.punch_failures))
        .bind(i64::from(report.stream_errors))
        .bind(report.bytes as i64)
        .bind(&server)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    }
    if !batch.events.is_empty() {
        insert_events(&mut tx, &server, &hash, batch.events).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn insert_events(
    tx: &mut sqlx::PgConnection,
    server: &str,
    hash: &str,
    events: Vec<Event>,
) -> sqlx::Result<()> {
    let mut values = Vec::with_capacity(events.len());
    for index in 0..events.len() {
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
    for event in events {
        query = query
            .bind(event.id)
            .bind(event.ended_at)
            .bind(event.transport.as_str())
            .bind(event.duration_seconds);
    }
    query.execute(tx).await?;
    Ok(())
}

pub(super) async fn maintain(pool: &PgPool, ts: i64) -> sqlx::Result<()> {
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
    // Demo memberships expire a week after the device was last seen. This runs
    // before the population snapshot so the snapshot counts what remains.
    crate::routes::demo::expire_memberships(&mut tx, ts).await?;
    // Use complete UTC days and leave headroom for the job interval.
    let cutoff = ((ts / DAY) - 28) * DAY;
    sqlx::query(
        "INSERT INTO daily_connection_reports (day, direct, relayed, handshake_failures,
            punch_failures, stream_errors, bytes)
         SELECT day, SUM(direct), SUM(relayed), SUM(handshake_failures), SUM(punch_failures),
                SUM(stream_errors), SUM(bytes)
         FROM connection_reports WHERE day < $1 GROUP BY day",
    )
    .bind(cutoff)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM connection_reports WHERE day < $1")
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO daily_population (day, accounts, servers, devices, demo_devices)
         SELECT CAST($1 AS BIGINT),
          (SELECT COUNT(*) FROM users WHERE NOT EXISTS (SELECT 1 FROM swarms s
            JOIN managed_swarm_owners o ON o.swarm_id = s.id WHERE s.owner_user_id = users.id)),
          (SELECT COUNT(*) FROM media_servers), (SELECT COUNT(*) FROM registered_remote_clients),
          (SELECT COUNT(*) FROM devices WHERE is_demo AND revoked_at IS NULL)
         WHERE 1=1 ON CONFLICT (day) DO UPDATE SET accounts = excluded.accounts,
             servers = excluded.servers, devices = excluded.devices,
             demo_devices = excluded.demo_devices",
    )
    .bind(ts / DAY * DAY)
    .execute(&mut *tx)
    .await?;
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
    sqlx::query("DELETE FROM server_connection_counts WHERE sampled_at < $1")
        .bind(ts - ONLINE_WINDOW)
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
        let (pool, scratch) =
            crate::db::connect_scratch_db(&crate::db::test_database_url(), "retention")
                .await
                .unwrap();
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
                ('server', '33333333333333333333333333333333', 8630000, 'quic', 5);
             INSERT INTO server_connection_counts VALUES ('server', 8639900, 3);
             INSERT INTO connection_reports VALUES
                ('server', '11111111111111111111111111111111', 1728000, 2, 1, 2, 3, 1, 8192);",
        ).execute(&pool).await.unwrap();
        assert_eq!(current_quic_connections(&pool, ts).await.unwrap(), Some(3));
        assert_eq!(
            current_quic_connections(&pool, ts + 600).await.unwrap(),
            None
        );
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
        let samples: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM server_connection_counts")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(samples, 0);
        let report: Vec<(i64, i64, i64)> =
            sqlx::query_as("SELECT direct, punch_failures, bytes FROM daily_connection_reports")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(report, [(2, 3, 8192)]);
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connection_reports")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        pool.close().await;
        scratch.cleanup().await;
    }

    #[tokio::test]
    async fn demo_memberships_expire_a_week_after_the_device_was_last_seen() {
        let (pool, scratch) =
            crate::db::connect_scratch_db(&crate::db::test_database_url(), "demoexpiry")
                .await
                .unwrap();
        let ts = 100 * DAY;
        let week = 7 * DAY;
        let device = |id: &str, last_seen: i64, demo: bool| {
            format!(
                "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint,
                    platform, app_version, access_token_hash, last_seen_at, created_at, is_demo)
                 VALUES ('{id}', 'owner', '{id}', 'client', '{id}', 'cert', 'test', '1', 'tok-{id}',
                    {last_seen}, 0, {demo});"
            )
        };
        sqlx::raw_sql(&format!(
            "INSERT INTO users (id, email, password_hash, created_at) VALUES ('owner', 'o@fixture.test', 'x', 0);
             INSERT INTO swarms (id, owner_user_id, name, created_at) VALUES
                ('demo', 'owner', 'SWARM Demo', 0), ('home', 'owner', 'Home', 0);
             {} {} {} {} {}
             INSERT INTO swarm_devices (swarm_id, device_id, joined_at, is_demo) VALUES
                ('demo', 'stale', 0, TRUE), ('demo', 'stale-shared', 0, TRUE), ('home', 'stale-shared', 0, FALSE),
                ('demo', 'fresh', 0, TRUE), ('demo', 'edge', 0, TRUE), ('home', 'real-old', 0, FALSE);",
            device("stale", ts - week - 1, true),
            device("stale-shared", ts - week - 1, true),
            device("fresh", ts - week + 60, true),
            device("edge", ts - week, true),
            device("real-old", ts - 60 * DAY, false),
        ))
        .execute(&pool)
        .await
        .unwrap();

        maintain(&pool, ts).await.unwrap();

        let memberships: Vec<(String, String)> = sqlx::query_as(
            "SELECT swarm_id, device_id FROM swarm_devices ORDER BY swarm_id, device_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            memberships,
            [
                ("demo", "edge"),
                ("demo", "fresh"),
                ("home", "real-old"),
                ("home", "stale-shared"),
            ]
            .map(|(a, b)| (a.to_string(), b.to_string())),
            "only the stale demo memberships go; the other swarm membership stays"
        );
        let devices: Vec<String> = sqlx::query_scalar("SELECT id FROM devices ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            devices,
            ["edge", "fresh", "real-old", "stale-shared"],
            "a demo device with no swarm left is removed; one with another swarm stays"
        );
        // Counted apart: the snapshot records demo devices, and the real-client
        // view leaves them out.
        let (demo_devices,): (i64,) = sqlx::query_as("SELECT demo_devices FROM daily_population WHERE day = $1")
            .bind(ts / DAY * DAY)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(demo_devices, 3, "stale-shared, fresh and edge");
        let remote: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM registered_remote_clients")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(remote, 0, "demo devices are not real remote clients");
        pool.close().await;
        scratch.cleanup().await;
    }
}

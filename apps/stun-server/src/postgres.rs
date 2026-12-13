//! Dedicated platform database and offline rendezvous migration.

use sqlx::migrate::Migrator;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{ConnectOptions, PgPool};
use std::str::FromStr;
use std::time::Duration;

static MIGRATIONS: Migrator = sqlx::migrate!();

fn options(url: &str, allow_insecure_local: bool) -> sqlx::Result<PgConnectOptions> {
    let options = PgConnectOptions::from_str(url)?;
    let local = matches!(options.get_host(), "127.0.0.1" | "::1" | "localhost");
    if !(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull) || local && allow_insecure_local) {
        return Err(sqlx::Error::Protocol(
            "PostgreSQL must use sslmode=verify-full".into(),
        ));
    }
    Ok(options.disable_statement_logging())
}

pub async fn connect(url: &str, max_connections: u32) -> sqlx::Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with(options(url, false)?.disable_statement_logging())
        .await
}

pub async fn migrate(url: &str, sqlite_snapshot: Option<&str>) -> sqlx::Result<()> {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options(url, false)?)
        .await?;
    MIGRATIONS.run(&pool).await?;
    if let Some(path) = sqlite_snapshot {
        import_rendezvous(&pool, path).await?;
    }
    pool.close().await;
    Ok(())
}

async fn import_rendezvous(pool: &PgPool, path: &str) -> sqlx::Result<()> {
    // Open the operator's offline snapshot read-only. Start with an empty
    // destination and preserve every ID, token hash and membership.
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    let source = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(path).read_only(true))
        .await?;
    let mut snapshot = source.begin().await?;
    let mut target = pool.begin().await?;
    sqlx::query("LOCK TABLE users IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *target)
        .await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM users)")
        .fetch_one(&mut *target)
        .await?
    {
        return Err(sqlx::Error::Protocol(
            "the PostgreSQL destination already contains accounts".into(),
        ));
    }

    // Parent tables first. Table names are compile-time constants. SQLite's
    // pragma lists the columns so snapshots from the previous schema can omit
    // nullable columns introduced later.
    for table in [
        "users",
        "sessions",
        "email_tokens",
        "swarms",
        "devices",
        "device_metadata",
        "swarm_devices",
        "join_codes",
        "managed_swarm_owners",
        "device_activations",
        "media_servers",
        "server_enrollments",
        "managed_server_registration_policy",
        "user_preferences",
        "connection_events",
        "daily_metrics",
        "connection_reports",
        "daily_connection_reports",
        "daily_peak_connections",
        "daily_population",
        "platform_admin_audit",
    ] {
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info($1) ORDER BY cid")
                .bind(table)
                .fetch_all(&mut *snapshot)
                .await?;
        if columns.is_empty() {
            if matches!(table, "users" | "devices" | "swarms" | "swarm_devices") {
                return Err(sqlx::Error::Protocol("incomplete SQLite snapshot".into()));
            }
            continue;
        }
        let fields = columns
            .iter()
            .map(|column| {
                if column.is_empty()
                    || !column
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
                {
                    return Err(sqlx::Error::Protocol("invalid snapshot schema".into()));
                }
                if table == "device_activations" && column == "metadata_json" {
                    return Ok("'metadata_json', json_remove(metadata_json, '$.peer_addr')".into());
                }
                Ok(format!("'{column}', \"{column}\""))
            })
            .collect::<sqlx::Result<Vec<_>>>()?
            .join(", ");
        // Name the columns so ones newer than the snapshot take their defaults.
        let names = columns.join(", ");
        let additional_filter = if table == "device_metadata" {
            " AND key <> 'peer_addr'"
        } else {
            ""
        };
        let read = format!(
            "SELECT json_object({fields}) FROM {table} WHERE rowid > $1{additional_filter} ORDER BY rowid LIMIT 500"
        );
        let read_rowid =
            format!("SELECT rowid FROM {table} WHERE rowid > $1{additional_filter} ORDER BY rowid LIMIT 1 OFFSET $2");
        let write = format!(
            "INSERT INTO {table} ({names}) SELECT {names} FROM jsonb_populate_recordset(NULL::{table}, $1::jsonb)"
        );
        let mut last = i64::MIN;
        loop {
            let rows: Vec<String> = sqlx::query_scalar(&read)
                .bind(last)
                .fetch_all(&mut *snapshot)
                .await?;
            if rows.is_empty() {
                break;
            }
            last = sqlx::query_scalar(&read_rowid)
                .bind(last)
                .bind(rows.len() as i64 - 1)
                .fetch_one(&mut *snapshot)
                .await?;
            let batch = format!("[{}]", rows.join(","));
            sqlx::query(&write)
                .bind(batch)
                .execute(&mut *target)
                .await?;
        }
    }
    target.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_connections_require_verified_tls() {
        assert!(options("postgres://local/swarm?sslmode=require", false).is_err());
        assert!(options("postgres://localhost/swarm?sslmode=disable", false).is_err());
        assert!(options("postgres://localhost/swarm?sslmode=disable", true).is_ok());
        assert!(options("postgres://private.test/swarm?sslmode=verify-full", false).is_ok());
    }

    #[tokio::test]
    async fn demo_markers_survive_sqlite_snapshot_import() {
        let path = std::env::temp_dir().join(format!("swarm-{}.sqlite", crate::security::new_id()));
        let source = crate::db::connect_sqlite(path.to_str().unwrap())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0001_rendezvous.sql"))
            .execute(&source)
            .await
            .unwrap();
        sqlx::raw_sql(
            "INSERT INTO users (id, email, password_hash, created_at) VALUES ('u', 'u@fixture.test', 'x', 0);
             INSERT INTO swarms VALUES ('s', 'u', 'Demo', 0);
             INSERT INTO devices VALUES ('old', 'u', 'TV', 'client', 'a', 'fp', 'tv', '1', 'a', NULL, 1, 0);
             INSERT INTO swarm_devices VALUES ('s', 'old', 0);",
        )
        .execute(&source)
        .await
        .unwrap();
        sqlx::migrate!("./migrations/sqlite")
            .run(&source)
            .await
            .unwrap();
        sqlx::raw_sql(
            "INSERT INTO devices VALUES ('new', 'u', 'TV', 'client', 'b', 'fp', 'tv', '1', 'b', NULL, 1, 0, 1);
             INSERT INTO swarm_devices VALUES ('s', 'new', 0, 1);
             INSERT INTO daily_population VALUES (0, 0, 0, 1, 1);",
        )
        .execute(&source)
        .await
        .unwrap();
        source.close().await;

        let (pool, scratch) =
            crate::db::connect_scratch_db(&crate::db::test_database_url(), "snapshot")
                .await
                .unwrap();
        MIGRATIONS.run(&pool).await.unwrap();
        import_rendezvous(&pool, path.to_str().unwrap())
            .await
            .unwrap();
        let markers: Vec<(String, bool, bool)> = sqlx::query_as(
            "SELECT d.id, d.is_demo, sd.is_demo FROM devices d
             JOIN swarm_devices sd ON sd.device_id = d.id ORDER BY d.id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            markers,
            [("new".into(), true, true), ("old".into(), false, false)]
        );
        let counts: (i64, i64) = sqlx::query_as("SELECT devices, demo_devices FROM daily_population")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(counts, (1, 1));
        pool.close().await;
        scratch.cleanup().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn migrate_fixture_into_local_postgres() {
        let Ok(url) = std::env::var("SWARM_TEST_POSTGRES_URL") else {
            return;
        };
        let pool = PgPoolOptions::new()
            .connect_with(options(&url, true).unwrap())
            .await
            .unwrap();
        MIGRATIONS.run(&pool).await.unwrap();
        let path =
            std::env::temp_dir().join(format!("swarm-import-{}.sqlite", crate::security::new_id()));
        let sqlite = crate::db::connect_sqlite(path.to_str().unwrap()).await.unwrap();
        // The import rejects a snapshot that lacks any of these tables.
        sqlx::raw_sql(
            "CREATE TABLE swarms (id TEXT PRIMARY KEY, owner_user_id TEXT NOT NULL,
                name TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE devices (id TEXT PRIMARY KEY, user_id TEXT NOT NULL,
                name TEXT NOT NULL, device_type TEXT NOT NULL, machine_id TEXT NOT NULL,
                cert_fingerprint TEXT NOT NULL, platform TEXT NOT NULL,
                app_version TEXT NOT NULL, access_token_hash TEXT NOT NULL,
                revoked_at INTEGER, last_seen_at INTEGER, created_at INTEGER NOT NULL);
             CREATE TABLE swarm_devices (swarm_id TEXT NOT NULL, device_id TEXT NOT NULL,
                joined_at INTEGER NOT NULL, PRIMARY KEY (swarm_id, device_id));",
        )
        .execute(&sqlite)
        .await
        .unwrap();
        sqlx::query("INSERT INTO users (id, email, password_hash, created_at) VALUES ('fixture', 'fixture@example.test', 'fixture-hash', 5)")
            .execute(&sqlite).await.unwrap();
        sqlite.close().await;
        import_rendezvous(&pool, path.to_str().unwrap())
            .await
            .unwrap();
        assert!(import_rendezvous(&pool, path.to_str().unwrap())
            .await
            .is_err());
        let row: (String, Option<i64>) =
            sqlx::query_as("SELECT email, email_verified_at FROM users WHERE id = $1")
                .bind("fixture")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row, ("fixture@example.test".into(), None));
        sqlx::query("DELETE FROM users WHERE id = 'fixture'")
            .execute(&pool)
            .await
            .unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

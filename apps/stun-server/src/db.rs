//! Postgres persistence. Schema is created idempotently on startup with
//! `IF NOT EXISTS`, so restarts and concurrent pod starts are safe.
//!
//! Secrets never land in the database in the clear: passwords are Argon2id
//! hashes; session tokens, device access tokens, join codes, and email tokens
//! are stored as SHA-256 hashes of the random value handed out.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::str::FromStr;

pub async fn connect(database_url: &str) -> sqlx::Result<PgPool> {
    let options = PgConnectOptions::from_str(database_url)?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;
    init_schema(&pool).await?;
    Ok(pool)
}

/// Handle to a scratch database created for one test. Call [`ScratchDb::cleanup`]
/// when the test finishes; it force-drops the database, so leftover pools held
/// by a spawned test server do not block it.
pub struct ScratchDb {
    admin_url: String,
    name: String,
}

impl ScratchDb {
    pub async fn cleanup(self) {
        let admin_options = match PgConnectOptions::from_str(&self.admin_url) {
            Ok(options) => options,
            Err(_) => return,
        };
        let admin = match PgPoolOptions::new()
            .max_connections(1)
            .connect_with(admin_options)
            .await
        {
            Ok(admin) => admin,
            Err(_) => return,
        };
        let _ = sqlx::query(&format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        ))
        .execute(&admin)
        .await;
        admin.close().await;
    }
}

/// Connect to the admin database, create a freshly-named scratch database for
/// one test, and return a pool to it plus its cleanup handle. `admin_url` must
/// point at an existing database on a server where the user may
/// `CREATE DATABASE` (local Postgres and the CI service use a superuser).
pub async fn connect_scratch_db(
    admin_url: &str,
    label: &str,
) -> sqlx::Result<(PgPool, ScratchDb)> {
    // The clock alone is not unique enough: concurrent tests can start in
    // the same microsecond on macOS, so a process-wide counter breaks ties.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let suffix = format!(
        "{}_{}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        label.replace(|c: char| !c.is_ascii_alphanumeric(), "")
    );
    let db_name = format!("swarm_test_{suffix}");
    let admin_options = PgConnectOptions::from_str(admin_url)?;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(admin_options)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
        .execute(&admin)
        .await?;
    admin.close().await;
    let base = admin_url.trim_end_matches('/');
    let url = match base.rfind('/') {
        Some(idx) if idx > base.find("://").map(|i| i + 3).unwrap_or(0) => {
            format!("{}/{}", &base[..idx], db_name)
        }
        _ => format!("{base}/{db_name}"),
    };
    let pool = connect(&url).await?;
    let scratch = ScratchDb {
        admin_url: admin_url.into(),
        name: db_name,
    };
    Ok((pool, scratch))
}

async fn init_schema(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        r#"
        CREATE TABLE IF NOT EXISTS users (
            id TEXT PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            email_verified_at BIGINT,
            created_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS sessions (
            token_hash TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at BIGINT NOT NULL,
            last_seen_at BIGINT NOT NULL,
            expires_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS email_tokens (
            token_hash TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            purpose TEXT NOT NULL CHECK (purpose IN ('verify','reset')),
            expires_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS swarms (
            id TEXT PRIMARY KEY,
            owner_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            created_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS devices (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            device_type TEXT NOT NULL CHECK (device_type IN ('client','server','both')),
            machine_id TEXT NOT NULL,
            cert_fingerprint TEXT NOT NULL,
            platform TEXT NOT NULL,
            app_version TEXT NOT NULL,
            access_token_hash TEXT NOT NULL,
            revoked_at BIGINT,
            last_seen_at BIGINT,
            created_at BIGINT NOT NULL,
            UNIQUE(user_id, machine_id)
        );
        CREATE TABLE IF NOT EXISTS device_metadata (
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            PRIMARY KEY (device_id, key)
        );
        CREATE TABLE IF NOT EXISTS swarm_devices (
            swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
            device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            joined_at BIGINT NOT NULL,
            PRIMARY KEY (swarm_id, device_id)
        );
        CREATE TABLE IF NOT EXISTS join_codes (
            id TEXT PRIMARY KEY,
            swarm_id TEXT NOT NULL REFERENCES swarms(id) ON DELETE CASCADE,
            created_by TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            code_hash TEXT NOT NULL,
            device_type_hint TEXT CHECK (
                device_type_hint IS NULL OR device_type_hint IN ('client','server','both')
            ),
            expires_at BIGINT NOT NULL,
            redeemed_by_device TEXT REFERENCES devices(id) ON DELETE CASCADE,
            created_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS managed_swarm_owners (
            swarm_id TEXT PRIMARY KEY REFERENCES swarms(id) ON DELETE CASCADE,
            owner_device_id TEXT NOT NULL UNIQUE REFERENCES devices(id) ON DELETE CASCADE,
            claim_token_hash TEXT NOT NULL UNIQUE,
            lease_expires_at BIGINT NOT NULL,
            created_at BIGINT NOT NULL,
            updated_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS device_activations (
            id TEXT PRIMARY KEY,
            code_hash TEXT NOT NULL,
            poll_token_hash TEXT NOT NULL UNIQUE,
            access_token_hash TEXT NOT NULL UNIQUE,
            requesting_device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
            device_name TEXT NOT NULL,
            device_type TEXT NOT NULL CHECK (device_type IN ('client','server','both')),
            machine_id TEXT NOT NULL,
            cert_fingerprint TEXT NOT NULL,
            platform TEXT NOT NULL,
            app_version TEXT NOT NULL,
            metadata_json TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN ('pending','approved')),
            approved_swarm_id TEXT REFERENCES swarms(id) ON DELETE CASCADE,
            completed_device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
            expires_at BIGINT NOT NULL,
            created_at BIGINT NOT NULL,
            approved_at BIGINT,
            CHECK ((status = 'pending' AND approved_swarm_id IS NULL AND completed_device_id IS NULL AND approved_at IS NULL)
                OR (status = 'approved' AND approved_swarm_id IS NOT NULL AND completed_device_id IS NOT NULL AND approved_at IS NOT NULL))
        );
        "#,
    )
    .execute(pool)
    .await?;

    // Postgres enforces foreign keys natively, but unlike the old SQLite
    // setup it does not index foreign-key child columns automatically. These
    // keep parent deletes from scanning whole child tables.
    sqlx::raw_sql(
        r#"
        CREATE INDEX IF NOT EXISTS idx_sessions_expiry
            ON sessions(expires_at);
        CREATE INDEX IF NOT EXISTS idx_sessions_user
            ON sessions(user_id);
        CREATE INDEX IF NOT EXISTS idx_email_tokens_user_purpose
            ON email_tokens(user_id, purpose);
        CREATE INDEX IF NOT EXISTS idx_swarms_owner_created
            ON swarms(owner_user_id, created_at);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_access_token
            ON devices(access_token_hash);
        CREATE INDEX IF NOT EXISTS idx_devices_active_user_created
            ON devices(user_id, created_at) WHERE revoked_at IS NULL;
        CREATE INDEX IF NOT EXISTS idx_swarm_devices_device
            ON swarm_devices(device_id, swarm_id);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_join_codes_unredeemed_code
            ON join_codes(code_hash) WHERE redeemed_by_device IS NULL;
        CREATE INDEX IF NOT EXISTS idx_join_codes_expiry
            ON join_codes(expires_at);
        CREATE INDEX IF NOT EXISTS idx_join_codes_swarm
            ON join_codes(swarm_id);
        CREATE INDEX IF NOT EXISTS idx_join_codes_creator
            ON join_codes(created_by);
        CREATE INDEX IF NOT EXISTS idx_join_codes_redeemed_device
            ON join_codes(redeemed_by_device) WHERE redeemed_by_device IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_managed_swarm_owners_lease
            ON managed_swarm_owners(lease_expires_at);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_device_activations_pending_code
            ON device_activations(code_hash) WHERE status = 'pending';
        CREATE INDEX IF NOT EXISTS idx_device_activations_expiry
            ON device_activations(expires_at);
        CREATE INDEX IF NOT EXISTS idx_device_activations_swarm
            ON device_activations(approved_swarm_id) WHERE approved_swarm_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_device_activations_device
            ON device_activations(completed_device_id) WHERE completed_device_id IS NOT NULL;
        CREATE INDEX IF NOT EXISTS idx_device_activations_requester
            ON device_activations(requesting_device_id) WHERE requesting_device_id IS NOT NULL;
        "#,
    )
    .execute(pool)
    .await?;

    // Additive changes for accounts, administration, sign-in providers,
    // desktop sign-in, and media-server LAN reports. Every statement is
    // idempotent so it runs on every start like the blocks above.
    sqlx::raw_sql(
        r#"
        ALTER TABLE users ADD COLUMN IF NOT EXISTS is_admin BOOLEAN NOT NULL DEFAULT FALSE;
        ALTER TABLE users ADD COLUMN IF NOT EXISTS disabled_at BIGINT;
        ALTER TABLE users ADD COLUMN IF NOT EXISTS last_login_at BIGINT;
        ALTER TABLE users ADD COLUMN IF NOT EXISTS login_count BIGINT NOT NULL DEFAULT 0;
        ALTER TABLE users ADD COLUMN IF NOT EXISTS has_password BOOLEAN NOT NULL DEFAULT TRUE;
        ALTER TABLE users ADD COLUMN IF NOT EXISTS is_managed BOOLEAN NOT NULL DEFAULT FALSE;
        UPDATE users SET is_managed = TRUE, has_password = FALSE
            WHERE is_managed = FALSE AND email LIKE 'managed+%@internal.invalid';

        ALTER TABLE swarms ADD COLUMN IF NOT EXISTS account_user_id TEXT
            REFERENCES users(id) ON DELETE SET NULL;
        CREATE INDEX IF NOT EXISTS idx_swarms_account_user
            ON swarms(account_user_id) WHERE account_user_id IS NOT NULL;

        CREATE TABLE IF NOT EXISTS login_events (
            id BIGSERIAL PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            at BIGINT NOT NULL,
            method TEXT NOT NULL,
            success BOOLEAN NOT NULL,
            ip TEXT NOT NULL,
            user_agent TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_login_events_user_at ON login_events(user_id, at DESC);
        CREATE INDEX IF NOT EXISTS idx_login_events_at ON login_events(at DESC);

        CREATE TABLE IF NOT EXISTS oauth_providers (
            provider TEXT PRIMARY KEY CHECK (provider IN ('google','microsoft','github')),
            enabled BOOLEAN NOT NULL DEFAULT FALSE,
            client_id TEXT NOT NULL DEFAULT '',
            client_secret_enc TEXT,
            tenant TEXT NOT NULL DEFAULT 'common',
            updated_at BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS oauth_identities (
            provider TEXT NOT NULL,
            subject TEXT NOT NULL,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            email TEXT NOT NULL,
            created_at BIGINT NOT NULL,
            last_used_at BIGINT NOT NULL,
            PRIMARY KEY (provider, subject)
        );
        CREATE INDEX IF NOT EXISTS idx_oauth_identities_user ON oauth_identities(user_id);
        CREATE TABLE IF NOT EXISTS oauth_states (
            state_hash TEXT PRIMARY KEY,
            provider TEXT NOT NULL,
            pkce_verifier TEXT NOT NULL,
            link_user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
            return_hash TEXT NOT NULL DEFAULT '',
            expires_at BIGINT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_oauth_states_expiry ON oauth_states(expires_at);

        CREATE TABLE IF NOT EXISTS desktop_auth_flows (
            id TEXT PRIMARY KEY,
            challenge TEXT NOT NULL,
            user_code TEXT NOT NULL,
            device_name TEXT NOT NULL,
            machine_id TEXT NOT NULL,
            platform TEXT NOT NULL,
            app_version TEXT NOT NULL,
            approved_user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
            expires_at BIGINT NOT NULL,
            created_at BIGINT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_desktop_auth_flows_expiry ON desktop_auth_flows(expires_at);
        CREATE TABLE IF NOT EXISTS desktop_sessions (
            token_hash TEXT PRIMARY KEY,
            id TEXT NOT NULL UNIQUE,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            device_name TEXT NOT NULL,
            machine_id TEXT NOT NULL,
            platform TEXT NOT NULL,
            app_version TEXT NOT NULL,
            created_at BIGINT NOT NULL,
            last_verified_at BIGINT NOT NULL,
            last_ip TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX IF NOT EXISTS idx_desktop_sessions_user ON desktop_sessions(user_id);

        CREATE TABLE IF NOT EXISTS lan_clients (
            server_device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
            client_key TEXT NOT NULL,
            name TEXT NOT NULL,
            transport TEXT NOT NULL,
            platform TEXT NOT NULL,
            paired_at BIGINT NOT NULL,
            last_seen_at BIGINT,
            reported_at BIGINT NOT NULL,
            PRIMARY KEY (server_device_id, client_key)
        );
        "#,
    )
    .execute(pool)
    .await?;

    // Smoke check: every table the application touches must exist, so a
    // half-applied schema fails fast instead of surfacing as odd runtime errors.
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public'",
    )
    .fetch_all(pool)
    .await?;
    for expected in [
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
        "login_events",
        "oauth_providers",
        "oauth_identities",
        "oauth_states",
        "desktop_auth_flows",
        "desktop_sessions",
        "lan_clients",
    ] {
        if !tables.iter().any(|t| t == expected) {
            return Err(sqlx::Error::Protocol(
                format!("database is missing expected table {expected}"),
            ));
        }
    }
    Ok(())
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix seconds → RFC 3339 UTC, for API responses.
pub fn rfc3339(secs: i64) -> String {
    // Days-based civil-from-epoch conversion (Howard Hinnant's algorithm);
    // avoids pulling a chrono dependency for one formatting need.
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
fn test_database_url() -> String {
    std::env::var("SWARM_TEST_DATABASE_URL").unwrap_or_else(|_| {
        "postgres://postgres:postgres@localhost:5432/postgres".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_formats_known_instants() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_755_216_000), "2025-08-15T00:00:00Z");
    }

    #[tokio::test]
    async fn schema_enforces_relations_uniqueness_and_cascades() {
        let admin = test_database_url();
        let (pool, scratch) = connect_scratch_db(&admin, "schema").await.unwrap();

        sqlx::query("INSERT INTO users (id, email, password_hash, created_at) VALUES ('u', 'u@example.com', 'hash', 1)")
            .execute(&pool).await.unwrap();
        let invalid_child = sqlx::query(
            "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at) VALUES ('s', 'missing', 1, 1, 2)",
        )
        .execute(&pool)
        .await;
        assert!(
            invalid_child.is_err(),
            "sessions.user_id must be a real user"
        );

        sqlx::query(
            "INSERT INTO swarms (id, owner_user_id, name, created_at) VALUES ('w', 'u', 'Home', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, platform, app_version, access_token_hash, created_at) VALUES ('d', 'u', 'TV', 'client', 'm', 'fp', 'test', '1', 'access', 1)",
        ).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO join_codes (id, swarm_id, created_by, code_hash, expires_at, redeemed_by_device, created_at) VALUES ('j', 'w', 'u', 'code', 2, 'd', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let duplicate_token = sqlx::query(
            "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, platform, app_version, access_token_hash, created_at) VALUES ('d2', 'u', 'TV 2', 'client', 'm2', 'fp2', 'test', '1', 'access', 1)",
        )
        .execute(&pool)
        .await;
        assert!(
            duplicate_token.is_err(),
            "device access-token hashes must be unique"
        );

        sqlx::query("DELETE FROM devices WHERE id = 'd'")
            .execute(&pool)
            .await
            .unwrap();
        let remaining_code: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM join_codes WHERE id = 'j'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            remaining_code, 0,
            "redeemed join codes must follow their device cascade"
        );

        pool.close().await;
        scratch.cleanup().await;
    }

    #[tokio::test]
    async fn schema_is_idempotent() {
        let admin = test_database_url();
        let (pool, scratch) = connect_scratch_db(&admin, "idem").await.unwrap();
        // Running the schema a second time against the same database must be
        // a no-op, so concurrent pod starts are safe.
        init_schema(&pool).await.unwrap();
        init_schema(&pool).await.unwrap();
        pool.close().await;
        scratch.cleanup().await;
    }
}

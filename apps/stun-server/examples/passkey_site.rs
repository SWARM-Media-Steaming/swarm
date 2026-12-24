//! The account site on `http://localhost:<port>` with passkeys on, for the
//! browser tests in `tests/browser`. Not part of the service.
//!
//! It serves the real router and static pages against a scratch database
//! (`SWARM_TEST_DATABASE_URL`, like the Rust tests), with one confirmed
//! account. It prints `{"base": ..., "email": ..., "password": ...}` on one
//! line, then runs until its standard input closes and drops the database.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::{Config, PasskeyConfig};
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::security::{hash_password, new_id, AllocationLimiter, BruteForceBlocker};
use stun_server::state::AppState;

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "correct horse battery";

#[tokio::main]
async fn main() {
    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, scratch) = stun_server::db::connect_scratch_db(&admin_url, "browser")
        .await
        .expect("scratch database");
    sqlx::query(
        "INSERT INTO users (id, email, password_hash, email_verified_at, created_at) VALUES ($1, $2, $3, $4, $4)",
    )
    .bind(new_id())
    .bind(EMAIL)
    .bind(hash_password(PASSWORD).expect("password hash"))
    .bind(stun_server::db::now())
    .execute(&db)
    .await
    .expect("seed account");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let port = listener.local_addr().expect("address").port();
    // Browsers offer passkeys on http://localhost, never on an IP address.
    let base = format!("http://localhost:{port}");
    let hour = Duration::from_secs(3600);
    let state = Arc::new(AppState {
        db: db.clone(),
        hub: Hub::new(),
        config: Config {
            database_url: "scratch".into(),
            http_bind: listener.local_addr().expect("address"),
            reflector_ports: Vec::new(),
            public_url: base.clone(),
            session_ttl_secs: 3600,
            join_code_ttl_secs: 900,
            activation_ttl_secs: 600,
            managed_swarm_lease_secs: 2_592_000,
            managed_swarm_max_clients: 20,
            demo: Default::default(),
            smtp: None,
            admin_emails: Vec::new(),
            secret_key: None,
        },
        blocker: BruteForceBlocker::new(),
        activation_allocations: AllocationLimiter::new(20, hour),
        demo_allocations: AllocationLimiter::new(30, hour),
        managed_swarm_allocations: AllocationLimiter::new(5, hour),
        desktop_auth_allocations: AllocationLimiter::new(30, hour),
        http: reqwest::Client::new(),
        mailer: Mailer::from_config(None),
    });
    let passkeys = PasskeyConfig::resolve(&base, None).expect("localhost supports passkeys");
    let static_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/static");
    let router = stun_server::routes::build_router_with_passkeys(
        state,
        Some(static_dir),
        db.clone(),
        Some(&passkeys),
    );
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });
    println!(
        "{}",
        serde_json::json!({"base": base, "email": EMAIL, "password": PASSWORD})
    );

    // The test runner holds our standard input open for as long as it needs us.
    tokio::task::spawn_blocking(|| {
        let mut sink = Vec::new();
        let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
    })
    .await
    .expect("stdin");
    db.close().await;
    scratch.cleanup().await;
}

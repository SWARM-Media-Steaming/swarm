//! SWARM STUN server — single tokio process composing:
//! - Axum REST API under `/api/v1` (Swagger UI at `/api/docs`), Postgres.
//! - WSS signaling hub at `/api/v1/ws` (presence + hole-punch signal routing).
//! - UDP reflectors (`b"bind"` -> `{"ip","port"}`) on the configured ports.
//! - Static web UI (accounts/swarms/codes/devices) served at `/`.
//!
//! Runs behind Caddy (TLS on 443) in the Compose and Kubernetes deployments.

use axum::{
    extract::{ConnectInfo, Request},
    middleware::{self, Next},
    response::Response,
};
use std::net::SocketAddr;
use std::sync::Arc;
use stun_server::config::Config;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::security::{AllocationLimiter, BruteForceBlocker};
use stun_server::state::AppState;
use stun_server::{db, reflector, routes};

#[tokio::main]
async fn main() {
    // `--dump-openapi` prints the spec and exits — used by CI to keep
    // openapi/openapi.json (and the generated Kotlin client) in sync.
    if std::env::args().any(|arg| arg == "--dump-openapi") {
        use utoipa::OpenApi;
        println!(
            "{}",
            routes::ApiDoc::openapi()
                .to_pretty_json()
                .expect("spec serializes")
        );
        return;
    }

    // See swarm-server's main.rs for why this is explicit rather than left
    // to tracing-subscriber's own (unreliable-in-practice) auto-detection.
    use std::io::IsTerminal;
    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into())
                // The passkey library prints credential data at debug level
                // and an error for every synced passkey, so it stays quiet
                // whatever RUST_LOG says. The passkey routes log refusals.
                .add_directive("webauthn_rs=off".parse().expect("valid log directive")),
        )
        .init();

    if std::env::args().any(|arg| arg == "--migrate-postgres") {
        let url = std::env::var("SWARM_POSTGRES_MIGRATION_URL")
            .expect("SWARM_POSTGRES_MIGRATION_URL is required");
        let snapshot = std::env::var("SWARM_SQLITE_IMPORT_SNAPSHOT").ok();
        if stun_server::postgres::migrate(&url, snapshot.as_deref())
            .await
            .is_err()
        {
            panic!("platform migration failed; check database access and snapshot compatibility");
        }
        return;
    }
    let config = Config::from_env();
    // The opt-in platform cluster (verify-full TLS, migrations applied by the
    // pre-sync job) wins when it is configured. Otherwise the managed
    // rendezvous database from SWARM_DATABASE_URL is opened and migrated here.
    let (db, telemetry_db) = if let Ok(url) = std::env::var("SWARM_POSTGRES_URL") {
        let db = stun_server::postgres::connect(&url, 8)
            .await
            .unwrap_or_else(|_| panic!("platform database unavailable"));
        let telemetry = stun_server::postgres::connect(&url, 2)
            .await
            .unwrap_or_else(|_| panic!("telemetry database unavailable"));
        (db, telemetry)
    } else {
        let db = db::connect(&config.database_url)
            .await
            .expect("failed to open database");
        let telemetry = db::connect_pool(&config.database_url, 2)
            .await
            .expect("failed to open telemetry database");
        (db, telemetry)
    };
    tracing::info!("database ready");
    stun_server::accounts::sync_bootstrap_admins(&db, &config)
        .await
        .expect("failed to apply administrator list");

    for port in Config::reflector_bind_ports_from_env() {
        let socket = tokio::net::UdpSocket::bind(("0.0.0.0", port))
            .await
            .unwrap_or_else(|error| panic!("failed to bind UDP reflector on {port}: {error}"));
        tokio::spawn(reflector::serve(socket));
    }

    let bind = config.http_bind;
    let mailer = Mailer::from_config(config.smtp.as_ref());
    if config.smtp.is_none() {
        tracing::warn!(
            "SWARM_SMTP_HOST not set; verification and reset email delivery is unavailable"
        );
    }
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        activation_allocations: AllocationLimiter::new(20, std::time::Duration::from_secs(3600)),
        demo_allocations: AllocationLimiter::new(30, std::time::Duration::from_secs(3600)),
        managed_swarm_allocations: AllocationLimiter::new(5, std::time::Duration::from_secs(3600)),
        desktop_auth_allocations: AllocationLimiter::new(30, std::time::Duration::from_secs(3600)),
        http: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("HTTP client"),
        mailer,
    });
    let static_dir = std::env::var("SWARM_STATIC_DIR").unwrap_or_else(|_| "static".into());
    let static_dir = if std::path::Path::new(&static_dir)
        .join("index.html")
        .exists()
    {
        Some(static_dir)
    } else {
        tracing::warn!(dir = %static_dir, "static UI directory not found; serving API only");
        None
    };
    routes::platform::spawn_maintenance(telemetry_db.clone());
    let passkeys = stun_server::config::PasskeyConfig::from_env(&state.config.public_url);
    let router = routes::build_router_with_passkeys(
        state,
        static_dir.as_deref(),
        telemetry_db,
        passkeys.as_ref(),
    );
    let router = if std::env::var("SWARM_TRUST_LOOPBACK_PROXY").as_deref() == Ok("true") {
        assert!(
            bind.ip().is_loopback(),
            "trusted proxy requires a loopback HTTP bind"
        );
        router.layer(middleware::from_fn(proxy_client_address))
    } else {
        router
    };

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .expect("failed to bind HTTP listener");
    // The *resolved* local address, not `bind` itself — with the common
    // SWARM_HTTP_BIND=host:0 pattern (let the OS pick a port, e.g. for
    // tests), logging the pre-bind config value would always show port 0,
    // useless to anything trying to discover the real port from this line.
    let local_addr = listener
        .local_addr()
        .expect("bound listener has a local address");
    tracing::info!(bind = %local_addr, "swarm-stun-server listening (docs at /api/docs)");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("server error");
}

async fn proxy_client_address(mut request: Request, next: Next) -> Response {
    // The pod's Caddy sidecar replaces this header on every proxied request.
    let forwarded = request
        .headers()
        .get("x-swarm-client-address")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<SocketAddr>().ok());
    if let (Some(ConnectInfo(peer)), Some(client)) = (
        request
            .extensions_mut()
            .get_mut::<ConnectInfo<SocketAddr>>(),
        forwarded,
    ) {
        if peer.ip().is_loopback() {
            *peer = client;
        }
    }
    next.run(request).await
}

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
    use tracing_subscriber::util::SubscriberInitExt;
    stun_server::logging::subscriber(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "info,sqlx=warn".into()),
        std::io::stdout().is_terminal(),
        std::io::stdout,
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
    let hub_state = state.clone();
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

    // Installed before the listener exists: as the container's main process,
    // SIGTERM is ignored unless the server handles it.
    let stop = stop_requested();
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
    let (stopped, deadline) = tokio::sync::oneshot::channel();
    let shutdown_state = hub_state.clone();
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stop.await;
        tracing::info!("stopping: closing connections");
        shutdown_state.hub.begin_shutdown();
        let _ = stopped.send(());
    });
    tokio::select! {
        () = async {
            server.await.expect("server error");
            hub_state.hub.sessions_closed().await;
        } => {}
        () = async {
            let _ = deadline.await;
            tokio::time::sleep(SHUTDOWN_DEADLINE).await;
        } => tracing::warn!("stopping with connections still open"),
    }
}

/// Longest a stopping server waits for open requests and sessions.
const SHUTDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

/// Registers the signal handlers now and resolves on the first stop request.
fn stop_requested() -> impl std::future::Future<Output = ()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut interrupt = signal(SignalKind::interrupt()).expect("SIGINT handler");
        async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        }
    }
    #[cfg(not(unix))]
    async {
        let _ = tokio::signal::ctrl_c().await;
    }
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

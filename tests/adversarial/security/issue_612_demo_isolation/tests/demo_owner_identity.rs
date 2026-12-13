//! #612 regression: a new owner must not inherit the public demo by reusing
//! its public swarm ID after the original managed server's lease expires.
//! Exercise the service handlers directly against a unique local fixture.

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{header::AUTHORIZATION, HeaderMap, StatusCode};
use axum::Json;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::{Config, DemoConfig};
use stun_server::db::{connect_scratch_db, ScratchDb};
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::{demo, managed, swarms};
use stun_server::security::{generate_token, AllocationLimiter, BruteForceBlocker};
use stun_server::state::{AppState, SharedState};
use swarm_core::rest::{
    DemoJoinRequest, DeviceRegistration, DeviceType, ProvisionManagedSwarmRequest,
};

fn local_peer() -> ConnectInfo<SocketAddr> {
    ConnectInfo(([127, 0, 0, 1], 0).into())
}

async fn fixture(swarm_id: &str) -> (SharedState, ScratchDb) {
    let url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let parsed = reqwest::Url::parse(&url).expect("local PostgreSQL test URL");
    assert!(matches!(
        parsed.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]")
    ));
    assert!(
        parsed.query().is_none(),
        "use the local test database directly"
    );
    let (db, scratch) = connect_scratch_db(&url, "demoowner").await.unwrap();
    let config = Config {
        database_url: "scratch".into(),
        http_bind: local_peer().0,
        reflector_ports: vec![],
        public_url: "http://fixture.invalid".into(),
        session_ttl_secs: 3600,
        join_code_ttl_secs: 900,
        activation_ttl_secs: 600,
        // Make the first lease already expired without sleeps or clock races.
        managed_swarm_lease_secs: -1,
        managed_swarm_max_clients: 20,
        demo: DemoConfig::parse(Some(swarm_id), None),
        smtp: None,
        admin_emails: vec![],
        secret_key: None,
    };
    let limit = |n| AllocationLimiter::strict(n, Duration::from_secs(3600));
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        activation_allocations: limit(20),
        demo_allocations: limit(30),
        managed_swarm_allocations: limit(5),
        desktop_auth_allocations: limit(30),
        http: reqwest::Client::new(),
        mailer: Mailer::from_config(None),
    });
    (state, scratch)
}

fn registration(machine: &str, device_type: DeviceType) -> DeviceRegistration {
    DeviceRegistration {
        name: machine.into(),
        device_type,
        machine_id: machine.into(),
        cert_fingerprint: generate_token(),
        platform: "fixture".into(),
        app_version: "1".into(),
        metadata: Default::default(),
    }
}

fn server(id: &str, machine: &str) -> Json<ProvisionManagedSwarmRequest> {
    Json(ProvisionManagedSwarmRequest {
        swarm_id: id.into(),
        claim_token: generate_token(),
        swarm_name: "SWARM Demo".into(),
        device: registration(machine, DeviceType::Server),
    })
}

/// #612: "a demo membership grants access to the demo swarm only."
/// Two independently provisioned swarms can have the same ID over time.
/// Refusing the new claim or taking the demo offline are both safe.
#[tokio::test]
async fn an_unrelated_owner_cannot_replace_the_server_in_the_demo_roster() {
    let id = generate_token();
    let (mut app, scratch) = fixture(&id).await;
    let original = server(&id, "original");
    let original_pin = original.device.cert_fingerprint.clone();
    let (_, Json(owner)) = managed::provision(State(app.clone()), local_peer(), original)
        .await
        .unwrap();

    // Only the public ID is reused. The second server has a different
    // managed claim, device identity and certificate, and a normal lease.
    Arc::get_mut(&mut app)
        .unwrap()
        .config
        .managed_swarm_lease_secs = 30 * 86400;
    let other = server(&owner.swarm.id, "unrelated");
    let other_pin = other.device.cert_fingerprint.clone();
    let replacement = managed::provision(State(app.clone()), local_peer(), other).await;
    if let Err(err) = replacement {
        scratch.cleanup().await;
        assert!(
            err.status.is_client_error(),
            "unexpected provisioning error: {err:?}"
        );
        return;
    }

    let join = demo::join(
        State(app.clone()),
        local_peer(),
        Ok(Json(DemoJoinRequest {
            device: registration("new-tv", DeviceType::Client),
        })),
    )
    .await;
    let tv = match join {
        Err(err)
            if matches!(
                err.status,
                StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
            ) =>
        {
            scratch.cleanup().await;
            return;
        }
        result => result.unwrap().0,
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        format!("Bearer {}", tv.access_token).parse().unwrap(),
    );
    let Json(roster) = swarms::devices(State(app), Default::default(), headers, Path(tv.swarm.id))
        .await
        .unwrap();
    scratch.cleanup().await;
    assert!(
        !roster
            .devices
            .iter()
            .any(|d| d.cert_fingerprint == other_pin),
        "a fresh demo token returned the unrelated owner's certificate in the TV roster"
    );
    assert!(roster
        .devices
        .iter()
        .any(|d| d.cert_fingerprint == original_pin));
}

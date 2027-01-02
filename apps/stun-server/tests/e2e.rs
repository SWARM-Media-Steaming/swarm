//! End-to-end exercise of the Phase 1 exit criteria, fully in-process:
//! account → swarm → join codes → two device registrations → WSS presence →
//! signal relay → roster fetch → revocation.

use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::sync::Arc;
use stun_server::config::Config;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::oauth::ProviderAccess;
use stun_server::security::BruteForceBlocker;
use stun_server::state::AppState;
use swarm_core::rest::{
    ActivationStatus, ActivationStatusResponse, CreateActivationResponse, DeviceRegistration,
    DeviceType, ProvisionManagedSwarmResponse, RegisterDeviceRequest, RegisterDeviceResponse,
    SwarmDevicesResponse,
};
use swarm_core::signal::{Candidate, CandidateKind, SignalMessage, SignalPayload};
use swarm_core::PROTOCOL_VERSION;
use tokio_tungstenite::tungstenite::Message as WsMessage;

#[path = "support/fake_provider.rs"]
mod fake_provider;
use fake_provider::FakeProvider;

async fn spawn_server() -> (String, stun_server::db::ScratchDb) {
    spawn_server_with_activation_ttl(600).await
}

fn e2e_admin_url() -> String {
    std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into())
}

async fn spawn_server_with_activation_ttl(
    activation_ttl_secs: i64,
) -> (String, stun_server::db::ScratchDb) {
    let (base, scratch, _) = spawn_server_with_db(activation_ttl_secs).await;
    (base, scratch)
}

async fn spawn_server_with_db(
    activation_ttl_secs: i64,
) -> (String, stun_server::db::ScratchDb, sqlx::PgPool) {
    let (db, scratch) = stun_server::db::connect_scratch_db(&e2e_admin_url(), "e2e")
        .await
        .unwrap();
    let base = spawn_with_db(db.clone(), activation_ttl_secs).await;
    (base, scratch, db)
}

enum DirectCleanup {
    Scratch(stun_server::db::ScratchDb),
    Schema { url: String, name: String },
}

impl DirectCleanup {
    async fn cleanup(self) {
        match self {
            Self::Scratch(scratch) => scratch.cleanup().await,
            Self::Schema { url, name } => {
                let pool = sqlx::postgres::PgPoolOptions::new()
                    .max_connections(1)
                    .connect(&url)
                    .await
                    .unwrap();
                sqlx::query(&format!("DROP SCHEMA IF EXISTS {name} CASCADE"))
                    .execute(&pool)
                    .await
                    .unwrap();
                pool.close().await;
            }
        }
    }
}

/// Database the account tests can query directly. `SWARM_TEST_POSTGRES_URL`
/// exercises the versioned migrations in an isolated schema. Otherwise each
/// test gets a scratch database with the startup schema.
async fn open_direct_db() -> (sqlx::PgPool, DirectCleanup) {
    let Ok(url) = std::env::var("SWARM_TEST_POSTGRES_URL") else {
        let (db, scratch) = stun_server::db::connect_scratch_db(&e2e_admin_url(), "platform")
            .await
            .unwrap();
        return (db, DirectCleanup::Scratch(scratch));
    };
    let schema = format!("test_{}", stun_server::security::new_id());
    let root = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&root)
        .await
        .unwrap();
    let mut conn = root.acquire().await.unwrap();
    let search_path = format!("SET search_path TO {schema}");
    sqlx::query(&search_path).execute(&mut *conn).await.unwrap();
    sqlx::migrate!().run(&mut *conn).await.unwrap();
    drop(conn);
    root.close().await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(move |conn, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&search_path).execute(&mut *conn).await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .unwrap();
    (
        pool,
        DirectCleanup::Schema {
            url,
            name: schema,
        },
    )
}

async fn spawn_with_db(db: sqlx::PgPool, activation_ttl_secs: i64) -> String {
    spawn_with_demo(
        db,
        activation_ttl_secs,
        Default::default(),
        stun_server::security::AllocationLimiter::new(30, std::time::Duration::from_secs(3600)),
    )
    .await
}

async fn spawn_with_demo(
    db: sqlx::PgPool,
    activation_ttl_secs: i64,
    demo: stun_server::config::DemoConfig,
    demo_allocations: stun_server::security::AllocationLimiter,
) -> String {
    spawn_app(
        db,
        activation_ttl_secs,
        demo,
        demo_allocations,
        "http://test.invalid",
        None,
        ProviderAccess::default(),
    )
    .await
}

/// `passkey_rp_id` set serves passkeys for that domain; the tests' own
/// address is plain HTTP on an IP, where passkeys are off.
async fn spawn_app(
    db: sqlx::PgPool,
    activation_ttl_secs: i64,
    demo: stun_server::config::DemoConfig,
    demo_allocations: stun_server::security::AllocationLimiter,
    public_url: &str,
    passkey_rp_id: Option<&str>,
    providers: ProviderAccess,
) -> String {
    let passkeys = passkey_rp_id
        .map(|rp_id| stun_server::config::PasskeyConfig::resolve(public_url, Some(rp_id)).unwrap());
    let config = Config {
        database_url: "scratch".into(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        reflector_ports: vec![443, 3478],
        public_url: public_url.into(),
        session_ttl_secs: 3600,
        join_code_ttl_secs: 900,
        activation_ttl_secs,
        managed_swarm_lease_secs: 2_592_000,
        managed_swarm_max_clients: 20,
        demo,
        smtp: None,
        admin_emails: vec!["boss@example.com".into()],
        secret_key: Some([9u8; 32]),
    };
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        demo_allocations,
        activation_allocations: stun_server::security::AllocationLimiter::new(
            20,
            std::time::Duration::from_secs(3600),
        ),
        managed_swarm_allocations: stun_server::security::AllocationLimiter::new(
            5,
            std::time::Duration::from_secs(3600),
        ),
        desktop_auth_allocations: stun_server::security::AllocationLimiter::new(
            30,
            std::time::Duration::from_secs(3600),
        ),
        http: reqwest::Client::new(),
        mailer: Mailer::from_config(None),
    });
    let telemetry = state.db.clone();
    let router = stun_server::routes::build_router_with_providers(
        state,
        None,
        telemetry,
        passkeys.as_ref(),
        providers,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    format!("http://{addr}")
}

/// The real binary, as the container runs it: a deploy stops it with SIGTERM.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_closes_websocket_sessions_and_exits_within_five_seconds() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let (pool, scratch) = stun_server::db::connect_scratch_db(&e2e_admin_url(), "sigterm")
        .await
        .unwrap();
    pool.close().await;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_swarm-stun-server"))
        .env_clear()
        .env("SWARM_DATABASE_URL", scratch.url())
        .env("SWARM_HTTP_BIND", format!("127.0.0.1:{port}"))
        .env("SWARM_REFLECTOR_PORTS", "")
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();
    let started = std::time::Instant::now();
    while http.get(format!("{base}/health")).send().await.is_err() {
        assert!(started.elapsed().as_secs() < 30, "server did not start");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let owner: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": "aa".repeat(32),
            "claim_token": "bb".repeat(32),
            "swarm_name": "Test SWARM",
            "device": registration("Test Server", DeviceType::Server, "server", "11"),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = format!("ws://127.0.0.1:{port}/api/v1/ws");
    let (mut signed_in, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let hello = SignalMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        access_token: owner.access_token.clone(),
        device_id: owner.device_id.clone(),
        capabilities: None,
    };
    signed_in
        .send(WsMessage::Text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    let ack = signed_in.next().await.unwrap().unwrap();
    assert!(ack.to_text().unwrap().contains("hello_ack"), "{ack:?}");
    // A socket still in its handshake must not hold the server up either.
    let (mut greeting, _) = tokio_tungstenite::connect_async(&url).await.unwrap();

    let stopped = std::time::Instant::now();
    assert!(std::process::Command::new("kill")
        .args(["-TERM", &server.id().unwrap().to_string()])
        .status()
        .unwrap()
        .success());
    for socket in [&mut signed_in, &mut greeting] {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("session was not closed")
            .unwrap()
            .unwrap();
        let WsMessage::Close(Some(close)) = frame else {
            panic!("expected a close frame, got {frame:?}");
        };
        assert_eq!(close.code, CloseCode::Restart);
        // Reading on sends the close reply, as a real client does.
        while let Some(Ok(_)) = socket.next().await {}
    }
    let status = tokio::time::timeout(std::time::Duration::from_secs(5), server.wait())
        .await
        .expect("server did not exit")
        .unwrap();
    assert!(status.success(), "{status}");
    assert!(stopped.elapsed() < std::time::Duration::from_secs(5));
    scratch.cleanup().await;
}

#[tokio::test]
async fn expired_activation_cannot_be_approved_or_looked_up() {
    let (base, scratch) = spawn_server_with_activation_ttl(-1).await;
    let http = reqwest::Client::new();
    let owner: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": "aa".repeat(32),
            "claim_token": "bb".repeat(32),
            "swarm_name": "Test SWARM",
            "device": registration("Test Server", DeviceType::Server, "server", "11"),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let activation: CreateActivationResponse = http
        .post(format!("{base}/api/v1/activations"))
        .json(&serde_json::json!({
            "device": registration("Test TV", DeviceType::Client, "tv", "22")
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let status: ActivationStatusResponse = http
        .get(format!(
            "{base}/api/v1/activations/{}",
            activation.activation_id
        ))
        .bearer_auth(&activation.poll_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status.status, ActivationStatus::Expired);
    let lookup = http
        .post(format!("{base}/api/v1/activations/lookup"))
        .bearer_auth(&owner.access_token)
        .json(&serde_json::json!({"code": activation.code}))
        .send()
        .await
        .unwrap();
    assert_eq!(lookup.status(), reqwest::StatusCode::NOT_FOUND);
    scratch.cleanup().await;
}

struct Browser {
    client: reqwest::Client,
    base: String,
    session: String,
    csrf: String,
}

impl Browser {
    async fn login_fresh_account(base: &str, email: &str) -> Self {
        let client = reqwest::Client::new();
        let response = client
            .post(format!("{base}/api/v1/auth/register"))
            .json(&serde_json::json!({"email": email, "password": "correct horse battery"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 201);
        let response = client
            .post(format!("{base}/api/v1/auth/login"))
            .json(&serde_json::json!({"email": email, "password": "correct horse battery"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        Self::from_sign_in(base, &response)
    }

    /// The browser a successful sign-in response leaves signed in.
    fn from_sign_in(base: &str, response: &reqwest::Response) -> Self {
        let session = set_cookie(response, "swarm_session").unwrap_or_default();
        let csrf = set_cookie(response, "swarm_csrf").unwrap_or_default();
        assert!(
            !session.is_empty() && !csrf.is_empty(),
            "sign-in must set both cookies"
        );
        Self {
            client: reqwest::Client::new(),
            base: base.to_string(),
            session,
            csrf,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base))
            .header(
                "cookie",
                format!("swarm_session={}; swarm_csrf={}", self.session, self.csrf),
            )
            .header("x-swarm-csrf", &self.csrf)
    }
}

/// The value a response sets for the named cookie.
fn set_cookie(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok()?.split(';').next()?.split_once('='))
        .find(|(cookie, _)| *cookie == name)
        .map(|(_, value)| value.to_string())
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_connect(base: &str, device_id: &str, token: &str) -> WsStream {
    let ws_url = base.replace("http://", "ws://") + "/api/v1/ws";
    let (mut stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let hello = SignalMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        access_token: token.to_string(),
        device_id: device_id.to_string(),
        capabilities: None,
    };
    stream
        .send(WsMessage::Text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    let ack = recv_signal(&mut stream).await;
    match ack {
        SignalMessage::HelloAck {
            observed_addr,
            reflector_ports,
            ..
        } => {
            assert_eq!(reflector_ports, vec![443, 3478]);
            assert!(observed_addr.starts_with("127.0.0.1:"));
        }
        other => panic!("expected hello_ack, got {other:?}"),
    }
    stream
}

async fn recv_signal(stream: &mut WsStream) -> SignalMessage {
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("timed out waiting for signal frame")
            .expect("socket closed")
            .expect("socket error");
        if let WsMessage::Text(text) = frame {
            return serde_json::from_str(&text).unwrap();
        }
    }
}

fn registration(
    name: &str,
    device_type: DeviceType,
    machine: &str,
    fp_byte: &str,
) -> DeviceRegistration {
    DeviceRegistration {
        name: name.into(),
        device_type,
        machine_id: machine.into(),
        cert_fingerprint: fp_byte.repeat(32),
        platform: "test".into(),
        app_version: "0.1.0".into(),
        metadata: [("hostname".to_string(), name.to_string())].into(),
    }
}

#[tokio::test]
async fn full_phase1_flow() {
    let (base, scratch) = spawn_server().await;
    let browser = Browser::login_fresh_account(&base, "jerrod@example.com").await;

    // Create a swarm and two single-use join codes.
    let swarm: serde_json::Value = browser
        .request(reqwest::Method::POST, "/api/v1/swarms")
        .json(&serde_json::json!({"name": "Home"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let swarm_id = swarm["id"].as_str().unwrap().to_string();
    let mut codes = Vec::new();
    for _ in 0..2 {
        let code: serde_json::Value = browser
            .request(
                reqwest::Method::POST,
                &format!("/api/v1/swarms/{swarm_id}/codes"),
            )
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        codes.push(code["code"].as_str().unwrap().to_string());
    }

    // Register two devices with the codes (no session — pure device flow).
    let anon = reqwest::Client::new();
    let register = |code: String, reg: DeviceRegistration| {
        let anon = anon.clone();
        let base = base.clone();
        async move {
            let response = anon
                .post(format!("{base}/api/v1/devices/register"))
                .json(&RegisterDeviceRequest { code, device: reg })
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 201);
            response.json::<RegisterDeviceResponse>().await.unwrap()
        }
    };
    let media_server = register(
        codes[0].clone(),
        registration("Media Server", DeviceType::Server, "m1", "aa"),
    )
    .await;
    let tv_client = register(
        codes[1].clone(),
        registration("Living Room TV", DeviceType::Client, "m2", "bb"),
    )
    .await;
    assert_eq!(media_server.swarm.name, "Home");

    // A used code must not redeem twice.
    let reuse = anon
        .post(format!("{base}/api/v1/devices/register"))
        .json(&RegisterDeviceRequest {
            code: codes[0].clone(),
            device: registration("Sneaky", DeviceType::Client, "m3", "cc"),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(reuse.status(), 401);
    let my_devices: serde_json::Value = browser
        .request(reqwest::Method::GET, "/api/v1/me/devices")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let registered = my_devices["devices"].as_array().unwrap();
    assert_eq!(registered.len(), 2);
    assert!(
        registered.iter().all(|device| device["name"] != "Sneaky"),
        "failed registration must roll its device row back"
    );

    // Server device connects to signaling; then the TV connects and the
    // server should be told the TV came online.
    let mut server_ws =
        ws_connect(&base, &media_server.device_id, &media_server.access_token).await;
    let mut tv_ws = ws_connect(&base, &tv_client.device_id, &tv_client.access_token).await;
    match recv_signal(&mut server_ws).await {
        SignalMessage::Presence {
            device_id,
            online,
            device_type,
            ..
        } => {
            assert_eq!(device_id, tv_client.device_id);
            assert!(online);
            assert_eq!(device_type, DeviceType::Client);
        }
        other => panic!("expected presence, got {other:?}"),
    }

    // TV sends a hole-punch offer to the server; it arrives with `from` stamped.
    let offer = SignalMessage::Signal {
        from: None,
        to: media_server.device_id.clone(),
        payload: SignalPayload::Offer {
            punch_id: "p1".into(),
            candidates: vec![Candidate {
                kind: CandidateKind::Lan,
                ip: "192.168.1.20".into(),
                port: 40001,
            }],
            cert_fingerprint: "bb".repeat(32),
        },
    };
    tv_ws
        .send(WsMessage::Text(serde_json::to_string(&offer).unwrap()))
        .await
        .unwrap();
    match recv_signal(&mut server_ws).await {
        SignalMessage::Signal {
            from,
            payload: SignalPayload::Offer { punch_id, .. },
            ..
        } => {
            assert_eq!(from.as_deref(), Some(tv_client.device_id.as_str()));
            assert_eq!(punch_id, "p1");
        }
        other => panic!("expected relayed offer, got {other:?}"),
    }

    // Device-side roster fetch (Bearer): both devices, TV online, fingerprints pinned.
    let roster: swarm_core::rest::SwarmDevicesResponse = anon
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(&media_server.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(roster.devices.len(), 2);
    let tv_row = roster
        .devices
        .iter()
        .find(|d| d.device_id == tv_client.device_id)
        .unwrap();
    assert!(tv_row.online);
    assert_eq!(tv_row.cert_fingerprint, "bb".repeat(32));
    assert_eq!(
        tv_row.metadata.get("hostname").map(String::as_str),
        Some("Living Room TV")
    );

    // Revoke the TV from the browser; its token dies and the server hears it went offline.
    browser
        .request(
            reqwest::Method::DELETE,
            &format!("/api/v1/devices/{}", tv_client.device_id),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let denied = anon
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(&tv_client.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);
    // Presence events from the other device can still be queued ahead of
    // the asynchronous revocation notification. Ignore those rather than
    // making message scheduling part of this test's contract.
    loop {
        match recv_signal(&mut tv_ws).await {
            SignalMessage::Error { code, .. } => {
                assert_eq!(code, "revoked");
                break;
            }
            SignalMessage::Presence { .. } => continue,
            other => panic!("expected revoked error, got {other:?}"),
        }
    }
    scratch.cleanup().await;
}

#[tokio::test]
async fn leave_swarm_removes_only_that_membership() {
    let (base, scratch) = spawn_server().await;
    let browser = Browser::login_fresh_account(&base, "multi-swarm@example.com").await;
    let anon = reqwest::Client::new();

    // Two swarms owned by the same account, one join code each.
    let mut swarm_ids = Vec::new();
    let mut codes = Vec::new();
    for name in ["Home", "Cabin"] {
        let swarm: serde_json::Value = browser
            .request(reqwest::Method::POST, "/api/v1/swarms")
            .json(&serde_json::json!({"name": name}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        swarm_ids.push(swarm["id"].as_str().unwrap().to_string());
        let code: serde_json::Value = browser
            .request(
                reqwest::Method::POST,
                &format!("/api/v1/swarms/{}/codes", swarm_ids.last().unwrap()),
            )
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        codes.push(code["code"].as_str().unwrap().to_string());
    }

    // Register into the first swarm, then join the second with the device's own token.
    let registered: RegisterDeviceResponse = anon
        .post(format!("{base}/api/v1/devices/register"))
        .json(&RegisterDeviceRequest {
            code: codes[0].clone(),
            device: registration("Roamer", DeviceType::Both, "roam1", "dd"),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    anon.post(format!("{base}/api/v1/swarms/join"))
        .bearer_auth(&registered.access_token)
        .json(&serde_json::json!({"code": codes[1]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let devices_before: serde_json::Value = browser
        .request(reqwest::Method::GET, "/api/v1/me/devices")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let swarms_before = devices_before["devices"][0]["swarms"].as_array().unwrap();
    assert_eq!(
        swarms_before.len(),
        2,
        "device should be in both swarms before leaving either"
    );

    // Leave the first swarm only.
    let left = anon
        .delete(format!(
            "{base}/api/v1/swarms/{}/devices/{}",
            swarm_ids[0], registered.device_id
        ))
        .bearer_auth(&registered.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(left.status(), 200);

    let devices_after: serde_json::Value = browser
        .request(reqwest::Method::GET, "/api/v1/me/devices")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let swarms_after = devices_after["devices"][0]["swarms"].as_array().unwrap();
    assert_eq!(
        swarms_after.len(),
        1,
        "leaving one swarm must not touch the other membership"
    );
    assert_eq!(swarms_after[0]["id"].as_str().unwrap(), swarm_ids[1]);

    // Leaving again is a harmless no-op, not an error.
    let repeat = anon
        .delete(format!(
            "{base}/api/v1/swarms/{}/devices/{}",
            swarm_ids[0], registered.device_id
        ))
        .bearer_auth(&registered.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(repeat.status(), 200);

    // The device can no longer see the roster of a swarm it left.
    let denied = anon
        .get(format!("{base}/api/v1/swarms/{}/devices", swarm_ids[0]))
        .bearer_auth(&registered.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    scratch.cleanup().await;
}

#[tokio::test]
async fn leave_swarm_is_self_only() {
    let (base, scratch) = spawn_server().await;
    let browser = Browser::login_fresh_account(&base, "self-only@example.com").await;
    let anon = reqwest::Client::new();

    let swarm: serde_json::Value = browser
        .request(reqwest::Method::POST, "/api/v1/swarms")
        .json(&serde_json::json!({"name": "Shared"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let swarm_id = swarm["id"].as_str().unwrap().to_string();
    let mut codes = Vec::new();
    for _ in 0..2 {
        let code: serde_json::Value = browser
            .request(
                reqwest::Method::POST,
                &format!("/api/v1/swarms/{swarm_id}/codes"),
            )
            .json(&serde_json::json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        codes.push(code["code"].as_str().unwrap().to_string());
    }

    let device_a: RegisterDeviceResponse = anon
        .post(format!("{base}/api/v1/devices/register"))
        .json(&RegisterDeviceRequest {
            code: codes[0].clone(),
            device: registration("A", DeviceType::Client, "a1", "ee"),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let device_b: RegisterDeviceResponse = anon
        .post(format!("{base}/api/v1/devices/register"))
        .json(&RegisterDeviceRequest {
            code: codes[1].clone(),
            device: registration("B", DeviceType::Client, "b1", "ff"),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    // A tries to remove B's membership using A's own token — forbidden.
    let denied = anon
        .delete(format!(
            "{base}/api/v1/swarms/{swarm_id}/devices/{}",
            device_b.device_id
        ))
        .bearer_auth(&device_a.access_token)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);

    // B is still in the roster.
    let roster: swarm_core::rest::SwarmDevicesResponse = anon
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(&device_b.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(roster
        .devices
        .iter()
        .any(|d| d.device_id == device_b.device_id));
    scratch.cleanup().await;
}

#[tokio::test]
async fn ws_rejects_bad_token_and_wrong_protocol() {
    let (base, scratch) = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/api/v1/ws";

    let (mut stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let hello = SignalMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        access_token: "bogus".into(),
        device_id: "nobody".into(),
        capabilities: None,
    };
    stream
        .send(WsMessage::Text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    match recv_signal(&mut stream).await {
        SignalMessage::Error { code, .. } => assert_eq!(code, "unauthorized"),
        other => panic!("expected unauthorized, got {other:?}"),
    }

    let (mut stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let hello = SignalMessage::Hello {
        protocol_version: PROTOCOL_VERSION + 1,
        access_token: "x".into(),
        device_id: "y".into(),
        capabilities: None,
    };
    stream
        .send(WsMessage::Text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    match recv_signal(&mut stream).await {
        SignalMessage::Error { code, .. } => assert_eq!(code, "protocol_version"),
        other => panic!("expected protocol_version error, got {other:?}"),
    }
    scratch.cleanup().await;
}

#[tokio::test]
async fn csrf_and_auth_gates() {
    let (base, scratch) = spawn_server().await;
    let browser = Browser::login_fresh_account(&base, "gates@example.com").await;

    // Mutation without the CSRF header is refused.
    let no_csrf = browser
        .client
        .post(format!("{base}/api/v1/swarms"))
        .header(
            "cookie",
            format!(
                "swarm_session={}; swarm_csrf={}",
                browser.session, browser.csrf
            ),
        )
        .json(&serde_json::json!({"name": "Nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);

    // Anonymous swarm listing is refused.
    let anon = reqwest::Client::new();
    let denied = anon
        .get(format!("{base}/api/v1/swarms"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 401);

    // Weak password is refused at registration.
    let weak = anon
        .post(format!("{base}/api/v1/auth/register"))
        .json(&serde_json::json!({"email": "weak@example.com", "password": "short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(weak.status(), 400);
    scratch.cleanup().await;
}

#[tokio::test]
async fn managed_swarm_tv_activation_is_owner_approved_and_certificate_bound() {
    let (base, scratch) = spawn_server().await;
    let http = reqwest::Client::new();
    let swarm_id = "ab".repeat(32);
    let claim = "cd".repeat(32);
    let owner_device = registration("Living Room Server", DeviceType::Server, "media-1", "11");

    let provision: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": swarm_id,
            "claim_token": claim,
            "swarm_name": "Living Room SWARM",
            "device": owner_device,
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(provision.swarm.name, "Living Room SWARM");

    // Retrying the stable owner claim is idempotent and rotates only the
    // bearer access token, not the swarm or owner device identity.
    let renewed: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": swarm_id,
            "claim_token": claim,
            "swarm_name": "Living Room SWARM",
            "device": registration("Living Room Server", DeviceType::Server, "media-1", "11"),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renewed.device_id, provision.device_id);
    assert_eq!(renewed.swarm.id, provision.swarm.id);

    let activation: CreateActivationResponse = http
        .post(format!("{base}/api/v1/activations"))
        .json(&serde_json::json!({
            "device": registration("Family Room TV", DeviceType::Client, "tv-1", "22")
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(activation.code.len(), 8);

    let pending: ActivationStatusResponse = http
        .get(format!(
            "{base}/api/v1/activations/{}",
            activation.activation_id
        ))
        .bearer_auth(&activation.poll_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending.status, ActivationStatus::Pending);

    let preview: serde_json::Value = http
        .post(format!("{base}/api/v1/activations/lookup"))
        .bearer_auth(&renewed.access_token)
        .json(&serde_json::json!({"code": activation.code}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview["device_name"], "Family Room TV");

    let approved: ActivationStatusResponse = http
        .post(format!(
            "{base}/api/v1/activations/{}/approve",
            activation.activation_id
        ))
        .bearer_auth(&renewed.access_token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(approved.status, ActivationStatus::Approved);

    let roster: SwarmDevicesResponse = http
        .get(format!("{base}/api/v1/swarms/{}/devices", renewed.swarm.id))
        .bearer_auth(&activation.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let tv = roster
        .devices
        .iter()
        .find(|d| d.name == "Family Room TV")
        .unwrap();
    assert_eq!(tv.cert_fingerprint, "22".repeat(32));

    let reused = http
        .post(format!("{base}/api/v1/activations/lookup"))
        .bearer_auth(&renewed.access_token)
        .json(&serde_json::json!({"code": activation.code}))
        .send()
        .await
        .unwrap();
    assert_eq!(reused.status(), reqwest::StatusCode::NOT_FOUND);

    // An already-connected TV can request another activation with its
    // current bearer token. Approval adds that same certificate-bound
    // device to the second swarm instead of rotating its credential or
    // creating a duplicate device row.
    let second_owner: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": "ef".repeat(32),
            "claim_token": "01".repeat(32),
            "swarm_name": "Bedroom SWARM",
            "device": registration("Bedroom Server", DeviceType::Server, "media-2", "33"),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_activation: CreateActivationResponse = http
        .post(format!("{base}/api/v1/activations"))
        .bearer_auth(&activation.access_token)
        .json(&serde_json::json!({
            "device": registration("Family Room TV", DeviceType::Client, "tv-1", "22")
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_preview: serde_json::Value = http
        .post(format!("{base}/api/v1/activations/lookup"))
        .bearer_auth(&second_owner.access_token)
        .json(&serde_json::json!({"code": second_activation.code}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    http.post(format!(
        "{base}/api/v1/activations/{}/approve",
        second_preview["activation_id"].as_str().unwrap()
    ))
    .bearer_auth(&second_owner.access_token)
    .json(&serde_json::json!({}))
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    let second_roster: SwarmDevicesResponse = http
        .get(format!(
            "{base}/api/v1/swarms/{}/devices",
            second_owner.swarm.id
        ))
        .bearer_auth(&activation.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_tv = second_roster
        .devices
        .iter()
        .find(|d| d.name == "Family Room TV")
        .unwrap();
    assert_eq!(second_tv.device_id, tv.device_id);
    scratch.cleanup().await;
}

#[tokio::test]
async fn verified_owner_enrollment_rotation_and_private_metrics() {
    use reqwest::{Method, StatusCode};
    use serde_json::{json, Value};
    use stun_server::security::{generate_token, token_hash};
    let (db, cleanup) = open_direct_db().await;
    let base = spawn_with_db(db.clone(), 600).await;
    let owner = Browser::login_fresh_account(&base, "owner@example.test").await;
    let stranger = Browser::login_fresh_account(&base, "other@example.test").await;
    let http = reqwest::Client::new();
    let post = |route| http.post(format!("{base}/api/platform/v1/{route}"));
    let swarm_id = generate_token();
    let claim = generate_token();
    let credential = generate_token();
    let next = generate_token();
    let mut desktop = registration("Home", DeviceType::Server, "test-server", "ab");
    desktop
        .metadata
        .insert("peer_addr".into(), "192.168.1.2:8544".into());
    http.post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&json!({
            "swarm_id": swarm_id, "claim_token": claim, "swarm_name": "Home",
            "device": desktop,
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let saved_addresses: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM device_metadata WHERE key = 'peer_addr'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(saved_addresses, 0);
    let enrollment = |token: &str| {
        post("enrollments").json(&json!({
            "swarm_id": swarm_id, "claim_token": claim, "credential_hash": token_hash(token),
        }))
    };
    let link: Value = enrollment(&credential)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let claim_route = "/api/platform/v1/enrollments/claim";
    assert_eq!(
        owner
            .request(Method::POST, claim_route)
            .json(&link)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // Inject the hash of a known fixture token, as if a test mail delivery
    // had captured the verification link. No test logs or real SMTP needed.
    sqlx::query(
        "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
                 SELECT $1, id, 'verify', $2 FROM users WHERE email = $3",
    )
    .bind(token_hash("test-verification"))
    .bind(stun_server::db::now() + 90)
    .bind("owner@example.test")
    .execute(&db)
    .await
    .unwrap();
    http.post(format!("{base}/api/v1/auth/verify"))
        .json(&json!({"token": "test-verification"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let server: Value = owner
        .request(Method::POST, claim_route)
        .json(&link)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let server_path = format!(
        "/api/platform/v1/servers/{}",
        server["id"].as_str().unwrap()
    );
    assert_eq!(
        owner
            .request(Method::POST, claim_route)
            .json(&link)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        stranger
            .request(Method::PUT, &server_path)
            .json(&json!({"name": "Stolen"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        stranger
            .request(Method::DELETE, &server_path)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let heartbeat = |token: &str| {
        post("heartbeat")
            .bearer_auth(token)
            .json(&json!({"app_version":"1.2.3"}))
    };
    let beat: Value = heartbeat(&credential)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(beat["analytics"], false);
    assert_eq!(beat["connection_reports"], true);
    heartbeat(&credential)
        .header("x-swarm-quic-connections", 2)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let current_count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT active_quic FROM server_connection_counts WHERE server_id = $1",
        )
        .bind(server["id"].as_str().unwrap())
        .fetch_optional(&db)
    };
    assert_eq!(current_count().await.unwrap(), None);
    let event = json!({"events": [{
        "id": stun_server::security::new_id(), "ended_at": stun_server::db::now(), "duration_seconds": 60, "transport": "quic"
    }]});
    let telemetry = |batch: &Value| post("telemetry").bearer_auth(&credential).json(batch);
    assert_eq!(
        telemetry(&event).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let preferences = "/api/platform/v1/preferences";
    owner
        .request(Method::PUT, preferences)
        .json(&json!({"analytics": true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for count in [2, 0] {
        heartbeat(&credential)
            .header("x-swarm-quic-connections", count)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(current_count().await.unwrap(), Some(count));
    }
    let peak: i64 = sqlx::query_scalar("SELECT MAX(peak) FROM daily_peak_connections")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(peak, 2);
    let day = stun_server::db::now() / 86400 * 86400;
    let report = json!({"events": [], "reports": [{
        "id": stun_server::security::new_id(), "day": day, "direct": 2, "relayed": 1,
        "handshake_failures": 1, "punch_failures": 2, "stream_errors": 3, "bytes": 8192
    }]});
    for _ in 0..2 {
        telemetry(&report)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let reports: Vec<(i64, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT direct, relayed, handshake_failures, punch_failures, stream_errors, bytes FROM connection_reports"
    ).fetch_all(&db).await.unwrap();
    assert_eq!(reports, [(2, 1, 1, 2, 3, 8192)]);
    let mut invalid = report.clone();
    invalid["reports"][0]["message"] = json!("private diagnostic");
    assert_eq!(
        telemetry(&invalid).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut private = event.clone();
    private["events"][0]["title"] = json!("Private fixture");
    assert_eq!(
        telemetry(&private).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    for _ in 0..2 {
        telemetry(&event)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let stats = format!("{server_path}/statistics");
    let result: Value = owner
        .request(Method::GET, &stats)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result, json!({"connections": 1, "duration_seconds": 60}));
    assert_eq!(
        stranger
            .request(Method::GET, &stats)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    owner
        .request(Method::PUT, preferences)
        .json(&json!({"analytics": false}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(current_count().await.unwrap(), None);
    let reports: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM connection_reports")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(reports, 0);
    let result: Value = owner
        .request(Method::GET, &stats)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(result, json!({"connections": 0, "duration_seconds": 0}));

    let rotation: Value = enrollment(&next)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let rotated: Value = owner
        .request(Method::POST, claim_route)
        .json(&rotation)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(server["id"], rotated["id"]);
    assert_eq!(
        heartbeat(&credential).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    heartbeat(&next)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    owner
        .request(Method::DELETE, "/api/v1/auth/account")
        .json(&json!({"password": "correct horse battery"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        heartbeat(&next).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    cleanup.cleanup().await;
}

#[tokio::test]
async fn password_reset_is_single_use_and_revokes_existing_sessions() {
    use reqwest::{Method, StatusCode};
    use serde_json::json;
    let (db, cleanup) = open_direct_db().await;
    let base = spawn_with_db(db.clone(), 600).await;
    let browser = Browser::login_fresh_account(&base, "recovery@example.test").await;
    let http = reqwest::Client::new();

    sqlx::query(
        "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at)
                 SELECT $1, id, 'reset', $2 FROM users WHERE email = $3",
    )
    .bind(stun_server::security::token_hash("test-reset"))
    .bind(stun_server::db::now() + 90)
    .bind("recovery@example.test")
    .execute(&db)
    .await
    .unwrap();
    let reset = || {
        http.post(format!("{base}/api/v1/auth/reset"))
            .json(&json!({"token": "test-reset", "new_password":"recovered strong password"}))
    };
    assert_eq!(reset().send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        reset().send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let session: serde_json::Value = browser
        .request(Method::GET, "/api/v1/auth/session")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["authenticated"], false);
    let login = |password| {
        http.post(format!("{base}/api/v1/auth/login"))
            .json(&json!({"email": "recovery@example.test", "password": password}))
    };
    assert_eq!(
        login("correct horse battery")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        login("recovered strong password")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    cleanup.cleanup().await;
}

/// Verify an account the way the emailed link does, without SMTP: plant a
/// known verification token and redeem it through the API.
async fn verify_email_via_api(base: &str, pool: &sqlx::PgPool, email: &str) {
    let token = format!("{:064x}", 0xfeed_u64 + email.len() as u64);
    sqlx::query(
        "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) \
         SELECT $1, id, 'verify', 9999999999 FROM users WHERE email = $2",
    )
    .bind(stun_server::security::token_hash(&token))
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    let response = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/verify"))
        .json(&serde_json::json!({"token": token}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn bootstrap_admin_needs_verification_and_admin_actions_are_guarded() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let boss = Browser::login_fresh_account(&base, "boss@example.com").await;
    let session: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/auth/session")
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(session["is_admin"], false, "unverified bootstrap email must not be admin");
    let denied = boss.request(reqwest::Method::GET, "/api/v1/admin/users").send().await.unwrap();
    assert_eq!(denied.status(), 403);

    verify_email_via_api(&base, &pool, "boss@example.com").await;
    let users: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/users")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let me = users["users"].as_array().unwrap().iter()
        .find(|u| u["email"] == "boss@example.com").unwrap().clone();
    assert_eq!(me["is_admin"], true);
    assert_eq!(me["protected"], true);
    assert_eq!(me["login_count"], 1);
    assert!(me["last_login_at"].is_string());

    let alice = Browser::login_fresh_account(&base, "alice@example.com").await;
    let alice_denied = alice.request(reqwest::Method::GET, "/api/v1/admin/overview").send().await.unwrap();
    assert_eq!(alice_denied.status(), 403);
    let users: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/users")
        .send().await.unwrap().json().await.unwrap();
    let alice_id = users["users"].as_array().unwrap().iter()
        .find(|u| u["email"] == "alice@example.com").unwrap()["id"].as_str().unwrap().to_string();
    let boss_id = me["id"].as_str().unwrap().to_string();

    // Self-protection and bootstrap protection.
    let self_disable = boss
        .request(reqwest::Method::POST, &format!("/api/v1/admin/users/{boss_id}/disabled"))
        .json(&serde_json::json!({"disabled": true})).send().await.unwrap();
    assert_eq!(self_disable.status(), 400);
    boss.request(reqwest::Method::POST, &format!("/api/v1/admin/users/{alice_id}/admin"))
        .json(&serde_json::json!({"admin": true})).send().await.unwrap().error_for_status().unwrap();
    let demote_boss = alice
        .request(reqwest::Method::POST, &format!("/api/v1/admin/users/{boss_id}/admin"))
        .json(&serde_json::json!({"admin": false})).send().await.unwrap();
    assert_eq!(demote_boss.status(), 400, "bootstrap admin cannot be demoted");
    let overview = alice.request(reqwest::Method::GET, "/api/v1/admin/overview").send().await.unwrap();
    assert_eq!(overview.status(), 200, "granted admin takes effect immediately");

    // Disabling signs alice out and blocks password sign-in.
    boss.request(reqwest::Method::POST, &format!("/api/v1/admin/users/{alice_id}/disabled"))
        .json(&serde_json::json!({"disabled": true})).send().await.unwrap().error_for_status().unwrap();
    let after: serde_json::Value = alice
        .request(reqwest::Method::GET, "/api/v1/auth/session")
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(after["authenticated"], false);
    let login = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/login"))
        .json(&serde_json::json!({"email": "alice@example.com", "password": "correct horse battery"}))
        .send().await.unwrap();
    assert_eq!(login.status(), 403);
    let logins: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/logins")
        .send().await.unwrap().json().await.unwrap();
    assert!(logins["logins"].as_array().unwrap().iter()
        .any(|e| e["email"] == "alice@example.com" && e["success"] == false));

    let deleted = boss
        .request(reqwest::Method::DELETE, &format!("/api/v1/admin/users/{alice_id}"))
        .send().await.unwrap();
    assert_eq!(deleted.status(), 200);
    let users: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/users")
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(users["users"].as_array().unwrap().len(), 1);
    scratch.cleanup().await;
}

/// Sign a computer in as `account` and return its desktop token.
async fn desktop_token_for(base: &str, account: &Browser, machine: &str) -> String {
    use base64::Engine;
    use sha2::Digest;
    let http = reqwest::Client::new();
    let verifier = machine.repeat(64);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let started: serde_json::Value = http
        .post(format!("{base}/api/v1/desktop-auth/start"))
        .json(&serde_json::json!({
            "device_name": machine, "machine_id": machine, "platform": "macos",
            "app_version": "0.3.0", "code_challenge": challenge,
        }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let flow_id = started["flow_id"].as_str().unwrap();
    account
        .request(reqwest::Method::POST, &format!("/api/v1/desktop-auth/{flow_id}/approve"))
        .send().await.unwrap().error_for_status().unwrap();
    let approved: serde_json::Value = http
        .post(format!("{base}/api/v1/desktop-auth/token"))
        .json(&serde_json::json!({"flow_id": flow_id, "code_verifier": verifier}))
        .send().await.unwrap().json().await.unwrap();
    approved["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn moving_a_server_is_matched_only_for_one_account() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let http = reqwest::Client::new();
    let alice = Browser::login_fresh_account(&base, "alice@example.com").await;
    let mallory = Browser::login_fresh_account(&base, "mallory@example.com").await;
    let old = desktop_token_for(&base, &alice, "a").await;
    let new = desktop_token_for(&base, &alice, "b").await;
    let stranger = desktop_token_for(&base, &mallory, "c").await;
    let prove = |token: &str, session: &str, role: &str| {
        http.post(format!("{base}/api/v1/desktop-auth/move-proof"))
            .bearer_auth(token)
            .json(&serde_json::json!({"session": session, "role": role}))
            .send()
    };
    let status = |response: reqwest::Response| async move {
        let body: serde_json::Value = response.error_for_status().unwrap().json().await.unwrap();
        body["status"].as_str().unwrap().to_string()
    };

    // Same account: the first computer waits, then both are told it matches.
    let session = "ab".repeat(32);
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "waiting");
    assert_eq!(status(prove(&new, &session, "destination").await.unwrap()).await, "matched");
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "matched");

    // Another account cannot take over a claimed side, whatever it says.
    assert_eq!(status(prove(&stranger, &session, "destination").await.unwrap()).await, "mismatched");
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "matched");

    // Different accounts on the two ends: both computers are refused.
    let session = "cd".repeat(32);
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "waiting");
    assert_eq!(status(prove(&stranger, &session, "destination").await.unwrap()).await, "mismatched");
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "mismatched");

    // Claiming both sides proves nothing about a computer that never asked.
    let session = "ef".repeat(32);
    assert_eq!(status(prove(&stranger, &session, "destination").await.unwrap()).await, "waiting");
    assert_eq!(status(prove(&stranger, &session, "source").await.unwrap()).await, "matched");
    assert_eq!(status(prove(&old, &session, "source").await.unwrap()).await, "mismatched");

    // Signed out, malformed, or someone's invented role.
    assert_eq!(prove("not-a-token", &session, "source").await.unwrap().status(), 401);
    assert_eq!(prove(&old, "short", "source").await.unwrap().status(), 400);
    assert_eq!(prove(&old, &session, "observer").await.unwrap().status(), 422);

    // Nothing readable is stored, and one account cannot fill the table.
    let stored: Vec<String> = sqlx::query_scalar("SELECT session_hash FROM server_move_proofs")
        .fetch_all(&pool).await.unwrap();
    assert!(!stored.is_empty() && !stored.contains(&session));
    let mut refused = false;
    for n in 0..40 {
        let response = prove(&new, &format!("{n:064x}"), "source").await.unwrap();
        refused |= response.status() == 429;
    }
    assert!(refused, "an account's open checks are limited");
    // Expired rows free the limit again.
    sqlx::query("UPDATE server_move_proofs SET expires_at = 0").execute(&pool).await.unwrap();
    assert_eq!(status(prove(&new, &"12".repeat(32), "source").await.unwrap()).await, "waiting");
    scratch.cleanup().await;
}

#[tokio::test]
async fn desktop_sign_in_claims_managed_swarm_and_reports_lan_clients() {
    use base64::Engine;
    use sha2::Digest;
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let http = reqwest::Client::new();
    let boss = Browser::login_fresh_account(&base, "boss@example.com").await;
    verify_email_via_api(&base, &pool, "boss@example.com").await;
    let alice = Browser::login_fresh_account(&base, "alice@example.com").await;

    // 1. The app starts a flow.
    let verifier = "v".repeat(64);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let started: serde_json::Value = http
        .post(format!("{base}/api/v1/desktop-auth/start"))
        .json(&serde_json::json!({
            "device_name": "Den PC", "machine_id": "den", "platform": "macos",
            "app_version": "0.3.0", "code_challenge": challenge,
        }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let flow_id = started["flow_id"].as_str().unwrap().to_string();
    assert!(started["verification_url"].as_str().unwrap().ends_with(&format!("#desktop={flow_id}")));
    let poll = |verifier: String| {
        let http = http.clone();
        let base = base.clone();
        let flow_id = flow_id.clone();
        async move {
            http.post(format!("{base}/api/v1/desktop-auth/token"))
                .json(&serde_json::json!({"flow_id": flow_id, "code_verifier": verifier}))
                .send().await.unwrap()
        }
    };
    let pending: serde_json::Value = poll(verifier.clone()).await.json().await.unwrap();
    assert_eq!(pending["status"], "pending");
    assert_eq!(poll("w".repeat(64)).await.status(), 403, "wrong verifier is refused");

    // 2. The person approves in the browser after matching the code.
    let preview: serde_json::Value = alice
        .request(reqwest::Method::GET, &format!("/api/v1/desktop-auth/{flow_id}"))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(preview["user_code"], started["user_code"]);
    alice.request(reqwest::Method::POST, &format!("/api/v1/desktop-auth/{flow_id}/approve"))
        .send().await.unwrap().error_for_status().unwrap();

    // 3. The app redeems it exactly once.
    let approved: serde_json::Value = poll(verifier.clone()).await.json().await.unwrap();
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["account"]["email"], "alice@example.com");
    let desktop_token = approved["token"].as_str().unwrap().to_string();
    let again: serde_json::Value = poll(verifier.clone()).await.json().await.unwrap();
    assert_eq!(again["status"], "expired");
    let whoami = http.get(format!("{base}/api/v1/desktop-auth/whoami"))
        .bearer_auth(&desktop_token).send().await.unwrap();
    assert_eq!(whoami.status(), 200);

    // The media server's own swarm becomes alice's.
    let owner: ProvisionManagedSwarmResponse = http
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": "cc".repeat(32), "claim_token": "dd".repeat(32), "swarm_name": "Den SWARM",
            "device": registration("Den PC", DeviceType::Server, "den", "33"),
        }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    http.post(format!("{base}/api/v1/managed-swarms/account"))
        .bearer_auth(&owner.access_token)
        .json(&serde_json::json!({"desktop_token": desktop_token}))
        .send().await.unwrap().error_for_status().unwrap();
    let swarms: serde_json::Value = alice
        .request(reqwest::Method::GET, "/api/v1/swarms")
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(swarms["swarms"][0]["name"], "Den SWARM");
    assert_eq!(swarms["swarms"][0]["managed"], true);

    // LAN-paired TVs are reported and visible to the owner and admins.
    http.put(format!("{base}/api/v1/devices/{}/lan-clients", owner.device_id))
        .bearer_auth(&owner.access_token)
        .json(&serde_json::json!({"clients": [{
            "client_key": "k1", "name": "Living room TV", "transport": "quic",
            "platform": "SWARM TV app", "paired_at": 1_700_000_000, "last_seen_at": 1_700_000_500,
        }]}))
        .send().await.unwrap().error_for_status().unwrap();
    let mine: serde_json::Value = alice
        .request(reqwest::Method::GET, "/api/v1/me/devices")
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(mine["devices"][0]["lan_clients"][0]["name"], "Living room TV");
    let devices: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/devices")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let server = devices["devices"].as_array().unwrap().iter()
        .find(|d| d["id"] == owner.device_id.as_str()).unwrap();
    assert_eq!(server["owner_email"], "alice@example.com");
    assert_eq!(server["managed"], true);
    assert_eq!(server["lan_clients"].as_array().unwrap().len(), 1);
    let admin_swarms: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/swarms")
        .send().await.unwrap().json().await.unwrap();
    let den = &admin_swarms["swarms"][0];
    assert_eq!(den["owner_email"], "alice@example.com");
    assert_eq!(den["server_name"], "Den PC");
    let users: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/users")
        .send().await.unwrap().json().await.unwrap();
    assert!(users["users"].as_array().unwrap().iter().all(|u| !u["email"].as_str().unwrap().ends_with(".invalid")),
        "synthetic media-server accounts are not listed as users");

    // Disabling the account makes the next launch check fail.
    let alice_id = users["users"].as_array().unwrap().iter()
        .find(|u| u["email"] == "alice@example.com").unwrap()["id"].as_str().unwrap().to_string();
    boss.request(reqwest::Method::POST, &format!("/api/v1/admin/users/{alice_id}/disabled"))
        .json(&serde_json::json!({"disabled": true})).send().await.unwrap().error_for_status().unwrap();
    let blocked = http.get(format!("{base}/api/v1/desktop-auth/whoami"))
        .bearer_auth(&desktop_token).send().await.unwrap();
    assert_eq!(blocked.status(), 403);
    let body: serde_json::Value = blocked.json().await.unwrap();
    assert_eq!(body["code"], "account_disabled");
    scratch.cleanup().await;
}

#[tokio::test]
async fn sso_settings_store_secrets_encrypted_and_publish_enabled_providers() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let boss = Browser::login_fresh_account(&base, "boss@example.com").await;
    verify_email_via_api(&base, &pool, "boss@example.com").await;
    let incomplete = boss
        .request(reqwest::Method::PUT, "/api/v1/admin/sso/google")
        .json(&serde_json::json!({"enabled": true, "client_id": "abc"}))
        .send().await.unwrap();
    assert_eq!(incomplete.status(), 400);
    boss.request(reqwest::Method::PUT, "/api/v1/admin/sso/google")
        .json(&serde_json::json!({"enabled": true, "client_id": "abc", "client_secret": "top-secret"}))
        .send().await.unwrap().error_for_status().unwrap();
    let stored: String = sqlx::query_scalar("SELECT client_secret_enc FROM oauth_providers WHERE provider = 'google'")
        .fetch_one(&pool).await.unwrap();
    assert!(!stored.contains("top-secret"));
    let public: serde_json::Value = reqwest::Client::new()
        .get(format!("{base}/api/v1/auth/providers"))
        .send().await.unwrap().json().await.unwrap();
    assert_eq!(public["providers"], serde_json::json!(["google"]));
    // Starting sign-in redirects to Google with PKCE and a state cookie.
    let no_redirect = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let start = no_redirect.get(format!("{base}/api/v1/oauth/google/start")).send().await.unwrap();
    assert_eq!(start.status(), 303);
    let location = start.headers()["location"].to_str().unwrap();
    assert!(location.starts_with("https://accounts.google.com/"));
    assert!(location.contains("code_challenge_method=S256"));
    assert!(start.headers().get_all("set-cookie").iter().any(|c| c.to_str().unwrap().starts_with("swarm_oauth=")));
    // A callback without the matching browser cookie is rejected.
    let forged = no_redirect
        .get(format!("{base}/api/v1/oauth/google/callback?code=x&state=y"))
        .send().await.unwrap();
    assert!(forged.headers()["location"].to_str().unwrap().contains("oauth_error=state_mismatch"));
    scratch.cleanup().await;
}

// ---- One TV, several independent media servers ----

/// A signed-in account written straight to the database. Sign-up and login are
/// rate limited per address, and every test in this file shares one address.
async fn seeded_account(base: &str, pool: &sqlx::PgPool, email: &str, admin: bool) -> Browser {
    use stun_server::security::{hash_password, new_id, token_hash};
    let (user_id, session) = (new_id(), new_id());
    let ts = stun_server::db::now();
    sqlx::query(
        "INSERT INTO users (id, email, password_hash, email_verified_at, created_at, is_admin) \
         VALUES ($1, $2, $3, $4, $4, $5)",
    )
    .bind(&user_id)
    .bind(email)
    .bind(hash_password("correct horse battery").unwrap())
    .bind(ts)
    .bind(admin)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at) \
         VALUES ($1, $2, $3, $3, $4)",
    )
    .bind(token_hash(&session))
    .bind(&user_id)
    .bind(ts)
    .bind(ts + 3600)
    .execute(pool)
    .await
    .unwrap();
    Browser {
        client: reqwest::Client::new(),
        base: base.to_string(),
        session,
        csrf: new_id(),
    }
}

async fn provision_server(base: &str, byte: &str, name: &str) -> ProvisionManagedSwarmResponse {
    reqwest::Client::new()
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": byte.repeat(32),
            "claim_token": byte.repeat(32),
            "swarm_name": name,
            "device": registration(name, DeviceType::Server, name, byte),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// Request activation as `device` (with its token when it already has one)
/// and approve it from `server`. Returns the TV's device id and token.
async fn approve_tv(
    base: &str,
    server: &ProvisionManagedSwarmResponse,
    device: DeviceRegistration,
    token: Option<&str>,
) -> (String, String) {
    let http = reqwest::Client::new();
    let mut request = http
        .post(format!("{base}/api/v1/activations"))
        .json(&serde_json::json!({ "device": device }));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let activation: CreateActivationResponse = request
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let approved: ActivationStatusResponse = http
        .post(format!(
            "{base}/api/v1/activations/{}/approve",
            activation.activation_id
        ))
        .bearer_auth(&server.access_token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = token.map_or(activation.access_token, str::to_string);
    (approved.device_id.unwrap(), token)
}

async fn roster_status(base: &str, swarm_id: &str, token: &str) -> u16 {
    reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn remove_from_swarm(base: &str, swarm_id: &str, device_id: &str, token: &str) -> u16 {
    reqwest::Client::new()
        .delete(format!("{base}/api/v1/swarms/{swarm_id}/devices/{device_id}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn claim_for_account(
    base: &str,
    server: &ProvisionManagedSwarmResponse,
    account: &Browser,
    verifier: &str,
) {
    let desktop_token = desktop_token_for(base, account, verifier).await;
    reqwest::Client::new()
        .post(format!("{base}/api/v1/managed-swarms/account"))
        .bearer_auth(&server.access_token)
        .json(&serde_json::json!({ "desktop_token": desktop_token }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
}

fn family_tv() -> DeviceRegistration {
    registration("Family Room TV", DeviceType::Client, "tv-1", "22")
}

#[tokio::test]
async fn approval_by_one_server_gives_no_access_to_another() {
    let (base, scratch) = spawn_server().await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    let (_, token) = approve_tv(&base, &a, family_tv(), None).await;
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 200);
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 403);
    scratch.cleanup().await;
}

#[tokio::test]
async fn an_expired_server_does_not_take_its_tvs_away_from_other_servers() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    // A approves first, so the TV's record starts out under A's owner.
    let (tv, token) = approve_tv(&base, &a, family_tv(), None).await;
    let (same, _) = approve_tv(&base, &b, family_tv(), Some(&token)).await;
    assert_eq!(tv, same);
    let (only_a, only_a_token) = approve_tv(
        &base,
        &a,
        registration("Den TV", DeviceType::Client, "tv-2", "23"),
        None,
    )
    .await;

    sqlx::query("UPDATE managed_swarm_owners SET lease_expires_at = 1 WHERE swarm_id = $1")
        .bind(&a.swarm.id)
        .execute(&pool)
        .await
        .unwrap();
    // The next new server's registration runs the cleanup. Twice, because
    // the second pass must not reclaim the TV's own new owner record.
    provision_server(&base, "c1", "Server C").await;
    provision_server(&base, "d1", "Server D").await;

    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM swarms WHERE id = $1")
        .bind(&a.swarm.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "the expired server was reclaimed");
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 200);
    let _ws = ws_connect(&base, &tv, &token).await;
    // Leases still bound storage: a TV nobody else approved goes with A.
    assert_eq!(roster_status(&base, &a.swarm.id, &only_a_token).await, 401);
    let gone: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE id = $1")
        .bind(&only_a)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(gone, 0);
    // The surviving TV can still add another server without re-pairing.
    let c = provision_server(&base, "c1", "Server C").await;
    let (again, _) = approve_tv(&base, &c, family_tv(), Some(&token)).await;
    assert_eq!(again, tv);

    // Once nobody lists it and it has gone quiet, its record is reclaimed.
    assert_eq!(remove_from_swarm(&base, &b.swarm.id, &tv, &b.access_token).await, 200);
    assert_eq!(remove_from_swarm(&base, &c.swarm.id, &tv, &c.access_token).await, 200);
    sqlx::query("UPDATE devices SET last_seen_at = 1 WHERE id = $1")
        .bind(&tv)
        .execute(&pool)
        .await
        .unwrap();
    provision_server(&base, "e1", "Server E").await;
    let synthetic: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE email LIKE 'managed-device+%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(synthetic, 0);
    scratch.cleanup().await;
}

#[tokio::test]
async fn a_server_removes_a_tv_from_itself_alone() {
    let (base, scratch) = spawn_server().await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    let (tv, token) = approve_tv(&base, &a, family_tv(), None).await;
    approve_tv(&base, &b, family_tv(), Some(&token)).await;

    // Neither server has any say over the other's devices.
    assert_eq!(remove_from_swarm(&base, &a.swarm.id, &tv, &b.access_token).await, 403);
    assert_eq!(remove_from_swarm(&base, &a.swarm.id, &a.device_id, &token).await, 403);
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 200);

    assert_eq!(remove_from_swarm(&base, &a.swarm.id, &tv, &a.access_token).await, 200);
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 403);
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 200);

    // A can approve it again later; it is still the same device.
    let (again, _) = approve_tv(&base, &a, family_tv(), Some(&token)).await;
    assert_eq!(again, tv);
    scratch.cleanup().await;
}

#[tokio::test]
async fn the_signed_in_owner_can_remove_a_tv_from_one_server() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let owner = seeded_account(&base, &pool, "owner-a@example.com", false).await;
    let stranger = seeded_account(&base, &pool, "stranger@example.com", false).await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    claim_for_account(&base, &a, &owner, "a").await;
    let (tv, token) = approve_tv(&base, &a, family_tv(), None).await;
    approve_tv(&base, &b, family_tv(), Some(&token)).await;

    let path = format!("/api/v1/swarms/{}/devices/{tv}", a.swarm.id);
    let denied = stranger.request(reqwest::Method::DELETE, &path).send().await.unwrap();
    assert_eq!(denied.status(), 404);
    let no_csrf = owner
        .client
        .delete(format!("{base}{path}"))
        .header("cookie", format!("swarm_session={}", owner.session))
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), 403);
    let own_server = owner
        .request(
            reqwest::Method::DELETE,
            &format!("/api/v1/swarms/{}/devices/{}", a.swarm.id, a.device_id),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(own_server.status(), 400);

    let removed = owner.request(reqwest::Method::DELETE, &path).send().await.unwrap();
    assert_eq!(removed.status(), 200);
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 403);
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 200);
    scratch.cleanup().await;
}

#[tokio::test]
async fn an_account_signing_a_tv_out_only_affects_its_own_servers() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let boss = seeded_account(&base, &pool, "boss@example.com", true).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    let bob = seeded_account(&base, &pool, "bob@example.com", false).await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    claim_for_account(&base, &a, &alice, "a").await;
    claim_for_account(&base, &b, &bob, "b").await;
    let (tv, token) = approve_tv(&base, &a, family_tv(), None).await;
    approve_tv(&base, &b, family_tv(), Some(&token)).await;

    let path = format!("/api/v1/devices/{tv}");
    alice
        .request(reqwest::Method::DELETE, &path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 403);
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 200);
    // It is gone from Alice's list, so it is no longer hers to touch.
    let again = alice.request(reqwest::Method::DELETE, &path).send().await.unwrap();
    assert_eq!(again.status(), 404);

    // An administrator still removes a device everywhere.
    approve_tv(&base, &a, family_tv(), Some(&token)).await;
    boss.request(reqwest::Method::DELETE, &format!("/api/v1/admin/devices/{tv}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(roster_status(&base, &a.swarm.id, &token).await, 401);
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 401);
    scratch.cleanup().await;
}

#[tokio::test]
async fn deleting_an_account_leaves_its_tvs_on_other_peoples_servers() {
    let (base, scratch, pool) = spawn_server_with_db(600).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    // Alice's TV came in through a swarm she made on the website.
    let swarm: serde_json::Value = alice
        .request(reqwest::Method::POST, "/api/v1/swarms")
        .json(&serde_json::json!({"name": "Alice"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code: serde_json::Value = alice
        .request(
            reqwest::Method::POST,
            &format!("/api/v1/swarms/{}/codes", swarm["id"].as_str().unwrap()),
        )
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let registered: RegisterDeviceResponse = reqwest::Client::new()
        .post(format!("{base}/api/v1/devices/register"))
        .json(&RegisterDeviceRequest {
            code: code["code"].as_str().unwrap().into(),
            device: family_tv(),
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let b = provision_server(&base, "b1", "Server B").await;
    let token = registered.access_token;
    approve_tv(&base, &b, family_tv(), Some(&token)).await;

    alice
        .request(reqwest::Method::DELETE, "/api/v1/auth/account")
        .json(&serde_json::json!({"password": "correct horse battery"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(roster_status(&base, &b.swarm.id, &token).await, 200);
    scratch.cleanup().await;
}

#[tokio::test]
async fn a_server_cannot_replace_the_identity_another_server_approved() {
    let (base, scratch) = spawn_server().await;
    let a = provision_server(&base, "a1", "Server A").await;
    let b = provision_server(&base, "b1", "Server B").await;
    let (tv, token) = approve_tv(&base, &a, family_tv(), None).await;
    approve_tv(&base, &b, family_tv(), Some(&token)).await;

    // Someone A trusts claims the same machine id with a different certificate.
    let (other, other_token) = approve_tv(
        &base,
        &a,
        registration("Family Room TV", DeviceType::Client, "tv-1", "99"),
        None,
    )
    .await;
    assert_ne!(other, tv);
    assert_eq!(roster_status(&base, &a.swarm.id, &other_token).await, 200);
    assert_eq!(roster_status(&base, &b.swarm.id, &other_token).await, 403);
    let roster: SwarmDevicesResponse = reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{}/devices", b.swarm.id))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed = roster.devices.iter().find(|d| d.device_id == tv).unwrap();
    assert_eq!(listed.cert_fingerprint, "22".repeat(32));

    // Nor can A for a device it vouches for by certificate (#907): a machine id
    // that is taken selects nobody else's record, and the same certificate
    // asking again keeps its own.
    let http = reqwest::Client::new();
    let mut vouched = Vec::new();
    for _ in 0..2 {
        let device = registration("Family Room TV", DeviceType::Client, "tv-1", "55");
        let activation: CreateActivationResponse = http
            .post(format!("{base}/api/v1/activations"))
            .json(&serde_json::json!({ "device": device }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let approve = |fingerprint: String| {
            http.post(format!("{base}/api/v1/activations/{}/approve", activation.activation_id))
                .bearer_auth(&a.access_token)
                .header("x-swarm-peer-fingerprint", fingerprint)
                .json(&serde_json::json!({}))
                .send()
        };
        assert_eq!(approve("99".repeat(32)).await.unwrap().status().as_u16(), 403);
        let approved: ActivationStatusResponse =
            approve("55".repeat(32)).await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(roster_status(&base, &a.swarm.id, &activation.access_token).await, 200);
        vouched.push(approved.device_id.unwrap());
    }
    assert_eq!(vouched[0], vouched[1]);
    assert_ne!(vouched[0], other);
    assert_eq!(roster_status(&base, &a.swarm.id, &other_token).await, 200);
    scratch.cleanup().await;
}

// ---- Public demo swarm ----

const DEMO_BYTE: &str = "dd";

fn demo_swarm_id() -> String {
    DEMO_BYTE.repeat(32)
}

/// A server with the demo configured. `join_limit` is the per-address join
/// budget (strict, so the loopback test client is limited too).
async fn spawn_demo_server(
    max_members: i64,
    join_limit: usize,
) -> (String, stun_server::db::ScratchDb, sqlx::PgPool) {
    let (db, scratch) = stun_server::db::connect_scratch_db(&e2e_admin_url(), "demo")
        .await
        .unwrap();
    let demo = stun_server::config::DemoConfig {
        swarm_id: Some(demo_swarm_id()),
        max_members,
    };
    let base = spawn_with_demo(
        db.clone(),
        600,
        demo,
        stun_server::security::AllocationLimiter::strict(
            join_limit,
            std::time::Duration::from_secs(3600),
        ),
    )
    .await;
    (base, scratch, db)
}

async fn demo_join(base: &str, device: &DeviceRegistration) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/api/v1/demo/join"))
        .json(&serde_json::json!({ "device": device }))
        .send()
        .await
        .unwrap()
}

async fn demo_join_ok(base: &str, device: &DeviceRegistration) -> RegisterDeviceResponse {
    let response = demo_join(base, device).await;
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

async fn demo_available(base: &str) -> bool {
    let response = reqwest::Client::new()
        .get(format!("{base}/api/v1/demo"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "availability is always a 200");
    let body: serde_json::Value = response.json().await.unwrap();
    body["available"].as_bool().unwrap()
}

async fn error_code(response: reqwest::Response) -> (u16, String) {
    let status = response.status().as_u16();
    let body: serde_json::Value = response.json().await.unwrap();
    (status, body["code"].as_str().unwrap().to_string())
}

fn demo_tv(machine: &str, fp_byte: &str) -> DeviceRegistration {
    registration("Demo TV", DeviceType::Client, machine, fp_byte)
}

#[tokio::test]
async fn demo_is_off_without_a_demo_swarm_id() {
    let (base, scratch) = spawn_server().await;
    assert!(!demo_available(&base).await);
    let response = demo_join(&base, &demo_tv("tv-a", "31")).await;
    assert_eq!(error_code(response).await, (404, "not_found".into()));
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_is_unavailable_until_the_demo_server_has_created_its_swarm() {
    let (base, scratch, _) = spawn_demo_server(500, 100).await;
    assert!(!demo_available(&base).await);
    let response = demo_join(&base, &demo_tv("tv-a", "31")).await;
    assert_eq!(error_code(response).await, (404, "not_found".into()));
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    assert!(demo_available(&base).await);
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_join_gives_access_to_the_demo_swarm_only_and_rejoining_refreshes() {
    let (base, scratch, pool) = spawn_demo_server(500, 100).await;
    let demo_server = provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let other_server = provision_server(&base, "ee", "Someone Else").await;
    let (_, family_tv_token) = approve_tv(&base, &other_server, family_tv(), None).await;
    assert!(demo_available(&base).await);

    let joined = demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    assert_eq!(joined.swarm.id, demo_swarm_id());
    assert_eq!(joined.swarm.name, "SWARM Demo");
    assert_eq!(roster_status(&base, &demo_swarm_id(), &joined.access_token).await, 200);
    // No access to any other swarm, including a real server's.
    assert_eq!(roster_status(&base, &"ee".repeat(32), &joined.access_token).await, 403);
    assert_eq!(roster_status(&base, &"ff".repeat(32), &joined.access_token).await, 403);
    // The demo device is not the owner of anything, so the owner-only routes refuse it.
    let lookup = reqwest::Client::new()
        .post(format!("{base}/api/v1/activations/lookup"))
        .bearer_auth(&joined.access_token)
        .json(&serde_json::json!({"code": "12345678"}))
        .send()
        .await
        .unwrap();
    assert_eq!(lookup.status(), 403);
    // Nor can the demo token pair with another server. Activation answers 401,
    // which makes the TV app ask again without the token (so the approving
    // server gives it a separate record), and a join code is refused before
    // it is checked.
    let activation = reqwest::Client::new()
        .post(format!("{base}/api/v1/activations"))
        .bearer_auth(&joined.access_token)
        .json(&serde_json::json!({ "device": demo_tv("tv-a", "31") }))
        .send()
        .await
        .unwrap();
    assert_eq!(error_code(activation).await, (401, "unauthorized".into()));
    let join = reqwest::Client::new()
        .post(format!("{base}/api/v1/swarms/join"))
        .bearer_auth(&joined.access_token)
        .json(&serde_json::json!({"code": "12345678"}))
        .send()
        .await
        .unwrap();
    assert_eq!(error_code(join).await, (403, "forbidden".into()));
    let memberships: Vec<(String, bool)> =
        sqlx::query_as("SELECT swarm_id, is_demo FROM swarm_devices WHERE device_id = $1")
            .bind(&joined.device_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(memberships, vec![(demo_swarm_id(), true)]);
    let (devices_marked_demo,): (bool,) = sqlx::query_as("SELECT is_demo FROM devices WHERE id = $1")
        .bind(&joined.device_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(devices_marked_demo);

    // A second TV; the first one must not see it (or its address), but the
    // demo server sees both.
    let second = demo_join_ok(&base, &demo_tv("tv-b", "32")).await;
    assert_ne!(second.device_id, joined.device_id);
    let roster: SwarmDevicesResponse = reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{}/devices", demo_swarm_id()))
        .bearer_auth(&joined.access_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mut seen: Vec<_> = roster.devices.iter().map(|d| d.device_id.clone()).collect();
    seen.sort();
    let mut expected = vec![demo_server.device_id.clone(), joined.device_id.clone()];
    expected.sort();
    assert_eq!(seen, expected, "a demo TV sees the server and itself only");
    let roster: SwarmDevicesResponse = reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{}/devices", demo_swarm_id()))
        .bearer_auth(&demo_server.access_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(roster.devices.len(), 3);

    // Joining again with the same machine_id refreshes: same device, new token.
    let again = demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    assert_eq!(again.device_id, joined.device_id);
    assert_ne!(again.access_token, joined.access_token);
    assert_eq!(roster_status(&base, &demo_swarm_id(), &joined.access_token).await, 401);
    assert_eq!(roster_status(&base, &demo_swarm_id(), &again.access_token).await, 200);
    let (members,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM swarm_devices WHERE swarm_id = $1 AND is_demo",
    )
    .bind(demo_swarm_id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(members, 2, "rejoining never creates a second membership");
    let (records,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM devices WHERE machine_id = 'tv-a'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(records, 1);
    // The real server's TV is unaffected.
    assert_eq!(roster_status(&base, &"ee".repeat(32), &family_tv_token).await, 200);
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_signaling_and_leave_ignore_stale_private_memberships() {
    let (base, scratch, pool) = spawn_demo_server(500, 100).await;
    let demo = provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let home = provision_server(&base, "ee", "Home").await;
    let tv = demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    let (paired, _) = approve_tv(&base, &demo, family_tv(), None).await;
    // Simulate an old database containing a private membership on a demo row.
    sqlx::query("INSERT INTO swarm_devices (swarm_id, device_id, joined_at) VALUES ($1, $2, 0)")
        .bind(&home.swarm.id)
        .bind(&tv.device_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        roster_status(&base, &home.swarm.id, &tv.access_token).await,
        403
    );
    assert_eq!(
        remove_from_swarm(&base, &home.swarm.id, &tv.device_id, &tv.access_token).await,
        403
    );
    let private_roster: SwarmDevicesResponse = reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{}/devices", home.swarm.id))
        .bearer_auth(&home.access_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(private_roster.devices.len(), 1);
    assert_eq!(private_roster.devices[0].device_id, home.device_id);
    let refresh = demo_join(&base, &demo_tv("tv-a", "32")).await;
    assert_eq!(
        error_code(refresh).await,
        (400, "invalid_machine_id".into())
    );
    let mut server = ws_connect(&base, &demo.device_id, &demo.access_token).await;
    let mut client = ws_connect(&base, &tv.device_id, &tv.access_token).await;
    assert!(matches!(recv_signal(&mut server).await,
        SignalMessage::Presence { device_id, swarm_ids, .. }
        if device_id == tv.device_id && swarm_ids == [demo.swarm.id]));
    for target in [home.device_id, paired, demo.device_id.clone()] {
        let message = SignalMessage::Signal {
            from: None,
            to: target.clone(),
            payload: SignalPayload::Punched {
                punch_id: "test".into(),
                ok: true,
            },
        };
        client
            .send(WsMessage::Text(serde_json::to_string(&message).unwrap()))
            .await
            .unwrap();
        if target == demo.device_id {
            assert!(matches!(recv_signal(&mut server).await,
                SignalMessage::Signal { from: Some(from), .. } if from == tv.device_id));
        } else {
            // The server broadcasts presence asynchronously after hello_ack.
            let mut reply = recv_signal(&mut client).await;
            if let SignalMessage::Presence { device_id, .. } = &reply {
                assert_eq!(device_id, &demo.device_id);
                reply = recv_signal(&mut client).await;
            }
            assert!(
                matches!(&reply, SignalMessage::Error { code, .. } if code == "not_swarm_mates"),
                "unexpected response for {target}: {reply:?}"
            );
        }
    }
    scratch.cleanup().await;
}

#[tokio::test]
async fn a_demo_join_cannot_take_over_the_demo_servers_own_record() {
    let (base, scratch, _) = spawn_demo_server(500, 100).await;
    let demo_server = provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    // `provision_server` registers the server under its name as the machine id.
    let response = demo_join(&base, &demo_tv("SWARM Demo", "31")).await;
    assert_eq!(error_code(response).await, (400, "invalid_machine_id".into()));
    assert_eq!(
        roster_status(&base, &demo_swarm_id(), &demo_server.access_token).await,
        200,
        "the server's token still works"
    );
    scratch.cleanup().await;
}

#[tokio::test]
async fn an_expired_demo_lease_does_not_let_a_stranger_take_over_the_demo_swarm() {
    let (base, scratch, pool) = spawn_demo_server(500, 100).await;
    let demo_server = provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let tv = demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    // The demo server has been offline past its lease, and another server
    // registers, which runs the expired-lease cleanup.
    sqlx::query("UPDATE managed_swarm_owners SET lease_expires_at = 1 WHERE swarm_id = $1")
        .bind(demo_swarm_id())
        .execute(&pool)
        .await
        .unwrap();
    provision_server(&base, "c1", "Server C").await;

    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM swarms WHERE id = $1")
        .bind(demo_swarm_id())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 1, "the demo swarm is not reclaimed");
    // The demo id is public, so a stranger tries to register under it.
    let hijack = reqwest::Client::new()
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": demo_swarm_id(),
            "claim_token": "ee".repeat(32),
            "swarm_name": "Fake demo",
            "device": registration("Intruder", DeviceType::Server, "intruder", "ee"),
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hijack.status(), 403);
    assert_eq!(roster_status(&base, &demo_swarm_id(), &tv.access_token).await, 200);
    assert_eq!(roster_status(&base, &demo_swarm_id(), &demo_server.access_token).await, 200);
    // The real demo server can still renew with its own claim token.
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_join_validates_the_device() {
    let (base, scratch, _) = spawn_demo_server(500, 100).await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let unknown_field = reqwest::Client::new()
        .post(format!("{base}/api/v1/demo/join"))
        .json(&serde_json::json!({ "device": demo_tv("tv-a", "31"), "swarm_id": "other" }))
        .send()
        .await
        .unwrap();
    assert_eq!(error_code(unknown_field).await, (400, "bad_request".into()));
    let mut bad = demo_tv("tv-a", "31");
    bad.cert_fingerprint = "nothex".into();
    assert_eq!(error_code(demo_join(&base, &bad).await).await, (400, "invalid_fingerprint".into()));
    let server = registration("Not a TV", DeviceType::Server, "srv", "33");
    assert_eq!(error_code(demo_join(&base, &server).await).await, (400, "invalid_device_type".into()));
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_joins_are_rate_limited_per_address() {
    let (base, scratch, _) = spawn_demo_server(500, 2).await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    demo_join_ok(&base, &demo_tv("tv-b", "32")).await;
    let limited = demo_join(&base, &demo_tv("tv-c", "33")).await;
    assert_eq!(error_code(limited).await, (429, "rate_limited".into()));
    scratch.cleanup().await;
}

#[tokio::test]
async fn demo_stops_at_the_member_cap_but_still_refreshes_members() {
    let (base, scratch, _) = spawn_demo_server(2, 100).await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    assert!(demo_available(&base).await);
    demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    assert!(demo_available(&base).await);
    demo_join_ok(&base, &demo_tv("tv-b", "32")).await;
    assert!(!demo_available(&base).await, "full demo reports unavailable");
    let full = demo_join(&base, &demo_tv("tv-c", "33")).await;
    assert_eq!(error_code(full).await, (503, "demo_full".into()));
    let refreshed = demo_join(&base, &demo_tv("tv-a", "31")).await;
    assert_eq!(refreshed.status(), 200, "an existing member can refresh when full");
    scratch.cleanup().await;
}

#[tokio::test]
async fn admin_overview_counts_demo_devices_apart_from_real_ones() {
    let (base, scratch, pool) = spawn_demo_server(500, 100).await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let admin = seeded_account(&base, &pool, "boss@example.com", true).await;
    let before: serde_json::Value = admin
        .request(reqwest::Method::GET, "/api/v1/admin/overview")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    demo_join_ok(&base, &demo_tv("tv-a", "31")).await;
    demo_join_ok(&base, &demo_tv("tv-b", "32")).await;
    let after: serde_json::Value = admin
        .request(reqwest::Method::GET, "/api/v1/admin/overview")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(before["demo_devices"], 0);
    assert_eq!(after["demo_devices"], 2);
    assert_eq!(after["devices"], before["devices"], "real device count is unchanged");
    assert_eq!(after["clients"], before["clients"]);
    let devices: serde_json::Value = admin
        .request(reqwest::Method::GET, "/api/v1/admin/devices")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let flagged = devices["devices"].as_array().unwrap().iter().filter(|d| d["demo"] == true).count();
    assert_eq!(flagged, 2);

    // Phones and tablets activate and join the demo like any client, and each
    // is counted under its own platform name.
    let server = provision_server(&base, "a1", "Home").await;
    // Platform statistics cover the clients of enrolled media servers.
    sqlx::query(
        "INSERT INTO media_servers (id, swarm_id, owner_user_id, name, credential_hash, platform, app_version, registered_at) \
         SELECT 'home', id, owner_user_id, 'Home', repeat('a', 64), 'linux', '0.1.0', 0 FROM swarms WHERE id = $1",
    )
    .bind(&server.swarm.id)
    .execute(&pool)
    .await
    .unwrap();
    let phone = |platform: &str, machine: &str, fp_byte: &str| DeviceRegistration {
        platform: platform.into(),
        ..registration("Phone", DeviceType::Client, machine, fp_byte)
    };
    for (platform, activated, demo) in [("android", "41", "42"), ("ios", "43", "44")] {
        approve_tv(&base, &server, phone(platform, activated, activated), None).await;
        demo_join_ok(&base, &phone(platform, demo, demo)).await;
    }
    let counted: Vec<String> =
        sqlx::query_scalar("SELECT platform FROM registered_remote_clients ORDER BY platform")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(counted, ["android", "ios"], "what operator platform statistics count");
    let devices: serde_json::Value = admin
        .request(reqwest::Method::GET, "/api/v1/admin/devices")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    for platform in ["android", "ios"] {
        for demo in [false, true] {
            assert!(
                devices["devices"].as_array().unwrap().iter().any(|d| d["platform"] == platform
                    && d["demo"] == demo
                    && d["device_type"] == "client"),
                "{platform} (demo: {demo}) is missing from the operator device list"
            );
        }
    }
    scratch.cleanup().await;
}

// ---- Passkeys ----
//
// The device side is the `passkey` crate's software authenticator and WebAuthn
// client, an implementation independent of the `webauthn-rs` verifier the
// service uses.

const PASSKEY_ORIGIN: &str = "https://stun.swarm-media.tv";
const PASSKEY_RP_ID: &str = "swarm-media.tv";

/// The person always passes the device's face, fingerprint or PIN check.
struct VerifiedUser;

#[async_trait::async_trait]
impl passkey::authenticator::UserValidationMethod for VerifiedUser {
    type PasskeyItem = passkey::types::Passkey;

    async fn check_user<'a>(
        &self,
        _hint: passkey::authenticator::UiHint<'a, Self::PasskeyItem>,
        presence: bool,
        verification: bool,
    ) -> Result<passkey::authenticator::UserCheck, passkey::types::ctap2::Ctap2Error> {
        Ok(passkey::authenticator::UserCheck {
            presence,
            verification,
        })
    }

    fn is_presence_enabled(&self) -> bool {
        true
    }

    fn is_verification_enabled(&self) -> Option<bool> {
        Some(true)
    }
}

/// The device's answer as the account page sends it: the response fields the
/// page picks, with binary values as base64url.
fn page_json(credential: impl serde::Serialize, fields: &[&str]) -> serde_json::Value {
    use base64::Engine;
    let credential = serde_json::to_value(credential).unwrap();
    let text = |value: &serde_json::Value| match value.as_array() {
        Some(bytes) => {
            let bytes: Vec<u8> = bytes.iter().map(|byte| byte.as_u64().unwrap() as u8).collect();
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes).into()
        }
        None => value.clone(),
    };
    let response: serde_json::Map<String, serde_json::Value> = fields
        .iter()
        .map(|field| (field.to_string(), text(&credential["response"][field])))
        .collect();
    serde_json::json!({
        "id": credential["id"],
        "rawId": text(&credential["rawId"]),
        "type": credential["type"],
        "response": response,
    })
}

/// One device holding one passkey, as seen through one browser.
struct PasskeyDevice {
    client: passkey::client::Client<
        Option<passkey::types::Passkey>,
        VerifiedUser,
        passkey::crypto::rust_crypto::RustCryptoBackend,
        public_suffix::PublicSuffixList,
        (),
    >,
    http: reqwest::Client,
    base: String,
    /// The HttpOnly cookie that ties a sign-in challenge to this browser.
    browser_cookie: Option<String>,
}

/// What the page changes about a ceremony before handing it to the device.
#[derive(Clone, Copy)]
struct Ceremony<'a> {
    origin: &'a str,
    rp_id: Option<&'a str>,
    /// Off lets the device answer without checking the person.
    user_verification: bool,
}

const HONEST: Ceremony<'static> = Ceremony {
    origin: PASSKEY_ORIGIN,
    rp_id: None,
    user_verification: true,
};

impl PasskeyDevice {
    fn new(base: &str) -> Self {
        let authenticator = passkey::authenticator::Authenticator::new(
            passkey::types::ctap2::Aaguid::new_empty(),
            None,
            VerifiedUser,
            passkey::crypto::rust_crypto::RustCryptoBackend,
        );
        Self {
            client: passkey::client::Client::new(authenticator),
            http: reqwest::Client::new(),
            base: base.to_string(),
            browser_cookie: None,
        }
    }

    /// Ask the service to start creating a passkey for the signed-in account.
    async fn start_creating(account: &Browser) -> reqwest::Response {
        account
            .request(reqwest::Method::POST, "/api/v1/me/passkeys/start")
            .send()
            .await
            .unwrap()
    }

    /// Answer a creation challenge the way a browser on `ceremony.origin` would.
    async fn answer_creation(
        &mut self,
        mut started: serde_json::Value,
        ceremony: Ceremony<'_>,
    ) -> serde_json::Value {
        if let Some(rp_id) = ceremony.rp_id {
            started["publicKey"]["rp"]["id"] = rp_id.into();
        }
        if !ceremony.user_verification {
            started["publicKey"]["authenticatorSelection"]["userVerification"] = "discouraged".into();
        }
        let options = serde_json::from_value(serde_json::json!({"publicKey": started["publicKey"]}))
            .expect("the service's creation options are standard WebAuthn JSON");
        let origin = url::Url::parse(ceremony.origin).unwrap();
        let created = self
            .client
            .register(&origin, options, passkey::client::DefaultClientData)
            .await
            .expect("the device creates the passkey");
        let credential = page_json(created, &["attestationObject", "clientDataJSON"]);
        serde_json::json!({"ceremony": started["ceremony"], "credential": credential})
    }

    /// Create a passkey on this device for the signed-in account.
    async fn create(&mut self, account: &Browser) -> serde_json::Value {
        let started = Self::start_creating(account).await;
        assert_eq!(started.status(), 200);
        let answer = self.answer_creation(started.json().await.unwrap(), HONEST).await;
        let finished = account
            .request(reqwest::Method::POST, "/api/v1/me/passkeys/finish")
            .json(&answer)
            .send()
            .await
            .unwrap();
        assert_eq!(finished.status(), 201);
        finished.json().await.unwrap()
    }

    /// Ask the service for a sign-in challenge, keeping the browser cookie.
    async fn start_sign_in(&mut self) -> serde_json::Value {
        let mut request = self.http.post(format!("{}/api/v1/auth/passkey/start", self.base));
        if let Some(cookie) = &self.browser_cookie {
            request = request.header("cookie", format!("swarm_passkey={cookie}"));
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 200);
        self.browser_cookie = set_cookie(&response, "swarm_passkey");
        assert!(self.browser_cookie.is_some(), "sign-in must tie the challenge to the browser");
        response.json().await.unwrap()
    }

    /// Answer a sign-in challenge with a passkey on this device. No email or
    /// credential list is supplied: the device finds the passkey itself.
    async fn answer_sign_in(
        &mut self,
        mut started: serde_json::Value,
        ceremony: Ceremony<'_>,
    ) -> serde_json::Value {
        // For another RP ID, the same passkey answers as if it belonged to
        // that domain: same key and credential id, different domain hash.
        if let Some(rp_id) = ceremony.rp_id {
            started["publicKey"]["rpId"] = rp_id.into();
        }
        if !ceremony.user_verification {
            started["publicKey"]["userVerification"] = "discouraged".into();
        }
        let mut options = started["publicKey"].clone();
        // An empty list means "any passkey for this site", which this client
        // spells as no list at all.
        if options["allowCredentials"].as_array().is_some_and(|list| list.is_empty()) {
            options.as_object_mut().unwrap().remove("allowCredentials");
        }
        let options = serde_json::from_value(serde_json::json!({"publicKey": options}))
            .expect("the service's sign-in options are standard WebAuthn JSON");
        let origin = url::Url::parse(ceremony.origin).unwrap();
        let asserted = self
            .client
            .authenticate(&origin, options, passkey::client::DefaultClientData)
            .await
            .expect("the device signs the challenge");
        let fields = ["authenticatorData", "clientDataJSON", "signature", "userHandle"];
        serde_json::json!({"ceremony": started["ceremony"], "credential": page_json(asserted, &fields)})
    }

    /// Send an answer from this browser (or from one holding `cookie`).
    async fn finish_sign_in(&self, answer: &serde_json::Value, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .http
            .post(format!("{}/api/v1/auth/passkey/finish", self.base))
            .header("user-agent", "passkey-e2e")
            .json(answer);
        if let Some(cookie) = cookie {
            request = request.header("cookie", format!("swarm_passkey={cookie}"));
        }
        request.send().await.unwrap()
    }

    async fn sign_in(&mut self) -> reqwest::Response {
        let started = self.start_sign_in().await;
        let answer = self.answer_sign_in(started, HONEST).await;
        self.finish_sign_in(&answer, self.browser_cookie.as_deref()).await
    }
}

async fn spawn_passkey_server(db: sqlx::PgPool) -> String {
    spawn_app(
        db,
        600,
        Default::default(),
        stun_server::security::AllocationLimiter::new(30, std::time::Duration::from_secs(3600)),
        PASSKEY_ORIGIN,
        Some(PASSKEY_RP_ID),
        ProviderAccess::default(),
    )
    .await
}

async fn passkey_list(account: &Browser) -> Vec<serde_json::Value> {
    let listed: serde_json::Value = account
        .request(reqwest::Method::GET, "/api/v1/me/passkeys")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    listed["passkeys"].as_array().unwrap().clone()
}

/// Status and error code; the code is empty for a success.
async fn outcome(response: reqwest::Response) -> (u16, String) {
    let status = response.status().as_u16();
    let body: serde_json::Value = response.json().await.unwrap();
    (status, body["code"].as_str().unwrap_or_default().to_string())
}

async fn remove_passkey(account: &Browser, id: &str) -> (u16, String) {
    outcome(
        account
            .request(reqwest::Method::DELETE, &format!("/api/v1/me/passkeys/{id}"))
            .send().await.unwrap(),
    )
    .await
}

/// (method, success) for the account's sign-in history, newest first.
async fn sign_in_history(pool: &sqlx::PgPool, email: &str) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT le.method, le.success FROM login_events le JOIN users u ON u.id = le.user_id \
         WHERE u.email = $1 ORDER BY le.id DESC",
    )
    .bind(email)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_passkey_is_created_signs_in_without_an_email_survives_a_reset_and_is_removed() {
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_passkey_server(pool.clone()).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    let mut laptop = PasskeyDevice::new(&base);

    let offered: serde_json::Value = reqwest::get(format!("{base}/api/v1/auth/providers"))
        .await.unwrap().json().await.unwrap();
    assert_eq!(offered["passkeys"], true);

    // Creation asks for a discoverable, user-verified passkey, with no
    // attestation, and never puts the email in the user handle.
    let started: serde_json::Value = PasskeyDevice::start_creating(&alice).await.json().await.unwrap();
    let options = &started["publicKey"];
    assert_eq!(options["rp"]["id"], PASSKEY_RP_ID);
    assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(options["authenticatorSelection"]["requireResidentKey"], true);
    assert_eq!(options["authenticatorSelection"]["userVerification"], "required");
    assert_eq!(options["attestation"], "none");
    assert_eq!(options["user"]["name"], "alice@example.com");
    let handle = base64::Engine::decode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        options["user"]["id"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(handle.len(), 16);
    assert!(!String::from_utf8_lossy(&handle).contains("alice"));

    let created = laptop.create(&alice).await;
    assert!(!created["name"].as_str().unwrap().is_empty());
    let listed = passkey_list(&alice).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], created["id"]);
    assert!(listed[0]["last_used_at"].is_null());
    assert_eq!(listed[0].as_object().unwrap().len(), 4, "the list carries no credential data");
    // A second creation names the existing passkey so the device can say it
    // already has one.
    let again: serde_json::Value = PasskeyDevice::start_creating(&alice).await.json().await.unwrap();
    assert_eq!(again["publicKey"]["excludeCredentials"].as_array().unwrap().len(), 1);
    assert_eq!(again["publicKey"]["user"]["id"], options["user"]["id"]);

    // Signed out, the passkey alone signs Alice in.
    let signed_in = laptop.sign_in().await;
    assert_eq!(signed_in.status(), 200);
    let session = Browser::from_sign_in(&base, &signed_in);
    let body: serde_json::Value = signed_in.json().await.unwrap();
    assert_eq!(body["email"], "alice@example.com");
    assert!(passkey_list(&session).await[0]["last_used_at"].is_string());
    assert_eq!(
        sign_in_history(&pool, "alice@example.com").await.first(),
        Some(&("passkey".to_string(), true))
    );
    // That session approves a desktop app sign-in like any other.
    assert!(!desktop_token_for(&base, &session, "c").await.is_empty());
    // Administrators see the passkey as one of the account's sign-in methods.
    let boss = seeded_account(&base, &pool, "boss@example.com", true).await;
    let users: serde_json::Value = boss
        .request(reqwest::Method::GET, "/api/v1/admin/users")
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let row = users["users"].as_array().unwrap().iter().find(|u| u["email"] == "alice@example.com").unwrap();
    assert_eq!(row["passkeys"], 1);

    // A password reset signs every browser out but keeps the passkey.
    sqlx::query(
        "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) \
         SELECT $1, id, 'reset', $2 FROM users WHERE email = 'alice@example.com'",
    )
    .bind(stun_server::security::token_hash("passkey-reset"))
    .bind(stun_server::db::now() + 90)
    .execute(&pool)
    .await
    .unwrap();
    let reset = reqwest::Client::new()
        .post(format!("{base}/api/v1/auth/reset"))
        .json(&serde_json::json!({"token": "passkey-reset", "new_password": "recovered strong password"}))
        .send().await.unwrap();
    assert_eq!(reset.status(), 200);
    assert_eq!(
        session.request(reqwest::Method::GET, "/api/v1/me/passkeys").send().await.unwrap().status(),
        401
    );
    let after_reset = laptop.sign_in().await;
    assert_eq!(after_reset.status(), 200);
    let session = Browser::from_sign_in(&base, &after_reset);

    // A signature counter behind the recorded one (synced passkeys report 0)
    // does not lock the passkey out.
    let raised = sqlx::query(
        "UPDATE passkeys SET sign_count = 41, credential = jsonb_set(credential::jsonb, '{cred,counter}', '41', false)::text \
         WHERE credential::jsonb #>> '{cred,counter}' = '0'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(raised.rows_affected(), 1);
    assert_eq!(laptop.sign_in().await.status(), 200);

    // Removed, it is off the list and can no longer sign in.
    assert_eq!(remove_passkey(&session, created["id"].as_str().unwrap()).await.0, 200);
    assert!(passkey_list(&session).await.is_empty());
    assert_eq!(
        error_code(laptop.sign_in().await).await,
        (401, "unknown_passkey".to_string())
    );
    cleanup.cleanup().await;
}

#[tokio::test]
async fn passkey_challenges_work_once_in_time_from_one_browser_and_one_origin() {
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_passkey_server(pool.clone()).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    let mallory = seeded_account(&base, &pool, "mallory@example.com", false).await;
    let mut laptop = PasskeyDevice::new(&base);
    let finish_creating = |account: &Browser, answer: &serde_json::Value| {
        account
            .request(reqwest::Method::POST, "/api/v1/me/passkeys/finish")
            .json(answer)
            .send()
    };

    // Creating a passkey.
    let dishonest = [
        ("another origin", Ceremony { origin: "https://evil.swarm-media.tv", ..HONEST }),
        ("another RP ID", Ceremony { rp_id: Some("stun.swarm-media.tv"), ..HONEST }),
        ("no check of the person", Ceremony { user_verification: false, ..HONEST }),
    ];
    for (label, ceremony) in dishonest {
        let started = PasskeyDevice::start_creating(&alice).await.json().await.unwrap();
        let answer = PasskeyDevice::new(&base).answer_creation(started, ceremony).await;
        let refused = finish_creating(&alice, &answer).await.unwrap();
        assert_eq!(error_code(refused).await, (400, "passkey_rejected".to_string()), "{label}");
    }
    let started: serde_json::Value = PasskeyDevice::start_creating(&alice).await.json().await.unwrap();
    let answer = laptop.answer_creation(started, HONEST).await;
    // A challenge issued to Alice is no use to another signed-in user.
    let stolen = finish_creating(&mallory, &answer).await.unwrap();
    assert_eq!(error_code(stolen).await, (401, "challenge_expired".to_string()));
    assert_eq!(finish_creating(&alice, &answer).await.unwrap().status(), 201);
    let replayed = finish_creating(&alice, &answer).await.unwrap();
    assert_eq!(error_code(replayed).await, (401, "challenge_expired".to_string()));
    let started: serde_json::Value = PasskeyDevice::start_creating(&alice).await.json().await.unwrap();
    let late = PasskeyDevice::new(&base).answer_creation(started, HONEST).await;
    sqlx::query("UPDATE passkey_challenges SET expires_at = $1 WHERE purpose = 'register'")
        .bind(stun_server::db::now() - 1)
        .execute(&pool)
        .await
        .unwrap();
    let expired = finish_creating(&alice, &late).await.unwrap();
    assert_eq!(error_code(expired).await, (401, "challenge_expired".to_string()));
    assert_eq!(passkey_list(&alice).await.len(), 1);
    assert!(passkey_list(&mallory).await.is_empty());

    // Signing in. Each refusal is recorded against the account the passkey names.
    let history_before = sign_in_history(&pool, "alice@example.com").await.len();
    for (label, ceremony) in dishonest {
        let started = laptop.start_sign_in().await;
        let answer = laptop.answer_sign_in(started, ceremony).await;
        let refused = laptop.finish_sign_in(&answer, laptop.browser_cookie.as_deref()).await;
        assert_eq!(error_code(refused).await, (401, "unauthorized".to_string()), "{label}");
    }
    let started = laptop.start_sign_in().await;
    let answer = laptop.answer_sign_in(started, HONEST).await;
    let cookie = laptop.browser_cookie.clone().unwrap();
    for (label, other_browser) in [("no cookie", None), ("another browser's cookie", Some("ab".repeat(32)))] {
        let refused = laptop.finish_sign_in(&answer, other_browser.as_deref()).await;
        assert_eq!(error_code(refused).await, (401, "challenge_expired".to_string()), "{label}");
    }
    assert_eq!(laptop.finish_sign_in(&answer, Some(&cookie)).await.status(), 200);
    let replayed = laptop.finish_sign_in(&answer, Some(&cookie)).await;
    assert_eq!(error_code(replayed).await, (401, "challenge_expired".to_string()));
    let started = laptop.start_sign_in().await;
    let late = laptop.answer_sign_in(started, HONEST).await;
    sqlx::query("UPDATE passkey_challenges SET expires_at = $1 WHERE purpose = 'login'")
        .bind(stun_server::db::now() - 1)
        .execute(&pool)
        .await
        .unwrap();
    let expired = laptop.finish_sign_in(&late, laptop.browser_cookie.as_deref()).await;
    assert_eq!(error_code(expired).await, (401, "challenge_expired".to_string()));

    let history = sign_in_history(&pool, "alice@example.com").await;
    let recorded: Vec<bool> = history[..history.len() - history_before].iter().map(|(_, ok)| *ok).collect();
    // Newest first: expired, replayed, the one success, two wrong browsers,
    // then the three dishonest ceremonies.
    assert_eq!(recorded, [false, false, true, false, false, false, false, false]);
    assert!(history.iter().all(|(method, _)| method == "passkey"));
    cleanup.cleanup().await;
}

/// Everything the service's log wrote.
#[derive(Clone, Default)]
struct CapturedLog(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CapturedLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn passkey_challenges_and_credential_data_stay_out_of_the_log() {
    use base64::Engine;
    // The most an operator can ask for, naming the library's crates directly.
    // This is the process's log, so it also hears the other tests running.
    let log = CapturedLog::default();
    let writer = log.clone();
    tracing::subscriber::set_global_default(stun_server::logging::subscriber(
        "info,webauthn_rs=trace,webauthn_rs_core=trace,webauthn_rs_core::core=trace,crypto_glue=trace".into(),
        false,
        move || writer.clone(),
    ))
    .unwrap();

    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_passkey_server(pool.clone()).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    let mut laptop = PasskeyDevice::new(&base);
    laptop.create(&alice).await;
    let mut secrets = Vec::new();
    for ceremony in [Ceremony { origin: "https://evil.swarm-media.tv", ..HONEST }, HONEST] {
        let started = laptop.start_sign_in().await;
        secrets.push(("challenge", started["publicKey"]["challenge"].as_str().unwrap().to_string()));
        let answer = laptop.answer_sign_in(started, ceremony).await;
        for (label, value) in [
            ("credential id", &answer["credential"]["id"]),
            ("signature", &answer["credential"]["response"]["signature"]),
        ] {
            secrets.push((label, value.as_str().unwrap().to_string()));
        }
        laptop.finish_sign_in(&answer, laptop.browser_cookie.as_deref()).await;
    }

    let written = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(written.contains("passkey sign-in was refused"), "the service's own refusal is logged");
    for (label, secret) in secrets {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&secret).unwrap();
        // The library prints binary values as text or as a list of numbers.
        let numbers = format!("{:?}", &bytes[..8]);
        let logged = written.contains(&secret) || written.contains(numbers.trim_matches(['[', ']']));
        assert!(!logged, "{label} was logged");
    }
    // Nothing else the libraries say gets through either.
    assert!(!written.contains("webauthn_rs"), "the passkey library reached the log");
    cleanup.cleanup().await;
}

#[tokio::test]
async fn passkeys_belong_to_one_confirmed_enabled_account() {
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_passkey_server(pool.clone()).await;
    let alice = seeded_account(&base, &pool, "alice@example.com", false).await;
    let mallory = seeded_account(&base, &pool, "mallory@example.com", false).await;
    let mut laptop = PasskeyDevice::new(&base);
    let passkey_id = laptop.create(&alice).await["id"].as_str().unwrap().to_string();

    // Another user neither sees nor removes it.
    assert!(passkey_list(&mallory).await.is_empty());
    assert_eq!(remove_passkey(&mallory, &passkey_id).await.0, 404);
    assert_eq!(passkey_list(&alice).await.len(), 1);
    let no_csrf = reqwest::Client::new()
        .delete(format!("{base}/api/v1/me/passkeys/{passkey_id}"))
        .header("cookie", format!("swarm_session={}", alice.session))
        .send().await.unwrap();
    assert_eq!(no_csrf.status(), 403);

    // An account that has not confirmed its email cannot create one.
    let newcomer = seeded_account(&base, &pool, "newcomer@example.com", false).await;
    sqlx::query("UPDATE users SET email_verified_at = NULL WHERE email = 'newcomer@example.com'")
        .execute(&pool).await.unwrap();
    let unconfirmed = PasskeyDevice::start_creating(&newcomer).await;
    assert_eq!(error_code(unconfirmed).await, (403, "email_unverified".to_string()));
    // Confirming between the two steps is the only way through, so losing
    // the confirmation between them is refused too.
    let started = PasskeyDevice::start_creating(&mallory).await.json().await.unwrap();
    let answer = PasskeyDevice::new(&base).answer_creation(started, HONEST).await;
    sqlx::query("UPDATE users SET email_verified_at = NULL WHERE email = 'mallory@example.com'")
        .execute(&pool).await.unwrap();
    let finished = mallory
        .request(reqwest::Method::POST, "/api/v1/me/passkeys/finish")
        .json(&answer).send().await.unwrap();
    assert_eq!(error_code(finished).await, (403, "email_unverified".to_string()));
    assert!(passkey_list(&mallory).await.is_empty());

    // A disabled account cannot sign in with its passkey, and the attempt is
    // in its sign-in history.
    sqlx::query("UPDATE users SET disabled_at = 1 WHERE email = 'alice@example.com'")
        .execute(&pool).await.unwrap();
    let disabled = laptop.sign_in().await;
    assert!(set_cookie(&disabled, "swarm_session").is_none());
    assert_eq!(error_code(disabled).await.0, 403);
    assert_eq!(
        sign_in_history(&pool, "alice@example.com").await,
        [("passkey".to_string(), false)]
    );

    // Deleting the account takes its passkeys with it.
    sqlx::query("DELETE FROM users WHERE email = 'alice@example.com'").execute(&pool).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM passkeys").fetch_one(&pool).await.unwrap();
    assert_eq!(left, 0);

    // Where passkeys cannot work (here: plain HTTP on a non-local name), the
    // service says so and the routes are absent, but it still runs.
    let plain = spawn_with_db(pool.clone(), 600).await;
    let offered: serde_json::Value = reqwest::get(format!("{plain}/api/v1/auth/providers"))
        .await.unwrap().json().await.unwrap();
    assert_eq!(offered["passkeys"], false);
    let start = reqwest::Client::new()
        .post(format!("{plain}/api/v1/auth/passkey/start"))
        .send().await.unwrap();
    assert_eq!(start.status(), 404);
    cleanup.cleanup().await;
}

/// An account with no password, one passkey and Google linked.
async fn passwordless_account(base: &str, pool: &sqlx::PgPool, email: &str) -> (Browser, String) {
    let account = seeded_account(base, pool, email, false).await;
    let passkey = PasskeyDevice::new(base).create(&account).await["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE users SET has_password = FALSE WHERE email = $1")
        .bind(email).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO oauth_identities (provider, subject, user_id, email, created_at, last_used_at) \
         SELECT 'google', $1, id, $1, 1, 1 FROM users WHERE email = $1",
    )
    .bind(email).execute(pool).await.unwrap();
    (account, passkey)
}

async fn unlink_google(account: &Browser) -> (u16, String) {
    outcome(
        account
            .request(reqwest::Method::DELETE, "/api/v1/me/providers/google")
            .send().await.unwrap(),
    )
    .await
}

#[tokio::test]
async fn the_last_sign_in_method_cannot_be_removed() {
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_passkey_server(pool.clone()).await;
    let last = (400, "last_sign_in_method".to_string());

    // The passkey is what is left once the provider is unlinked.
    let (alice, passkey) = passwordless_account(&base, &pool, "alice@example.com").await;
    assert_eq!(unlink_google(&alice).await.0, 200);
    assert_eq!(remove_passkey(&alice, &passkey).await, last);
    assert_eq!(passkey_list(&alice).await.len(), 1);

    // The provider is what is left once the passkey is removed.
    let (bob, passkey) = passwordless_account(&base, &pool, "bob@example.com").await;
    assert_eq!(remove_passkey(&bob, &passkey).await.0, 200);
    assert_eq!(unlink_google(&bob).await, last);

    // Removing both at the same moment still leaves one.
    for round in 0..4 {
        let email = format!("carol{round}@example.com");
        let (carol, passkey) = passwordless_account(&base, &pool, &email).await;
        let (removed, unlinked) = tokio::join!(remove_passkey(&carol, &passkey), unlink_google(&carol));
        let mut outcomes = [removed, unlinked];
        outcomes.sort();
        assert_eq!(outcomes, [(200, "".to_string()), last.clone()], "round {round}");
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM passkeys p WHERE p.user_id = u.id) \
                  + (SELECT COUNT(*) FROM oauth_identities o WHERE o.user_id = u.id) \
             FROM users u WHERE u.email = $1",
        )
        .bind(&email).fetch_one(&pool).await.unwrap();
        assert_eq!(left, 1, "round {round}");
    }
    cleanup.cleanup().await;
}

// ---- Sign-in with a provider ----

/// The service with Google and GitHub enabled, both answered by a fake
/// provider on this computer.
async fn spawn_provider_server(pool: &sqlx::PgPool) -> (String, FakeProvider) {
    let provider = FakeProvider::start().await;
    let base = spawn_app(
        pool.clone(),
        600,
        Default::default(),
        stun_server::security::AllocationLimiter::new(30, std::time::Duration::from_secs(3600)),
        PROVIDER_TEST_URL,
        None,
        ProviderAccess::fake(&provider.origin),
    )
    .await;
    sqlx::query(
        "INSERT INTO oauth_providers (provider, enabled, client_id, client_secret_enc, updated_at) \
         SELECT provider, TRUE, $1, $2, 1 FROM unnest(ARRAY['google', 'github']) AS provider",
    )
    .bind(fake_provider::CLIENT_ID)
    .bind(stun_server::crypto::encrypt(&[9u8; 32], fake_provider::CLIENT_SECRET))
    .execute(pool)
    .await
    .unwrap();
    (base, provider)
}

const PROVIDER_TEST_URL: &str = "http://test.invalid";

/// A browser on its way back from the provider.
struct Returning {
    path: String,
    state_cookie: String,
}

fn no_redirects() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

/// Where a response sends the browser.
fn landing(response: &reqwest::Response) -> &str {
    response.headers()["location"].to_str().unwrap()
}

/// Start at `/api/v1/oauth/{start}` and agree at the provider.
async fn agree_at_provider(base: &str, start: &str, signed_in: Option<&Browser>) -> Returning {
    let path = format!("/api/v1/oauth/{start}");
    let request = match signed_in {
        Some(browser) => no_redirects()
            .get(format!("{base}{path}"))
            .header("cookie", format!("swarm_session={}", browser.session)),
        None => no_redirects().get(format!("{base}{path}")),
    };
    let started = request.send().await.unwrap();
    assert_eq!(started.status(), 303);
    let agreed = no_redirects().get(landing(&started)).send().await.unwrap();
    assert_eq!(agreed.status(), 303, "the provider refused the request");
    Returning {
        path: landing(&agreed).strip_prefix(PROVIDER_TEST_URL).unwrap().to_string(),
        state_cookie: set_cookie(&started, "swarm_oauth").unwrap(),
    }
}

/// Browsers leave the SameSite=Strict session cookie out here, because the
/// request comes from the provider's site.
async fn come_back(base: &str, returning: &Returning) -> reqwest::Response {
    no_redirects()
        .get(format!("{base}{}", returning.path))
        .header("cookie", format!("swarm_oauth={}", returning.state_cookie))
        .send()
        .await
        .unwrap()
}

async fn provider_trip(base: &str, start: &str, signed_in: Option<&Browser>) -> reqwest::Response {
    come_back(base, &agree_at_provider(base, start, signed_in).await).await
}

async fn session_of(browser: &Browser) -> serde_json::Value {
    browser
        .request(reqwest::Method::GET, "/api/v1/auth/session")
        .send().await.unwrap().json().await.unwrap()
}

#[tokio::test]
async fn google_signs_up_signs_in_again_and_links_from_the_account_page() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let (base, google) = spawn_provider_server(&pool).await;

    google.signed_in_as(json!({"sub": "g-1", "email": "New.Person@Gmail.com", "email_verified": true}));
    let signed_up = provider_trip(&base, "google/start", None).await;
    assert_eq!(landing(&signed_up), "/#signed-in");
    let newcomer = Browser::from_sign_in(&base, &signed_up);
    let account = json!({
        "authenticated": true, "email": "new.person@gmail.com", "email_verified": true,
        "is_admin": false, "has_password": false, "linked_providers": ["google"],
    });
    assert_eq!(session_of(&newcomer).await, account);

    // The Google account is known by its id, even after its email changes, and
    // a desktop approval waiting for the sign-in is not lost.
    google.signed_in_as(json!({"sub": "g-1", "email": "renamed@example.com", "email_verified": false}));
    let desktop = format!("desktop={}", "ab".repeat(16));
    let returned = provider_trip(&base, &format!("google/start?return={desktop}"), None).await;
    assert_eq!(landing(&returned), format!("/#{desktop}"));
    assert_eq!(session_of(&Browser::from_sign_in(&base, &returned)).await, account);

    // Linking keeps the password and the session it was asked from.
    let owner = seeded_account(&base, &pool, "owner@example.com", false).await;
    google.signed_in_as(json!({"sub": "g-2", "email": "owner.private@gmail.com", "email_verified": true}));
    let linked = provider_trip(&base, "google/start?mode=link", Some(&owner)).await;
    assert_eq!(landing(&linked), "/#linked=google");
    assert!(set_cookie(&linked, "swarm_session").is_none());
    let account = json!({
        "authenticated": true, "email": "owner@example.com", "email_verified": true,
        "is_admin": false, "has_password": true, "linked_providers": ["google"],
    });
    assert_eq!(session_of(&owner).await, account);
    let signed_in = provider_trip(&base, "google/start", None).await;
    assert_eq!(session_of(&Browser::from_sign_in(&base, &signed_in)).await, account);
    assert_eq!(sign_in_history(&pool, "owner@example.com").await, [("google".to_string(), true)]);

    let taken = provider_trip(&base, "google/start?mode=link", Some(&newcomer)).await;
    assert_eq!(landing(&taken), "/#oauth_error=already_linked");

    // Proving who they are again gives the same browser a new session. Only an
    // identity that is already linked to the account will do.
    sqlx::query("UPDATE sessions SET created_at = 1").execute(&pool).await.unwrap();
    let wrong = provider_trip(&base, "google/start?mode=reauth", Some(&newcomer)).await;
    assert_eq!(landing(&wrong), "/#oauth_error=interrupted");
    assert_eq!(session_of(&newcomer).await["authenticated"], true);
    let proved = provider_trip(&base, "google/start?mode=reauth", Some(&owner)).await;
    assert_eq!(landing(&proved), "/#/account");
    assert_eq!(session_of(&owner).await["authenticated"], false, "the old session is replaced");
    assert_eq!(session_of(&Browser::from_sign_in(&base, &proved)).await, account);
    let proofs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE created_at > 1")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(proofs, 1, "no other session counts as proved");
    cleanup.cleanup().await;
}

/// How many of each earlier way in an account still has: password, the
/// original browser session, desktop session, desktop approval not collected
/// yet, Microsoft link, and email tokens.
async fn earlier_ways_in(pool: &sqlx::PgPool, email: &str, session: &str) -> [i64; 6] {
    let (password_hash, a, b, c, d, e): (String, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT u.password_hash, \
            (SELECT COUNT(*) FROM sessions WHERE user_id = u.id AND token_hash = $2), \
            (SELECT COUNT(*) FROM desktop_sessions WHERE user_id = u.id), \
            (SELECT COUNT(*) FROM desktop_auth_flows WHERE approved_user_id = u.id), \
            (SELECT COUNT(*) FROM oauth_identities WHERE user_id = u.id AND provider = 'microsoft'), \
            (SELECT COUNT(*) FROM email_tokens WHERE user_id = u.id) \
         FROM users u WHERE u.email = $1",
    )
    .bind(email)
    .bind(stun_server::security::token_hash(session))
    .fetch_one(pool)
    .await
    .unwrap();
    let password = stun_server::security::verify_password("correct horse battery", &password_hash);
    [password as i64, a, b, c, d, e]
}

#[tokio::test]
async fn confirming_the_email_while_linking_removes_every_earlier_way_in() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let (base, provider) = spawn_provider_server(&pool).await;
    const EVERYTHING: [i64; 6] = [1, 1, 1, 1, 1, 1];
    const NOTHING: [i64; 6] = [0; 6];

    let google = |email: &str| json!({"sub": email, "email": email, "email_verified": true});
    let github = |email: &str| json!({"id": 7, "emails": [{"email": email, "primary": true, "verified": true}]});
    for (label, email, confirmed, start, person, left) in [
        ("Google, by email", "a@gmail.com", false, "google/start", google("a@gmail.com"), NOTHING),
        ("GitHub, by email", "b@example.com", false, "github/start", github("b@example.com"), NOTHING),
        ("Google, from the account page", "c@example.com", false, "google/start?mode=link", google("c@example.com"), NOTHING),
        ("a different email is not confirmed", "d@example.com", false, "google/start?mode=link", google("other@gmail.com"), EVERYTHING),
        ("already confirmed", "e@gmail.com", true, "google/start", google("e@gmail.com"), EVERYTHING),
    ] {
        // Whoever registered the address set up every kind of sign-in.
        let earlier = seeded_account(&base, &pool, email, false).await;
        desktop_token_for(&base, &earlier, "mac").await;
        for statement in [
            "UPDATE users SET email_verified_at = CASE WHEN $2 THEN 1 END WHERE email = $1",
            "INSERT INTO desktop_auth_flows (id, challenge, user_code, device_name, machine_id, platform, app_version, \
                approved_user_id, expires_at, created_at) \
             SELECT id, 'x', 'x', 'pc', 'pc', 'windows', '1', id, 9999999999, 1 FROM users WHERE email = $1 AND $2 IS NOT NULL",
            "INSERT INTO oauth_identities (provider, subject, user_id, email, created_at, last_used_at) \
             SELECT 'microsoft', id, id, email, 1, 1 FROM users WHERE email = $1 AND $2 IS NOT NULL",
            "INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) \
             SELECT id, id, 'reset', 9999999999 FROM users WHERE email = $1 AND $2 IS NOT NULL",
        ] {
            sqlx::query(statement).bind(email).bind(confirmed).execute(&pool).await.unwrap();
        }
        assert_eq!(earlier_ways_in(&pool, email, &earlier.session).await, EVERYTHING, "{label}: set up");
        // They also left a link of their own open at the provider.
        provider.signed_in_as(json!({"id": email.as_bytes()[0], "emails": [{"email": "else@example.com", "verified": true}]}));
        let unfinished = agree_at_provider(&base, "github/start?mode=link", Some(&earlier)).await;

        provider.signed_in_as(person);
        let linking = start.contains("mode=link");
        let accepted = provider_trip(&base, start, linking.then_some(&earlier)).await;
        let name = start.split('/').next().unwrap();
        let landed = if linking { format!("/#linked={name}") } else { "/#signed-in".into() };
        assert_eq!(landing(&accepted), landed, "{label}");
        assert_eq!(earlier_ways_in(&pool, email, &earlier.session).await, left, "{label}");

        let unfinished = come_back(&base, &unfinished).await;
        if left == EVERYTHING {
            assert_eq!(landing(&unfinished), "/#linked=github", "{label}");
            continue;
        }
        assert_eq!(landing(&unfinished), "/#oauth_error=login_required", "{label}");
        // The person who owns the address is signed in to a confirmed account.
        assert_eq!(
            session_of(&Browser::from_sign_in(&base, &accepted)).await,
            json!({
                "authenticated": true, "email": email, "email_verified": true,
                "is_admin": false, "has_password": false, "linked_providers": [name],
            }),
            "{label}"
        );
    }
    cleanup.cleanup().await;
}

#[tokio::test]
async fn a_password_change_in_flight_cannot_undo_the_removal() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let (base, google) = spawn_provider_server(&pool).await;
    let email = "owner@gmail.com";
    let earlier = seeded_account(&base, &pool, email, false).await;
    // A session unused for hours is refreshed as the request is let in. Pausing
    // that refresh holds the change between its session check and the rest.
    sqlx::raw_sql(
        "UPDATE users SET email_verified_at = NULL; UPDATE sessions SET last_seen_at = 1; \
         CREATE FUNCTION pause() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock_shared(861); RETURN NULL; END $$; \
         CREATE TRIGGER pause BEFORE UPDATE ON sessions FOR EACH STATEMENT EXECUTE FUNCTION pause();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut pause = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(861)").execute(&mut *pause).await.unwrap();
    let set_password = |browser: &Browser, password: &str| {
        browser
            .request(reqwest::Method::POST, "/api/v1/auth/password")
            .json(&json!({"current_password": "", "new_password": password}))
            .send()
    };
    let late = tokio::spawn(set_password(&earlier, "set after the removal"));
    let waiting = "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                   AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))";
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the password change never reached its session check");

    google.signed_in_as(json!({"sub": "g-1", "email": email, "email_verified": true}));
    let owner = Browser::from_sign_in(&base, &provider_trip(&base, "google/start", None).await);
    pause.rollback().await.unwrap();
    assert_eq!(late.await.unwrap().unwrap().status(), 401);
    let session = session_of(&owner).await;
    assert_eq!((&session["authenticated"], &session["has_password"]), (&json!(true), &json!(false)));

    // The owner can still set a first password of their own.
    assert_eq!(set_password(&owner, "chosen by the owner").await.unwrap().status(), 200);
    assert_eq!(session_of(&owner).await["has_password"], true);
    cleanup.cleanup().await;
}

#[tokio::test]
async fn google_links_by_email_only_for_gmail_and_workspace_addresses() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let (base, google) = spawn_provider_server(&pool).await;
    for (label, email, verified, workspace, links) in [
        ("Gmail", "pat@gmail.com", true, None, true),
        ("Workspace", "pat@company.example", true, Some("company.example"), true),
        ("another address Google once checked", "pat@example.com", true, None, false),
        ("an unchecked address in a Workspace", "pat@unchecked.example", false, Some("unchecked.example"), false),
        ("a look-alike of Gmail", "pat@gmail.com.example.com", true, None, false),
        ("another look-alike", "pat@notgmail.com", true, None, false),
    ] {
        let account = seeded_account(&base, &pool, email, false).await;
        let mut person = json!({"sub": email, "email": email, "email_verified": verified});
        if let Some(domain) = workspace {
            person["hd"] = domain.into();
        }
        google.signed_in_as(person);
        let trip = provider_trip(&base, "google/start", None).await;
        if links {
            assert_eq!(landing(&trip), "/#signed-in", "{label}");
            assert_eq!(session_of(&Browser::from_sign_in(&base, &trip)).await["email"], email, "{label}");
        } else {
            assert_eq!(landing(&trip), "/#oauth_error=email_unverified", "{label}");
            assert!(set_cookie(&trip, "swarm_session").is_none(), "{label}");
            assert_eq!(session_of(&account).await["linked_providers"], json!([]), "{label}");
            // The way forward the message gives.
            let linked = provider_trip(&base, "google/start?mode=link", Some(&account)).await;
            assert_eq!(landing(&linked), "/#linked=google", "{label}");
        }
        let after = session_of(&account).await;
        assert_eq!((&after["has_password"], &after["linked_providers"]), (&json!(true), &json!(["google"])), "{label}");
    }
    cleanup.cleanup().await;
}

#[tokio::test]
async fn provider_sign_in_refuses_disabled_accounts_and_spent_states() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let (base, google) = spawn_provider_server(&pool).await;

    // Linked before it was disabled, and only sharing the email. The second
    // was never confirmed, and must not be taken over either.
    let linked = seeded_account(&base, &pool, "linked@gmail.com", false).await;
    let unlinked = seeded_account(&base, &pool, "unlinked@gmail.com", false).await;
    google.signed_in_as(json!({"sub": "linked@gmail.com", "email": "linked@gmail.com", "email_verified": true}));
    provider_trip(&base, "google/start?mode=link", Some(&linked)).await;
    sqlx::query("UPDATE users SET disabled_at = 1, email_verified_at = CASE WHEN email LIKE 'linked%' THEN 1 END")
        .execute(&pool).await.unwrap();
    for (email, session, identities) in [
        ("linked@gmail.com", &linked.session, 1),
        ("unlinked@gmail.com", &unlinked.session, 0),
    ] {
        google.signed_in_as(json!({"sub": email, "email": email, "email_verified": true}));
        let refused = provider_trip(&base, "google/start", None).await;
        assert_eq!(landing(&refused), "/#oauth_error=disabled", "{email}");
        assert!(set_cookie(&refused, "swarm_session").is_none(), "{email}");
        assert_eq!(sign_in_history(&pool, email).await, [("google".to_string(), false)]);
        assert_eq!(earlier_ways_in(&pool, email, session).await, [1, 1, 0, 0, 0, 0], "{email}");
        let held: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_identities WHERE subject = $1")
            .bind(email).fetch_one(&pool).await.unwrap();
        assert_eq!(held, identities, "{email}");
    }

    google.signed_in_as(json!({"sub": "g-1", "email": "someone@gmail.com", "email_verified": true}));
    let returning = agree_at_provider(&base, "google/start", None).await;
    assert_eq!(landing(&come_back(&base, &returning).await), "/#signed-in");
    let reused = come_back(&base, &returning).await;
    assert_eq!(landing(&reused), "/#oauth_error=state_mismatch");
    assert!(set_cookie(&reused, "swarm_session").is_none());

    let returning = agree_at_provider(&base, "google/start", None).await;
    sqlx::query("UPDATE oauth_states SET expires_at = $1")
        .bind(stun_server::db::now() - 1).execute(&pool).await.unwrap();
    let expired = come_back(&base, &returning).await;
    assert_eq!(landing(&expired), "/#oauth_error=expired");
    assert!(set_cookie(&expired, "swarm_session").is_none());
    cleanup.cleanup().await;
}

#[tokio::test]
async fn provider_sign_in_starts_are_rate_limited_per_address() {
    let (pool, cleanup) = open_direct_db().await;
    let (base, _provider) = spawn_provider_server(&pool).await;
    let client = no_redirects();
    let start = || client.get(format!("{base}/api/v1/oauth/google/start")).send();
    for _ in 0..60 {
        assert_eq!(start().await.unwrap().status(), 303);
    }
    assert_eq!(error_code(start().await.unwrap()).await, (429, "rate_limited".into()));
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM oauth_states").fetch_one(&pool).await.unwrap();
    assert_eq!(stored, 60, "a refused start stores nothing");
    cleanup.cleanup().await;
}

// ---- Approving a device from the website ----

/// Registers `server` to the account, as its owner does from SWARM Server.
/// Returns the server's id and its own credential.
async fn link_server(
    pool: &sqlx::PgPool,
    server: &ProvisionManagedSwarmResponse,
    email: &str,
) -> (String, String) {
    use stun_server::security::{generate_token, new_id, token_hash};
    let (id, credential) = (new_id(), generate_token());
    sqlx::query(
        "INSERT INTO media_servers (id, owner_user_id, swarm_id, name, platform, app_version, \
         credential_hash, registered_at, heartbeat_at) \
         SELECT $1, u.id, $2, $3, 'test', '1.0.0', $4, $5, $5 FROM users u WHERE u.email = $6",
    )
    .bind(&id)
    .bind(&server.swarm.id)
    .bind(&server.swarm.name)
    .bind(token_hash(&credential))
    .bind(stun_server::db::now())
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    (id, credential)
}

async fn show_code(base: &str, device: &DeviceRegistration) -> CreateActivationResponse {
    reqwest::Client::new()
        .post(format!("{base}/api/v1/activations"))
        .json(&serde_json::json!({ "device": device }))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap()
}

/// POST to a website approval route: status and body.
async fn website(account: &Browser, step: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
    let response = account
        .request(reqwest::Method::POST, &format!("/api/platform/v1/activations/{step}"))
        .json(&body)
        .send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or_default())
}

async fn look_up(account: &Browser, code: &str) -> (u16, serde_json::Value) {
    website(account, "lookup", serde_json::json!({ "code": code })).await
}

async fn approve_on_website(account: &Browser, found: &serde_json::Value, server: &str) -> (u16, serde_json::Value) {
    let body = serde_json::json!({ "confirmation": found["confirmation"], "server_id": server });
    website(account, "approve", body).await
}

#[tokio::test]
async fn a_code_approved_on_the_website_joins_one_chosen_server() {
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_with_db(pool.clone(), 600).await;
    let owner = seeded_account(&base, &pool, "owner@example.com", false).await;
    let den = provision_server(&base, "11", "Den").await;
    let attic = provision_server(&base, "33", "Attic").await;
    let (den_id, _) = link_server(&pool, &den, "owner@example.com").await;
    let (attic_id, _) = link_server(&pool, &attic, "owner@example.com").await;

    // A Roku has no certificate. It registers the hash of a secret the same way.
    let mut roku = registration("Den Roku", DeviceType::Client, "roku-1", "55");
    roku.platform = "roku".into();
    for device in [family_tv(), roku] {
        let shown = show_code(&base, &device).await;
        let (status, found) = look_up(&owner, &shown.code).await;
        assert_eq!((status, &found["device_name"]), (200, &device.name.clone().into()));
        assert_eq!(found["server_id"], serde_json::Value::Null, "any of their servers");
        let poll = || async {
            reqwest::Client::new()
                .get(format!("{base}/api/v1/activations/{}", shown.activation_id))
                .bearer_auth(&shown.poll_token)
                .send().await.unwrap().json::<ActivationStatusResponse>().await.unwrap()
        };
        assert_eq!(poll().await.status, ActivationStatus::Pending, "a lookup approves nothing");

        // Approved for both servers at the same moment, it joins only one.
        let (_, again) = look_up(&owner, &shown.code).await;
        let (first, second) = tokio::join!(
            approve_on_website(&owner, &found, &den_id),
            approve_on_website(&owner, &again, &attic_id),
        );
        let mut outcomes = [first.0, second.0];
        outcomes.sort();
        assert_eq!(outcomes, [200, 404]);
        let (server, server_id, other) =
            if first.0 == 200 { (&den, &den_id, &attic) } else { (&attic, &attic_id, &den) };
        let approved = poll().await;
        assert_eq!(approved.status, ActivationStatus::Approved);
        assert_eq!(approved.swarm.unwrap().id, server.swarm.id);
        assert_eq!(roster_status(&base, &server.swarm.id, &shown.access_token).await, 200);
        assert_ne!(roster_status(&base, &other.swarm.id, &shown.access_token).await, 200);

        let (by, name): (String, String) = sqlx::query_as(
            "SELECT u.email, a.device_name FROM website_approvals a JOIN users u ON u.id = a.approved_by \
             WHERE a.device_id = $1 AND a.server_id = $2",
        )
        .bind(approved.device_id.as_deref())
        .bind(server_id)
        .fetch_one(&pool).await.unwrap();
        assert_eq!((by.as_str(), name), ("owner@example.com", device.name));
    }
    cleanup.cleanup().await;
}

#[tokio::test]
async fn the_website_refuses_to_add_a_device() {
    use serde_json::json;
    let (pool, cleanup) = open_direct_db().await;
    let base = spawn_with_db(pool.clone(), 600).await;
    let owner = seeded_account(&base, &pool, "owner@example.com", false).await;
    let stranger = seeded_account(&base, &pool, "stranger@example.com", false).await;
    let den = provision_server(&base, "11", "Den").await;
    let attic = provision_server(&base, "33", "Attic").await;
    let (den_id, den_credential) = link_server(&pool, &den, "owner@example.com").await;
    let (attic_id, _) = link_server(&pool, &attic, "stranger@example.com").await;
    let run = |sql: &'static str| {
        let pool = pool.clone();
        async move { sqlx::raw_sql(sql).execute(&pool).await.unwrap() }
    };
    let set_switch = |on: bool| {
        reqwest::Client::new()
            .put(format!("{base}/api/platform/v1/website-approval"))
            .bearer_auth(&den_credential)
            .json(&json!({ "website_approval": on }))
            .send()
    };

    // (case, what goes wrong after a good lookup, what puts it right, answer)
    let fine = "SELECT 1";
    let cases = [
        ("another account's server", fine, fine, (404, "not_found")),
        ("unconfirmed email", "UPDATE users SET email_verified_at = NULL", "UPDATE users SET email_verified_at = 1", (403, "forbidden")),
        // In use all along and good for another month, but signed in long ago.
        ("no recent proof of identity", "UPDATE sessions SET created_at = created_at - 601, expires_at = expires_at + 2592000",
            "UPDATE sessions SET created_at = created_at + 601", (403, "reauthenticate")),
        ("missing CSRF header", fine, fine, (403, "forbidden")),
        ("expired code", "UPDATE device_activations SET expires_at = 1", fine, (404, "not_found")),
        ("used code", "UPDATE device_activations SET status = 'approved', approved_at = 1, approved_swarm_id = o.swarm_id,
            completed_device_id = o.owner_device_id FROM managed_swarm_owners o", fine, (404, "not_found")),
        ("website approval off", fine, fine, (403, "website_approval_off")),
        ("device limit reached",
            "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, platform, app_version, access_token_hash, created_at)
               SELECT 'full-' || n, (SELECT id FROM users WHERE email = 'owner@example.com'), 'TV', 'client', 'full-' || n, n::text, 'test', '1', 'full-' || n, 1 FROM generate_series(1, 20) n;
             INSERT INTO swarm_devices (swarm_id, device_id, joined_at)
               SELECT m.swarm_id, d.id, 1 FROM devices d, media_servers m WHERE d.id LIKE 'full-%' AND m.name = 'Den'",
            "DELETE FROM devices WHERE id LIKE 'full-%'", (409, "client_limit")),
    ];
    for (case, break_it, repair, (status, code)) in cases {
        let shown = show_code(&base, &family_tv()).await;
        let (looked_up, found) = look_up(&owner, &shown.code).await;
        assert_eq!(looked_up, 200, "{case}: {found}");
        run(break_it).await;
        if case == "website approval off" {
            // The account can see the switch and has no way to change it.
            let tried = owner.request(reqwest::Method::PUT, "/api/platform/v1/website-approval")
                .json(&json!({ "website_approval": false })).send().await.unwrap();
            assert_eq!(tried.status(), 401);
            set_switch(false).await.unwrap().error_for_status().unwrap();
        }
        let answer = match case {
            "another account's server" => {
                let theirs = approve_on_website(&owner, &found, &attic_id).await;
                let missing = approve_on_website(&owner, &found, "no-such-server").await;
                assert_eq!(theirs, missing, "no hint that the server exists");
                theirs
            }
            "missing CSRF header" => {
                let response = reqwest::Client::new()
                    .post(format!("{base}/api/platform/v1/activations/approve"))
                    .header("cookie", format!("swarm_session={}; swarm_csrf={}", owner.session, owner.csrf))
                    .json(&json!({ "confirmation": found["confirmation"], "server_id": den_id }))
                    .send().await.unwrap();
                (response.status().as_u16(), response.json().await.unwrap())
            }
            _ => approve_on_website(&owner, &found, &den_id).await,
        };
        assert_eq!((answer.0, answer.1["code"].as_str().unwrap()), (status, code), "{case}: {}", answer.1);
        run(repair).await;
        set_switch(true).await.unwrap().error_for_status().unwrap();
        // One account's confirmation is no use to another.
        assert_eq!(approve_on_website(&stranger, &found, &attic_id).await.0, 404, "{case}");
        let added: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM website_approvals) + (SELECT COUNT(*) FROM devices WHERE machine_id = 'tv-1')",
        )
        .fetch_one(&pool).await.unwrap();
        assert_eq!(added, 0, "{case}");
        run("DELETE FROM device_activations; DELETE FROM website_pairing_guesses").await;
    }

    // A code the service does not know: why a server could not be asked.
    for (case, hint) in [
        ("offline", "Den is offline"),
        ("too old to be asked", "Update SWARM Server"),
    ] {
        // An older server keeps its connection open and never says it can answer.
        let mut connection = match case {
            "offline" => None,
            _ => Some(ws_connect(&base, &den.device_id, &den.access_token).await),
        };
        let (status, body) = look_up(&owner, "12345678").await;
        let message = body["message"].as_str().unwrap();
        assert!(status == 404 && message.contains(hint), "{case}: {message}");
        assert!(!message.contains("Attic"), "another account's server is never named");
        if let Some(connection) = &mut connection {
            let sent = tokio::time::timeout(std::time::Duration::from_millis(300), connection.next()).await;
            assert!(sent.is_err(), "an older server gets no message it doesn't know");
        }
    }

    // Guesses run out for the account, found or not. This computer's address is
    // never blocked, so only the account's own limit can stop them.
    run("DELETE FROM website_pairing_guesses").await;
    let shown = show_code(&base, &family_tv()).await;
    for guess in 0..10 {
        let code = if guess % 2 == 0 { &shown.code } else { "87654321" };
        assert_ne!(look_up(&owner, code).await.0, 429, "guess {guess}");
    }
    assert_eq!(look_up(&owner, &shown.code).await.0, 429);
    assert_eq!(look_up(&stranger, &shown.code).await.0, 200, "others are not held up");
    cleanup.cleanup().await;
}

//! End-to-end exercise of the Phase 1 exit criteria, fully in-process:
//! account → swarm → join codes → two device registrations → WSS presence →
//! signal relay → roster fetch → revocation.

use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::sync::Arc;
use stun_server::config::Config;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router;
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
    let (db, scratch) = stun_server::db::connect_scratch_db(&e2e_admin_url(), "e2e")
        .await
        .unwrap();
    let base = spawn_with_db(db, activation_ttl_secs).await;
    (base, scratch)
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
    let config = Config {
        database_url: "scratch".into(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        reflector_ports: vec![443, 3478],
        public_url: "http://test.invalid".into(),
        session_ttl_secs: 3600,
        join_code_ttl_secs: 900,
        activation_ttl_secs,
        managed_swarm_lease_secs: 2_592_000,
        managed_swarm_max_clients: 20,
        smtp: None,
    };
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        activation_allocations: stun_server::security::AllocationLimiter::new(
            20,
            std::time::Duration::from_secs(3600),
        ),
        managed_swarm_allocations: stun_server::security::AllocationLimiter::new(
            5,
            std::time::Duration::from_secs(3600),
        ),
        mailer: Mailer::from_config(None),
    });
    let router = build_router(state, None);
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
        let mut session = String::new();
        let mut csrf = String::new();
        for value in response.headers().get_all(reqwest::header::SET_COOKIE) {
            let raw = value.to_str().unwrap();
            let (pair, _) = raw.split_once(';').unwrap_or((raw, ""));
            let (name, val) = pair.split_once('=').unwrap();
            match name {
                "swarm_session" => session = val.to_string(),
                "swarm_csrf" => csrf = val.to_string(),
                _ => {}
            }
        }
        assert!(
            !session.is_empty() && !csrf.is_empty(),
            "login must set both cookies"
        );
        Self {
            client,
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

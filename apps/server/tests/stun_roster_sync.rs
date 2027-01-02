//! Proves the STUN roster → `AllowedPeers` wiring end to end: a real
//! `ServerCore` and a TV register against a real (in-process) STUN server,
//! the server syncs the TV into its allowed-peer set, an actual QUIC
//! connection succeeds once (and only once) that sync has happened, and
//! revoking the TV on the STUN server locks it back out after a resync.
//!
//! It also pins down what a SWARM is: media servers that share TVs and
//! nothing else. Each approves and removes its own, and no server lets
//! another one in.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::Config as StunConfig;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router;
use stun_server::security::BruteForceBlocker;
use stun_server::state::AppState;
use swarm_core::peer::PeerRequest;
use swarm_core::rest::{ActivationStatus, DeviceRegistration, DeviceType};
use swarm_media::roots::MediaRoot;
use swarm_p2p::endpoint::{connect, send_request};
use swarm_p2p::identity::{ensure_identity, DeviceIdentity};
use swarm_server::roku_https::RokuAccess;
use swarm_server::router_port::{RouterPortPolicy, RouterPortSettings};
use swarm_server::{Approval, ServerConfig, ServerCore, TokenStoreMode};
use swarm_stun_client::StunClient;

// These are full-process integration tests: every case starts mDNS, QUIC,
// pairing, HTTP, and SQLite fixtures that continue background work for the
// duration of the test binary. Running the cases concurrently makes those OS
// fixtures compete and has produced unrelated AddrInUse/network/SQLite-open
// failures. Serialize this file while leaving the rest of the workspace's
// tests parallel.
static INTEGRATION_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn spawn_stun_server() -> String {
    spawn_stun_server_with_db().await.0
}

async fn spawn_stun_server_with_db() -> (String, sqlx::PgPool) {
    // Never contacted, but a server advertising none leaves the signaling
    // link down, so the supervisor re-provisions mid-test and rotates the
    // access token under an in-flight request.
    spawn_stun_server_with_db_and_reflector(9).await
}

async fn spawn_stun_server_with_db_and_reflector(reflector_port: u16) -> (String, sqlx::PgPool) {
    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, _scratch) = stun_server::db::connect_scratch_db(&admin_url, "swarm-roster-sync-stun")
        .await
        .unwrap();
    let config = StunConfig {
        database_url: "scratch".into(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        reflector_ports: vec![reflector_port],
        public_url: "http://test.invalid".into(),
        session_ttl_secs: 3600,
        join_code_ttl_secs: 900,
        activation_ttl_secs: 600,
        managed_swarm_lease_secs: 2_592_000,
        managed_swarm_max_clients: 20,
        demo: Default::default(),
        smtp: None,
        admin_emails: Vec::new(),
        secret_key: None,
    };
    let pool = db.clone();
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        demo_allocations: stun_server::security::AllocationLimiter::new(
            30,
            std::time::Duration::from_secs(3600),
        ),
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
        mailer: Mailer::from_config(None),
        http: reqwest::Client::new(),
    });
    state.hub.roku.allow_loopback();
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
    (format!("http://{addr}"), pool)
}

/// Links `server` to a confirmed account the way its owner does: from the page
/// SWARM Server opens. Returns the signed-in browser and the server's id.
async fn link_to_account(base: &str, db: &sqlx::PgPool, server: &ServerCore) -> (Browser, String) {
    let owner = Browser::login_fresh_account(base, "owner@example.com").await;
    sqlx::query("UPDATE users SET email_verified_at = 1").execute(db).await.unwrap();
    eventually("the server is ready to link", async || server.platform_enrollment_url().await.is_ok()).await;
    let url = server.platform_enrollment_url().await.unwrap();
    let (_, token) = url.split_once("#enroll=").unwrap();
    let linked = owner
        .post("/api/platform/v1/enrollments/claim", serde_json::json!({ "token": token }))
        .await;
    assert_eq!(linked.0, 200, "{}", linked.1);
    eventually("the switch appears", async || server.website_approval() == Some(true)).await;
    (owner, linked.1["id"].as_str().unwrap().to_string())
}

/// Well under the 30-second roster sync and the minute between heartbeats, so
/// a pass proves nothing waited for those.
async fn eventually(what: &str, check: impl AsyncFn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !check().await {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Minimal cookie-session client for the STUN web API — just enough to
/// register an account, create a swarm, mint join codes, and revoke a
/// device, mirroring `apps/stun-server/tests/e2e.rs`'s `Browser` helper.
struct Browser {
    client: reqwest::Client,
    base: String,
    session: String,
    csrf: String,
}

impl Browser {
    async fn login_fresh_account(base: &str, email: &str) -> Self {
        let client = reqwest::Client::new();
        let password = "correct horse battery";
        client
            .post(format!("{base}/api/v1/auth/register"))
            .json(&serde_json::json!({"email": email, "password": password}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let response = client
            .post(format!("{base}/api/v1/auth/login"))
            .json(&serde_json::json!({"email": email, "password": password}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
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

    /// Status and body of a POST with a JSON body.
    async fn post(&self, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let response = self.request(reqwest::Method::POST, path).json(&body).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or_default())
    }

    async fn look_up(&self, code: &str) -> (u16, serde_json::Value) {
        self.post("/api/platform/v1/activations/lookup", serde_json::json!({ "code": code })).await
    }

    /// Types `code` on the website and approves what comes back. Returns the
    /// id the device has in the server's list there.
    async fn approve_on_website(&self, server_id: &str, code: &str) -> String {
        let (status, found) = self.look_up(code).await;
        assert_eq!(status, 200, "{found}");
        let (status, added) = self
            .post(
                "/api/platform/v1/activations/approve",
                serde_json::json!({ "confirmation": found["confirmation"], "server_id": server_id }),
            )
            .await;
        assert_eq!(status, 200, "{added}");
        added["device_id"].as_str().unwrap().to_string()
    }

    async fn website_devices(&self, server_id: &str) -> Vec<String> {
        let path = format!("/api/platform/v1/servers/{server_id}/devices");
        let listed: Vec<serde_json::Value> =
            self.request(reqwest::Method::GET, &path).send().await.unwrap().json().await.unwrap();
        listed.iter().map(|device| device["id"].as_str().unwrap().to_string()).collect()
    }

    async fn remove_on_website(&self, server_id: &str, device: &str) {
        let path = format!("/api/platform/v1/servers/{server_id}/devices/{device}");
        let removed = self.request(reqwest::Method::DELETE, &path).send().await.unwrap();
        assert_eq!(removed.status(), 204);
    }

    async fn create_swarm(&self, name: &str) -> String {
        let body: serde_json::Value = self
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
        body["id"].as_str().unwrap().to_string()
    }

    async fn create_code(&self, swarm_id: &str) -> String {
        let body: serde_json::Value = self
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
        body["code"].as_str().unwrap().to_string()
    }

    async fn revoke_device(&self, device_id: &str) {
        self.request(
            reqwest::Method::DELETE,
            &format!("/api/v1/devices/{device_id}"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    }
}

async fn spawn_media_server(tag: &str) -> Arc<ServerCore> {
    start_media_server(tag, None).await
}

async fn start_media_server(tag: &str, managed_rendezvous_url: Option<String>) -> Arc<ServerCore> {
    start_media_server_with(tag, managed_rendezvous_url, false).await
}

async fn start_media_server_with(
    tag: &str,
    managed_rendezvous_url: Option<String>,
    demo_mode: bool,
) -> Arc<ServerCore> {
    ServerCore::start_with_demo_mode(config_for(tag, managed_rendezvous_url), true, demo_mode)
        .await
        .unwrap()
}

fn config_for(tag: &str, managed_rendezvous_url: Option<String>) -> ServerConfig {
    let base = std::env::temp_dir().join(format!("swarm-roster-sync-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".to_string(),
            path: media_root,
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        // Real OS keyring behavior isn't something to assert on in an
        // automated test — see swarm_stun_client::TokenStore::file_only.
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url,
    }
}

/// A TV: its own certificate and, once something approved it, its one
/// SWARM access token.
struct Tv {
    identity: DeviceIdentity,
    name: String,
    token: Option<String>,
    device_id: Option<String>,
}

impl Tv {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("swarm-roster-tv-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self {
            identity: ensure_identity(&dir).unwrap(),
            name: tag.to_string(),
            token: None,
            device_id: None,
        }
    }

    fn registration(&self) -> DeviceRegistration {
        DeviceRegistration {
            name: self.name.clone(),
            device_type: DeviceType::Client,
            machine_id: format!("machine-{}", self.name),
            cert_fingerprint: self.identity.fingerprint.clone(),
            platform: "android-tv".into(),
            app_version: "test".into(),
            metadata: Default::default(),
        }
    }

    async fn join_with_code(&mut self, stun_base: &str, code: &str) {
        let joined = StunClient::new(stun_base.to_string())
            .register_device(code, self.registration())
            .await
            .unwrap();
        self.token = Some(joined.access_token);
        self.device_id = Some(joined.device_id);
    }

    /// The on-screen code flow, approved from `server`.
    async fn get_approved_by(&mut self, stun_base: &str, server: &ServerCore) {
        let activation = StunClient::new(stun_base.to_string())
            .create_activation(self.registration(), self.token.as_deref())
            .await
            .unwrap();
        let approved = server
            .approve_activation(&activation.activation_id)
            .await
            .unwrap();
        assert_eq!(approved.status, ActivationStatus::Approved);
        self.token.get_or_insert(activation.access_token);
        self.device_id = approved.device_id;
    }

    async fn can_use(&self, server: &ServerCore) -> bool {
        can_use_connection(
            server.listen_addr,
            &self.identity,
            &server.identity.fingerprint,
        )
        .await
    }
}

async fn fetch_thumbprint(connection: &quinn::Connection) -> bool {
    let request = PeerRequest {
        path: "/catalog/thumbprint".into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    };
    match send_request(connection, &request).await {
        Ok((header, _)) => header.status == 200,
        Err(_) => false,
    }
}

/// TLS 1.3 client-cert rejection doesn't always surface as a `connect()`
/// error: the client can finish its side of the handshake before the server
/// reacts to a bad/absent client cert, so the rejection often only shows up
/// on the *first use* of the connection. Treat either a connect-time error
/// or a first-request error as "not authorized" — same pattern as
/// `apps/server/tests/lan_direct_play.rs`'s `unpinned_client_is_refused_at_tls`.
async fn can_use_connection(
    addr: SocketAddr,
    dialer: &DeviceIdentity,
    target_fingerprint: &str,
) -> bool {
    match connect(addr, dialer, target_fingerprint).await {
        Ok(connection) => fetch_thumbprint(&connection).await,
        Err(_) => false,
    }
}

#[tokio::test]
async fn roster_sync_grants_and_revokes_quic_access() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "roster-sync@example.com").await;
    let swarm_id = browser.create_swarm("Home").await;

    let server = spawn_media_server("one").await;
    let mut tv = Tv::new("grant-tv");

    // The server joins alone: nobody else in the swarm yet.
    let code = browser.create_code(&swarm_id).await;
    server
        .register_with_stun(&stun_base, &code, "Server One")
        .await
        .unwrap();
    assert!(server.allowed.is_empty());

    // Before the TV ever registers, its identity is a stranger to the server.
    assert!(
        !tv.can_use(&server).await,
        "an unregistered identity must not be able to connect"
    );

    // The TV joins. The server hasn't resynced yet, so it still doesn't know.
    tv.join_with_code(&stun_base, &browser.create_code(&swarm_id).await)
        .await;
    assert!(!server.allowed.contains(&tv.identity.fingerprint));
    assert!(
        !tv.can_use(&server).await,
        "roster hasn't synced yet; must still be refused"
    );

    // Resync (the GUI "Resync" button / periodic tick) picks up the new member.
    let count = server.resync().await.unwrap();
    assert_eq!(count, 1);
    assert!(
        tv.can_use(&server).await,
        "the TV must now be able to connect"
    );

    // Revoke the TV on the STUN server; after a resync the server must lock
    // it back out — revocation actually propagates, not just adds.
    browser.revoke_device(tv.device_id.as_ref().unwrap()).await;
    server.resync().await.unwrap();
    assert!(!server.allowed.contains(&tv.identity.fingerprint));
    assert!(
        !tv.can_use(&server).await,
        "a revoked device must be refused after resync"
    );
}

/// Demo mode syncs the roster every 5 s, so a TV that just joined the demo
/// swarm connects on its own, with no manual resync, well inside 10 s.
#[tokio::test]
async fn demo_mode_connects_a_newly_joined_tv_without_a_manual_resync() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "demo-roster@example.com").await;
    let swarm_id = browser.create_swarm("Demo").await;

    let server = start_media_server_with("demo", None, true).await;
    let mut tv = Tv::new("demo-tv");
    let code = browser.create_code(&swarm_id).await;
    server
        .register_with_stun(&stun_base, &code, "Demo Server")
        .await
        .unwrap();

    tv.join_with_code(&stun_base, &browser.create_code(&swarm_id).await)
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !tv.can_use(&server).await {
        assert!(
            std::time::Instant::now() < deadline,
            "a demo server must pick up a newly joined TV within 10 s"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[tokio::test]
async fn restart_restores_the_stun_link_and_allowed_peers() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "restart@example.com").await;
    let swarm_id = browser.create_swarm("Home").await;

    let mut tv = Tv::new("restart-tv");

    let base =
        std::env::temp_dir().join(format!("swarm-roster-sync-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    let config = ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".to_string(),
            path: media_root.clone(),
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    };
    let first_run = ServerCore::start(config.clone()).await.unwrap();
    let code = browser.create_code(&swarm_id).await;
    first_run
        .register_with_stun(&stun_base, &code, "Restartable")
        .await
        .unwrap();
    let fingerprint_before_restart = first_run.identity.fingerprint.clone();
    drop(first_run); // simulate process exit; nothing further touches this handle

    // A TV joins the same swarm while our device is "offline".
    tv.join_with_code(&stun_base, &browser.create_code(&swarm_id).await)
        .await;

    // "Restart": start a new ServerCore over the same data_dir. It must
    // restore the identity (same fingerprint), the STUN link, and — after
    // its restore-time sync — the TV that joined while it was down.
    let second_run = ServerCore::start(config).await.unwrap();
    assert_eq!(second_run.identity.fingerprint, fingerprint_before_restart);
    assert!(second_run.stun_link().await.is_some());
    // restore_stun_link's initial sync races the test; resync deterministically.
    second_run.resync().await.unwrap();
    assert!(second_run.allowed.contains(&tv.identity.fingerprint));
}

/// Regression for a real desktop upgrade: an installation already linked
/// through the old account/join-code flow had a valid device token, so startup
/// skipped managed provisioning. Entering a TV activation code then failed
/// with 403 because that legacy device did not own a managed swarm.
#[tokio::test]
async fn configured_managed_swarm_migrates_an_existing_manual_link_before_tv_approval() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "managed-migration@example.com").await;
    let legacy_swarm_id = browser.create_swarm("Legacy Home").await;

    let base = std::env::temp_dir().join(format!(
        "swarm-managed-migration-{}",
        stun_server::security::new_id()
    ));
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    let config = ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".to_string(),
            path: media_root,
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    };

    let legacy_run = ServerCore::start(config.clone()).await.unwrap();
    let legacy_code = browser.create_code(&legacy_swarm_id).await;
    legacy_run
        .register_with_stun(&stun_base, &legacy_code, "Existing Server")
        .await
        .unwrap();
    assert_eq!(
        legacy_run.stun_link().await.unwrap().swarms[0].id,
        legacy_swarm_id
    );

    let mut migrated_config = config;
    migrated_config.managed_rendezvous_url = Some(stun_base.clone());
    let migrated_run = ServerCore::start(migrated_config).await.unwrap();
    let managed_link = migrated_run.stun_link().await.unwrap();
    assert_ne!(managed_link.swarms[0].id, legacy_swarm_id);

    let tv_api = StunClient::new(stun_base);
    let activation = tv_api
        .create_activation(
            DeviceRegistration {
                name: "Family Room TV".into(),
                device_type: DeviceType::Client,
                machine_id: "migration-tv".into(),
                cert_fingerprint: "44".repeat(32),
                platform: "android-tv".into(),
                app_version: "test".into(),
                metadata: Default::default(),
            },
            None,
        )
        .await
        .unwrap();
    let preview = migrated_run
        .lookup_activation(&activation.code)
        .await
        .unwrap();
    assert_eq!(preview.device_name, "Family Room TV");
    let approved = migrated_run
        .approve_activation(&activation.activation_id)
        .await
        .unwrap();
    assert_eq!(approved.status, ActivationStatus::Approved);
    assert_eq!(approved.swarm.unwrap().id, managed_link.swarms[0].id);
}

/// A managed service can keep the same database/ownership while its public
/// hostname or LAN address changes. The owner claim must be accepted at the
/// newly configured endpoint before either persisted base URL is migrated.
#[tokio::test]
async fn managed_swarm_adopts_a_new_endpoint_after_owner_claim_validation() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let alternate_base = stun_base.replacen("127.0.0.1", "localhost", 1);
    assert_ne!(stun_base, alternate_base);

    let base = std::env::temp_dir().join(format!(
        "swarm-managed-endpoint-migration-{}",
        stun_server::security::new_id()
    ));
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    let mut config = ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".to_string(),
            path: media_root,
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: Some(stun_base.clone()),
    };

    let first = ServerCore::start(config.clone()).await.unwrap();
    let original = first.stun_link().await.unwrap();
    assert_eq!(original.base_url, stun_base);

    config.managed_rendezvous_url = Some(alternate_base.clone());
    let migrated = ServerCore::start(config).await.unwrap();
    let migrated_link = migrated.stun_link().await.unwrap();
    assert_eq!(migrated_link.base_url, alternate_base);
    assert_eq!(migrated_link.swarms, original.swarms);
}

/// Media servers never use or trust each other, even when both were added to
/// the same swarm.
#[tokio::test]
async fn servers_in_the_same_swarm_refuse_each_other() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "two-servers@example.com").await;
    let swarm_id = browser.create_swarm("Home").await;

    let one = spawn_media_server("same-swarm-one").await;
    let two = spawn_media_server("same-swarm-two").await;
    for (server, name) in [(&one, "One"), (&two, "Two")] {
        let code = browser.create_code(&swarm_id).await;
        server
            .register_with_stun(&stun_base, &code, name)
            .await
            .unwrap();
    }
    let mut tv = Tv::new("same-swarm-tv");
    tv.join_with_code(&stun_base, &browser.create_code(&swarm_id).await)
        .await;

    for (server, other) in [(&one, &two), (&two, &one)] {
        assert_eq!(server.resync().await.unwrap(), 1, "only the TV is allowed");
        assert!(!server.allowed.contains(&other.identity.fingerprint));
        assert!(
            !can_use_connection(
                server.listen_addr,
                &other.identity,
                &server.identity.fingerprint
            )
            .await,
            "a media server must refuse another media server"
        );
        assert!(tv.can_use(server).await);
        let listed = server.my_devices().await.unwrap().devices;
        assert_eq!(
            listed.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            [tv.identity.fingerprint.as_str()],
            "My Devices lists TVs, never servers"
        );
    }
}

/// One TV, two servers that each approved it. Either can drop it without the
/// other noticing, and dropping it ends what it has open right away.
#[tokio::test]
async fn removing_a_tv_stops_it_on_that_server_alone() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let a = start_media_server("remove-a", Some(stun_base.clone())).await;
    let b = start_media_server("remove-b", Some(stun_base.clone())).await;
    let mut tv = Tv::new("remove-tv");

    // Approval by A says nothing about B.
    tv.get_approved_by(&stun_base, &a).await;
    b.resync().await.unwrap();
    assert!(tv.can_use(&a).await);
    assert!(!tv.can_use(&b).await);
    assert!(b.my_devices().await.unwrap().devices.is_empty());

    tv.get_approved_by(&stun_base, &b).await;
    let to_a = connect(a.listen_addr, &tv.identity, &a.identity.fingerprint)
        .await
        .unwrap();
    let to_b = connect(b.listen_addr, &tv.identity, &b.identity.fingerprint)
        .await
        .unwrap();
    assert!(fetch_thumbprint(&to_a).await);
    assert!(fetch_thumbprint(&to_b).await);

    let listed = a.my_devices().await.unwrap();
    assert!(listed.service_reachable);
    assert_eq!(listed.devices.len(), 1);
    assert_eq!(listed.devices[0].name, "remove-tv");
    assert_eq!(listed.devices[0].approvals, [Approval::Swarm]);

    a.remove_my_device(&listed.devices[0].id).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), to_a.closed())
        .await
        .expect("the removed TV's open connection must be closed");
    assert!(a.my_devices().await.unwrap().devices.is_empty());
    assert!(!tv.can_use(&a).await);
    // It stays out after the next sync, and B never noticed.
    a.resync().await.unwrap();
    assert!(!tv.can_use(&a).await);
    b.resync().await.unwrap();
    assert!(fetch_thumbprint(&to_b).await, "B's open connection lives on");
    assert!(tv.can_use(&b).await);
    assert_eq!(b.my_devices().await.unwrap().devices.len(), 1);

    // A can approve it again.
    tv.get_approved_by(&stun_base, &a).await;
    assert!(tv.can_use(&a).await);
}

/// A Roku has no certificate. It registers the SHA-256 of a random secret as
/// its fingerprint and sends the secret, which works while a server approves it.
/// The roster tells it where at home that server answers.
#[tokio::test]
async fn a_roku_approved_on_the_website_uses_the_home_http_port_with_its_secret() {
    use sha2::{Digest, Sha256};
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let reflector = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let reflector_port = reflector.local_addr().unwrap().port();
    tokio::spawn(stun_server::reflector::serve(reflector));
    let (stun_base, db) = spawn_stun_server_with_db_and_reflector(reflector_port).await;
    let probe = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let roku_port = probe.local_addr().unwrap().port();
    drop(probe);
    let policy = RouterPortPolicy {
        find_router: Arc::new(|| None),
        // The reflector runs on this machine, so it sees everyone there.
        reachable: |ip| ip.is_loopback(),
        roku_port,
        ..Default::default()
    };
    let config = config_for("roku-code", Some(stun_base.clone()));
    let server = ServerCore::start_with_router(config, false, policy)
        .await
        .unwrap();
    let (owner, server_id) = link_to_account(&stun_base, &db, &server).await;
    let secret = "5".repeat(64);
    let mut roku = Tv::new("roku-code-tv");
    roku.identity.fingerprint = hex::encode(Sha256::digest(secret.as_bytes()));

    let http = reqwest::Client::new();
    let thumbprint = format!("http://{}/catalog/thumbprint", server.http_media_addr);
    let status = |token: String| {
        let request = http.get(&thumbprint).bearer_auth(token);
        async move { request.send().await.unwrap().status().as_u16() }
    };
    assert_eq!(status(secret.clone()).await, 401, "not approved yet");

    let shown = StunClient::new(stun_base.clone())
        .create_activation(roku.registration(), None)
        .await
        .unwrap();
    let device = owner.approve_on_website(&server_id, &shown.code).await;
    roku.token = Some(shown.access_token);
    eventually("the Roku gets in", async || status(secret.clone()).await == 200).await;
    for wrong in ["6".repeat(64), "5".repeat(63), roku.identity.fingerprint.clone()] {
        assert_eq!(status(wrong).await, 401);
    }

    let stun = StunClient::new(stun_base.clone());
    let link = server.stun_link().await.unwrap();
    let roster = stun
        .swarm_devices(roku.token.as_deref().unwrap(), &link.swarms[0].id)
        .await
        .unwrap();
    let listed = roster
        .devices
        .iter()
        .find(|device| device.cert_fingerprint == server.identity.fingerprint)
        .unwrap();
    assert_eq!(
        listed.metadata.get("http_media_port"),
        Some(&server.http_media_addr.port().to_string())
    );

    let approved = server.my_devices().await.unwrap();
    assert_eq!(approved.devices[0].name, "roku-code-tv");
    assert!(approved.devices[0].online);
    assert!(!approved.devices[0].streaming);
    owner.remove_on_website(&server_id, &device).await;
    server.resync().await.unwrap();
    assert_eq!(status(secret).await, 401, "removed");

    // A Roku paired at home hands over the code the service gave it, is
    // approved without the owner, and trades its old token for the new secret.
    let pair = |path: &str, token: &str, body: serde_json::Value| {
        let request = http
            .post(format!("http://{}{path}", server.http_media_addr))
            .bearer_auth(token)
            .json(&body);
        async move { request.send().await.unwrap() }
    };
    let pair_at_home = || async {
        let begun = pair("/pair/begin", "", serde_json::json!({ "name": "Den Roku" })).await;
        let begun: serde_json::Value = begun.json().await.unwrap();
        let code = begun["code"].as_str().unwrap();
        server.approve_http_media_pairing(code).await.unwrap().1
    };
    let sha256 = |text: &str| hex::encode(Sha256::digest(text.as_bytes()));
    // The Roku that `secret` belongs to gets a code, which `token` hands over.
    let hand_over = |platform: &str, secret: &str, token: &str| {
        let mut registration = roku.registration();
        registration.name = "Not the name the owner knows".into();
        registration.machine_id = format!("machine-{secret}");
        registration.cert_fingerprint = sha256(secret);
        registration.platform = platform.into();
        let (stun, pair, token) = (&stun, &pair, token.to_string());
        async move {
            let activation = stun.create_activation(registration, None).await.unwrap();
            let code = serde_json::json!({ "code": activation.code });
            let handed = pair("/pair/service", &token, code).await;
            (handed.status().as_u16(), activation)
        }
    };
    let home_token = pair_at_home().await;
    let (first, second) = ("7".repeat(64), "8".repeat(64));
    assert_eq!(
        hand_over("roku", &first, &home_token).await.0,
        409,
        "can't work away yet"
    );
    server.set_roku_port(RouterPortSettings {
        automatic: false,
        manual_port: Some(roku_port),
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while server.roku_access() != RokuAccess::Working {
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            server.roku_access()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for (platform, token, expected) in [
        ("android-tv", &home_token, 403),
        ("roku", &first, 401),
        ("roku", &home_token, 204),
    ] {
        assert_eq!(
            hand_over(platform, &first, token).await.0,
            expected,
            "{platform}"
        );
        let approved = status(first.clone()).await == 200;
        assert_eq!(approved, expected == 204, "{platform}");
    }

    // Before it sends either secret, it makes sure that this is its server.
    let nonce = "9".repeat(64);
    for (case, secret, known) in [
        ("home token", &home_token, true),
        ("secret", &first, true),
        ("a stranger's", &second, false),
    ] {
        let proof = |who: &str| sha256(&format!("{who}/1:{nonce}:{}", sha256(secret)));
        let question = serde_json::json!({ "nonce": nonce, "device": proof("swarm-device") });
        let answer = pair("/pair/prove", "", question).await;
        assert_eq!(answer.status(), if known { 200 } else { 401 }, "{case}");
        if known {
            let answer: serde_json::Value = answer.json().await.unwrap();
            assert_eq!(answer["proof"], proof("swarm-server"), "{case}");
        }
    }

    // The token is good for one device at a time, which the owner is told about.
    assert_eq!(hand_over("roku", &second, &home_token).await.0, 204);
    assert_eq!(status(first).await, 401, "replaced");
    assert_eq!(status(second.clone()).await, 200);
    let notices = server.library.list_server_notifications().await.unwrap();
    assert_eq!(notices.len(), 2);
    assert!(notices
        .iter()
        .all(|notice| notice.message.contains("Den Roku")));

    let names = || async {
        let devices = server.my_devices().await.unwrap().devices;
        devices
            .into_iter()
            .map(|device| device.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names().await, ["Den Roku", "Den Roku"]);
    let retired = pair("/pair/retire", &home_token, serde_json::json!({})).await;
    assert_eq!(retired.status(), 204);
    assert_eq!(status(home_token.clone()).await, 401, "retired");
    assert_eq!(hand_over("roku", &"a".repeat(64), &home_token).await.0, 401);
    assert_eq!(status(second.clone()).await, 200);
    assert_eq!(names().await, ["Den Roku"]);

    // Wherever the owner removes it, nothing that came from it is left.
    for case in ["retired", "for home", "for away", "by the service"] {
        let (home_token, secret, activation) = if case == "retired" {
            (home_token.clone(), second.clone(), None)
        } else {
            let (home_token, secret) = (pair_at_home().await, sha256(case));
            let (handed, activation) = hand_over("roku", &secret, &home_token).await;
            assert_eq!(handed, 204, "{case}");
            assert_eq!(status(home_token.clone()).await, 200, "{case}");
            (home_token, secret, Some(activation))
        };
        assert_eq!(status(secret.clone()).await, 200, "{case}");
        if let ("by the service", Some(activation)) = (case, activation) {
            let token = &activation.access_token;
            let polled = stun.activation_status(&activation.activation_id, &activation.poll_token);
            let device_id = polled.await.unwrap().device_id.unwrap();
            stun.leave_swarm(token, &link.swarms[0].id, &device_id)
                .await
                .unwrap();
            server.resync().await.unwrap();
        } else {
            let devices = server.my_devices().await.unwrap().devices;
            let for_home = |id: &str| id.strip_prefix("http:") == Some(&sha256(&home_token));
            let entry = devices
                .iter()
                .find(|entry| for_home(&entry.id) == (case == "for home"));
            server.remove_my_device(&entry.unwrap().id).await.unwrap();
        }
        assert_eq!(names().await, [""; 0], "{case}");
        server.resync().await.unwrap();
        for secret in [home_token, secret] {
            assert_eq!(status(secret).await, 401, "{case}");
        }
    }
}

/// A code the server itself gave out, because the device could not reach the
/// service. The service knows nothing about it and has to ask.
#[tokio::test]
async fn a_home_servers_codes_are_approved_on_the_website() {
    use swarm_core::signal::{SignalMessage, WebsiteOperation};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let (stun_base, db) = spawn_stun_server_with_db().await;
    let server = start_media_server("home-code", Some(stun_base.clone())).await;
    let (owner, server_id) = link_to_account(&stun_base, &db, &server).await;

    let ask_at_home = async |request: serde_json::Value| -> serde_json::Value {
        let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", server.pairing_port())).await.unwrap();
        socket.write_all(format!("{request}\n").as_bytes()).await.unwrap();
        let mut line = String::new();
        BufReader::new(socket).read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let begin = async |tv: &Tv| {
        ask_at_home(serde_json::json!({
            "action": "begin", "name": tv.name, "fingerprint": tv.identity.fingerprint,
        }))
        .await
    };
    let poll = async |begun: &serde_json::Value| {
        let answer = ask_at_home(serde_json::json!({
            "action": "poll", "activation_id": begun["activation_id"], "poll_token": begun["poll_token"],
        }))
        .await;
        answer["status"].as_str().unwrap().to_string()
    };
    let tv = Tv::new("home-code-tv");
    let begun = begin(&tv).await;
    let code = begun["code"].as_str().unwrap();

    // A device this server already trusts cannot have the question relayed.
    let mut insider = Tv::new("home-code-insider");
    insider.get_approved_by(&stun_base, &server).await;
    let (signaling, _inbox) = swarm_stun_client::signaling::SignalingClient::connect(
        &stun_base,
        insider.token.as_deref().unwrap(),
        insider.device_id.as_deref().unwrap(),
        None,
    )
    .await
    .unwrap();
    signaling
        .send(SignalMessage::WebsiteReady { server_id: server_id.clone() })
        .unwrap();
    signaling
        .send(SignalMessage::WebsiteRequest {
            request_id: "x".into(),
            server_id: server_id.clone(),
            operation: WebsiteOperation::Approve {
                activation_id: begun["activation_id"].as_str().unwrap().into(),
            },
        })
        .unwrap();
    assert_eq!(owner.look_up(code).await.0, 200, "the server still answers, not the insider");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(poll(&begun).await, "pending", "neither a lookup nor a device approves it");

    let device = owner.approve_on_website(&server_id, code).await;
    assert_eq!(poll(&begun).await, "approved");
    assert!(tv.can_use(&server).await);
    assert_eq!(owner.look_up(code).await.0, 404, "a code works once");

    // The Roku kind: no certificate, and a token only the Roku ever gets.
    let http = reqwest::Client::new();
    let home = format!("http://{}", server.http_media_addr);
    let pair = async |step: &str, body: serde_json::Value| -> serde_json::Value {
        http.post(format!("{home}/pair/{step}")).json(&body).send().await.unwrap().json().await.unwrap()
    };
    let begun = pair("begin", serde_json::json!({ "name": "Attic Roku" })).await;
    let roku = owner.approve_on_website(&server_id, begun["code"].as_str().unwrap()).await;
    let paired = pair("poll", serde_json::json!({
        "activation_id": begun["activation_id"], "poll_token": begun["poll_token"],
    }))
    .await;
    assert_eq!(paired["status"], "approved");
    let token = paired["token"].as_str().unwrap();
    let browse = async || {
        http.get(format!("{home}/catalog/thumbprint")).bearer_auth(token).send().await.unwrap().status().as_u16()
    };
    assert_eq!(browse().await, 200);

    // Both are ordinary devices, here and on the website.
    let mine = server.my_devices().await.unwrap().devices;
    for name in ["home-code-tv", "Attic Roku"] {
        assert!(mine.iter().any(|device| device.name == name), "{name}");
    }
    let listed = owner.website_devices(&server_id).await;
    assert!(listed.contains(&device) && listed.contains(&roku), "{listed:?}");

    // Off means off, whatever the service says, and takes nobody's access away.
    server.set_website_approval(false).await.unwrap();
    sqlx::query("UPDATE media_servers SET website_approval = TRUE").execute(&db).await.unwrap();
    let late = begin(&Tv::new("home-code-late")).await;
    let (status, refused) = owner.look_up(late["code"].as_str().unwrap()).await;
    assert_eq!(status, 404);
    assert!(refused["message"].as_str().unwrap().contains("turned off"), "{refused}");
    assert!(tv.can_use(&server).await);

    owner.remove_on_website(&server_id, &device).await;
    owner.remove_on_website(&server_id, &roku).await;
    assert!(!tv.can_use(&server).await);
    assert_eq!(browse().await, 401);

    // A change the service did not save is an error and changes nothing.
    sqlx::query("UPDATE media_servers SET credential_hash = repeat('0', 64)").execute(&db).await.unwrap();
    assert!(server.set_website_approval(true).await.is_err());
    assert_eq!(server.website_approval(), Some(false));

    server.stop_serving();
    eventually("the website says the server is offline", async || {
        let (_, answer) = owner.look_up("12345678").await;
        answer["message"].as_str().unwrap().contains("is offline")
    })
    .await;
}

/// A server self-reports where it can be dialed (`peer_addr` metadata) —
/// otherwise a client's swarm roster tells it *that* a server exists but
/// never *where*, which is the whole point of the roster for a client
/// trying to connect. Covers both the immediate value submitted at
/// registration and the ongoing refresh on resync.
#[tokio::test]
async fn server_self_reports_a_dialable_peer_addr() {
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "peer-addr@example.com").await;
    let swarm_id = browser.create_swarm("Home").await;

    let server = spawn_media_server("addr-report").await;
    let code = browser.create_code(&swarm_id).await;
    server
        .register_with_stun(&stun_base, &code, "Server")
        .await
        .unwrap();

    let roster: swarm_core::rest::SwarmDevicesResponse = browser
        .request(
            reqwest::Method::GET,
            &format!("/api/v1/swarms/{swarm_id}/devices"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let device = roster
        .devices
        .iter()
        .find(|d| d.cert_fingerprint == server.identity.fingerprint)
        .unwrap();
    let reported: std::net::SocketAddr = device
        .metadata
        .get("peer_addr")
        .expect("peer_addr metadata missing")
        .parse()
        .unwrap();
    assert_eq!(reported.port(), server.listen_addr.port());

    // Ongoing refresh: resync must re-submit (not just the one-time value
    // from registration) — prove the mechanism actually runs on that path.
    server.resync().await.unwrap();
    let roster_after: swarm_core::rest::SwarmDevicesResponse = browser
        .request(
            reqwest::Method::GET,
            &format!("/api/v1/swarms/{swarm_id}/devices"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let device_after = roster_after
        .devices
        .iter()
        .find(|d| d.cert_fingerprint == server.identity.fingerprint)
        .unwrap();
    assert_eq!(
        device_after.metadata.get("peer_addr"),
        Some(&reported.to_string())
    );
}

/// The public demo's HTTPS backend (Roku). The TV's bearer secret is accepted
/// only while its SHA-256 is a client on the synced roster, only the browse and
/// play routes exist, and the roster says where the front end is. A film still
/// being sent when the membership ends is cut off.
#[tokio::test]
async fn demo_https_backend_admits_only_roster_members_to_browse_and_play() {
    use sha2::{Digest, Sha256};
    let _test_guard = INTEGRATION_TEST_LOCK.lock().await;
    let stun_base = spawn_stun_server().await;
    let browser = Browser::login_fresh_account(&stun_base, "demo-https@example.com").await;
    let swarm_id = browser.create_swarm("Demo").await;

    let normal = spawn_media_server("demo-https-normal").await;
    let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
    assert!(
        normal.start_demo_https_backend(loopback, "https://demo.example").await.is_err(),
        "a normal server never opens the demo backend"
    );

    let server = start_media_server_with("demo-https", None, true).await;
    // The HTTPS front end needs TCP on the peer port, which LAN activation
    // otherwise shares.
    std::net::TcpListener::bind(("0.0.0.0", server.listen_addr.port()))
        .expect("a demo server leaves TCP on its peer port free");
    for (bind, url) in [("0.0.0.0:0", "https://demo.example"), ("127.0.0.1:0", "http://demo.example")] {
        assert!(server.start_demo_https_backend(bind.parse().unwrap(), url).await.is_err());
    }
    let backend = server
        .start_demo_https_backend(loopback, "https://demo.example/")
        .await
        .unwrap();
    let code = browser.create_code(&swarm_id).await;
    server
        .register_with_stun(&stun_base, &code, "Demo Server")
        .await
        .unwrap();

    let secret = "5".repeat(64);
    let mut roku = Tv::new("demo-roku");
    roku.identity.fingerprint = hex::encode(Sha256::digest(secret.as_bytes()));
    roku.join_with_code(&stun_base, &browser.create_code(&swarm_id).await)
        .await;
    server.resync().await.unwrap();

    let http = reqwest::Client::new();
    let base = format!("http://{backend}");
    let thumbprint = format!("{base}/catalog/thumbprint");
    let status = |request: reqwest::RequestBuilder| async move { request.send().await.unwrap().status().as_u16() };

    assert_eq!(status(http.get(&thumbprint).bearer_auth(&secret)).await, 200);
    assert_eq!(status(http.get(&thumbprint)).await, 401, "no token");
    for wrong in ["6".repeat(64), "A".repeat(64), "5".repeat(63), roku.identity.fingerprint.clone()] {
        assert_eq!(status(http.get(&thumbprint).bearer_auth(&wrong)).await, 401);
    }
    // Not merely refused: these do not exist here, so a proxy on the same
    // machine cannot make internet callers look local to them.
    for path in ["/pair/begin", "/pair/poll", "/errors/1/resolve", "/errors/report", "/likes/toggle"] {
        let request = http
            .post(format!("{base}{path}"))
            .bearer_auth(&secret)
            .json(&serde_json::json!({ "name": "stranger" }));
        assert_eq!(status(request).await, 404, "{path}");
    }
    assert_eq!(status(http.get(format!("{base}/health")).bearer_auth(&secret)).await, 404);
    // The LAN surface is unchanged and does not take demo secrets.
    let lan = format!("http://{}/catalog/thumbprint", server.http_media_addr);
    assert_eq!(status(http.get(&lan).bearer_auth(&secret)).await, 401);

    let roster: swarm_core::rest::SwarmDevicesResponse = browser
        .request(reqwest::Method::GET, &format!("/api/v1/swarms/{swarm_id}/devices"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let published = roster
        .devices
        .iter()
        .find(|d| d.cert_fingerprint == server.identity.fingerprint)
        .and_then(|d| d.metadata.get("http_url"));
    assert_eq!(published.map(String::as_str), Some("https://demo.example"));

    // Far too long to finish at the remote upload limit.
    let film = server.media_roots.roots()[0].path.join("movies/film.mp4");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    std::fs::File::create(&film).unwrap().set_len(256 * 1024 * 1024).unwrap();
    server.rescan(None).await.unwrap();
    let key = server.library.list().await.unwrap().remove(0).entry_key;
    let mut download = http
        .get(format!("{base}/media/{key}"))
        .bearer_auth(&secret)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), 200);
    download.chunk().await.unwrap().expect("a first chunk");

    browser.revoke_device(roku.device_id.as_deref().unwrap()).await;
    server.resync().await.unwrap();
    assert_eq!(status(http.get(&thumbprint).bearer_auth(&secret)).await, 401, "membership ended");
    let cut_off = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Ok(Some(_)) = download.chunk().await {}
    });
    assert!(cut_off.await.is_ok(), "the film kept streaming after the membership ended");
}

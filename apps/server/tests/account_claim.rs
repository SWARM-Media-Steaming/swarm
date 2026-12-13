//! A media server attaches its managed swarm to the account the desktop app
//! is signed in with, as soon as it has both the SWARM link and the account
//! token, whichever arrives last (issue #595).
//!
//! The incident: the link came up and ran its first roster sync before the
//! app handed over the sign-in token, so that sync had nothing to claim with.
//! Nothing tried again until the next periodic sync, 30 seconds later, and the
//! app stopped before then; the account dashboard showed no server and no
//! swarm. Every wait below is well under that 30-second sync, so a pass proves
//! the claim did not wait for it.

use sha2::Digest;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::Config as StunConfig;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router;
use stun_server::security::BruteForceBlocker;
use stun_server::state::AppState;
use swarm_media::roots::MediaRoot;
use swarm_server::link::SwarmLinkState;
use swarm_server::{AccountToken, ServerConfig, ServerCore, TokenStoreMode};

// Full-process fixtures (mDNS, QUIC, HTTP, SQLite) that compete when run
// concurrently, and process-wide timing variables; same reason as
// `link_supervision.rs`.
static INTEGRATION_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Well under the 30-second periodic roster sync the claim used to wait for.
const CLAIM_DEADLINE: Duration = Duration::from_secs(10);

fn fast_timing() {
    std::env::set_var("SWARM_LINK_RETRY_INITIAL_MS", "100");
    std::env::set_var("SWARM_LINK_RETRY_MAX_MS", "200");
    std::env::set_var("SWARM_LINK_CHECK_MS", "100");
    std::env::set_var("SWARM_LINK_ATTEMPT_TIMEOUT_MS", "3000");
    std::env::set_var("SWARM_LINK_STARTUP_WAIT_MS", "1500");
    std::env::set_var("SWARM_LINK_DORMANT_AFTER_MS", "3600000");
    std::env::set_var("SWARM_LINK_DORMANT_RETRY_MS", "600000");
}

async fn spawn_service() -> String {
    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, _scratch) =
        stun_server::db::connect_scratch_db(&admin_url, "swarm-account-claim-stun")
            .await
            .unwrap();
    let config = StunConfig {
        database_url: "scratch".into(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        reflector_ports: vec![443, 3478],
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
            Duration::from_secs(3600),
        ),
        managed_swarm_allocations: stun_server::security::AllocationLimiter::new(
            5,
            Duration::from_secs(3600),
        ),
        desktop_auth_allocations: stun_server::security::AllocationLimiter::new(
            30,
            Duration::from_secs(3600),
        ),
        mailer: Mailer::from_config(None),
        http: reqwest::Client::new(),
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

fn test_config(name: &str, managed_url: Option<String>) -> ServerConfig {
    let base = std::env::temp_dir().join(format!(
        "swarm-account-claim-{name}-{}",
        stun_server::security::new_id()
    ));
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    std::fs::create_dir_all(base.join("data")).unwrap();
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
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: managed_url,
    }
}

/// A person signed in to the account site in a browser.
struct Account {
    http: reqwest::Client,
    base: String,
    cookie: String,
    csrf: String,
}

impl Account {
    async fn sign_up(base: &str, email: &str) -> Self {
        let http = reqwest::Client::new();
        let password = "correct horse battery";
        let credentials = serde_json::json!({"email": email, "password": password});
        http.post(format!("{base}/api/v1/auth/register"))
            .json(&credentials)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let response = http
            .post(format!("{base}/api/v1/auth/login"))
            .json(&credentials)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let (mut session, mut csrf) = (String::new(), String::new());
        for value in response.headers().get_all(reqwest::header::SET_COOKIE) {
            let raw = value.to_str().unwrap();
            let pair = raw.split(';').next().unwrap();
            let (name, val) = pair.split_once('=').unwrap();
            match name {
                "swarm_session" => session = val.to_string(),
                "swarm_csrf" => csrf = val.to_string(),
                _ => {}
            }
        }
        Self {
            http,
            base: base.to_string(),
            cookie: format!("swarm_session={session}; swarm_csrf={csrf}"),
            csrf,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .header("cookie", &self.cookie)
            .header("x-swarm-csrf", &self.csrf)
    }

    /// The desktop app's browser sign-in, approved by this person: returns
    /// the token the app hands to the server core.
    async fn desktop_sign_in(&self) -> AccountToken {
        let verifier = "v".repeat(64);
        let challenge = base64url(&sha2::Sha256::digest(verifier.as_bytes()));
        let started: serde_json::Value = self
            .http
            .post(format!("{}/api/v1/desktop-auth/start", self.base))
            .json(&serde_json::json!({
                "device_name": "Den PC", "machine_id": "den", "platform": "macos",
                "app_version": "test", "code_challenge": challenge,
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let flow_id = started["flow_id"].as_str().unwrap();
        self.request(
            reqwest::Method::POST,
            &format!("/api/v1/desktop-auth/{flow_id}/approve"),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
        let approved: serde_json::Value = self
            .http
            .post(format!("{}/api/v1/desktop-auth/token", self.base))
            .json(&serde_json::json!({"flow_id": flow_id, "code_verifier": verifier}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(approved["status"], "approved", "{approved}");
        AccountToken {
            token: approved["token"].as_str().unwrap().to_string(),
            service_url: self.base.clone(),
        }
    }

    /// The swarms on this person's account dashboard.
    async fn swarms(&self) -> Vec<serde_json::Value> {
        let body: serde_json::Value = self
            .request(reqwest::Method::GET, "/api/v1/swarms")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        body["swarms"].as_array().cloned().unwrap_or_default()
    }

    /// Waits for the server's managed swarm to show up on the dashboard.
    async fn wait_for_managed_swarm(&self, swarm_id: &str) {
        let started = tokio::time::Instant::now();
        loop {
            let swarms = self.swarms().await;
            if swarms
                .iter()
                .any(|swarm| swarm["id"] == swarm_id && swarm["managed"] == true)
            {
                return;
            }
            assert!(
                started.elapsed() < CLAIM_DEADLINE,
                "the server's swarm was not attached to the account within {CLAIM_DEADLINE:?}; \
                 dashboard shows {swarms:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// The incident's order: the link is up (and its first roster sync found no
/// token) before the app hands over the sign-in. Covers both a launch with a
/// saved sign-in and signing in while the server is already running, since
/// the core sees the same thing in each.
#[tokio::test]
async fn a_token_that_arrives_after_the_link_is_up_attaches_the_swarm_right_away() {
    let _guard = INTEGRATION_TEST_LOCK.lock().await;
    fast_timing();
    let url = spawn_service().await;
    let alice = Account::sign_up(&url, "alice@example.com").await;

    let core = ServerCore::start(test_config("after-link", Some(url.clone())))
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while core.swarm_link_status().state != SwarmLinkState::Connected {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the link never came up"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let swarm_id = core.stun_link().await.unwrap().swarms[0].id.clone();
    assert!(
        alice.swarms().await.is_empty(),
        "nothing is attached before sign-in"
    );

    core.set_account_token(Some(alice.desktop_sign_in().await));
    alice.wait_for_managed_swarm(&swarm_id).await;
}

/// The other order: the token is already there when the link comes up, so
/// the link's own first sync attaches the swarm.
#[tokio::test]
async fn a_token_that_arrives_before_the_link_attaches_the_swarm_once_it_connects() {
    let _guard = INTEGRATION_TEST_LOCK.lock().await;
    fast_timing();
    let url = spawn_service().await;
    let alice = Account::sign_up(&url, "alice@example.com").await;

    let core = ServerCore::start(test_config("before-link", None))
        .await
        .unwrap();
    assert!(core.stun_link().await.is_none());
    core.set_account_token(Some(alice.desktop_sign_in().await));

    let swarm = Arc::clone(&core)
        .provision_managed_swarm(&url, "Den PC")
        .await
        .unwrap();
    alice.wait_for_managed_swarm(&swarm.id).await;
}

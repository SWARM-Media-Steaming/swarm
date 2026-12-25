//! Proves `ServerCore` actually uses `punch_connect` on its own, not just
//! that the pieces compile together: a real `ServerCore`, registered
//! against a real STUN server exactly like `swarm-serverd` would be,
//! automatically answers an incoming `Offer` from a swarm-mate — no test
//! code calls `respond_to_punch_offer` directly here, that's
//! `punch_connect.rs`'s job. This is the thing only `establish_signaling` +
//! `spawn_punch_dispatch_loop` together can show: that registering with a
//! STUN server really does leave a running server ready to accept a
//! hole-punched connection with no further action.
//!
//! The same goes for a port that is open on the home router: the server puts it
//! in its answer by itself, and accepts a device that dials it directly.

#[path = "../../../crates/swarm-p2p/tests/support/fake_router.rs"]
mod fake_router;

use fake_router::FakeRouter;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::Config as StunConfig;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router;
use stun_server::security::BruteForceBlocker;
use stun_server::state::AppState;
use swarm_core::peer::{CatalogThumbprint, PeerRequest};
use swarm_core::rest::{DeviceRegistration, DeviceType};
use swarm_core::signal::{Candidate, CandidateKind, SignalMessage, SignalPayload};
use swarm_media::roots::MediaRoot;
use swarm_p2p::endpoint::{read_body, send_request};
use swarm_p2p::identity::{ensure_identity, DeviceIdentity};
use swarm_server::punch_connect::initiate_punch_connection;
use swarm_server::router_port::{RouterPortPolicy, RouterPortSettings, RouterPortState};
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};
use swarm_stun_client::{SignalingClient, StunClient};
use tokio::sync::mpsc;

async fn spawn_stun_server_with_reflector() -> (String, SocketAddr) {
    let probe = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let reflector_port = probe.local_addr().unwrap().port();
    drop(probe);
    tokio::spawn(stun_server::reflector::run(reflector_port));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, _scratch) = stun_server::db::connect_scratch_db(&admin_url, "swarm-punch-core-stun")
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
    (
        format!("http://{addr}"),
        format!("127.0.0.1:{reflector_port}").parse().unwrap(),
    )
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
}

async fn spawn_media_server(tag: &str, demo_mode: bool, router: &FakeRouter) -> Arc<ServerCore> {
    let base = std::env::temp_dir().join(format!("swarm-punch-core-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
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
    let found = router.router();
    let policy = RouterPortPolicy {
        find_router: Arc::new(move || Some(found.clone())),
        // The reflector runs on this machine, so it sees everyone there.
        reachable: |ip| ip.is_loopback(),
        ..Default::default()
    };
    ServerCore::start_with_router(config, demo_mode, policy)
        .await
        .unwrap()
}

/// A server and a client in one swarm, both with a live signaling session.
struct Linked {
    server: Arc<ServerCore>,
    server_device_id: String,
    router: FakeRouter,
    reflector_addr: SocketAddr,
    client: DeviceIdentity,
    signaling: SignalingClient,
    signals: mpsc::UnboundedReceiver<SignalMessage>,
}

impl Linked {
    async fn new(tag: &str, demo_mode: bool) -> Self {
        let (stun_base, reflector_addr) = spawn_stun_server_with_reflector().await;
        let browser = Browser::login_fresh_account(&stun_base, "punch-core@example.com").await;
        let swarm_id = browser.create_swarm("Home").await;

        let router = FakeRouter::start(Ipv4Addr::LOCALHOST, &["pcp"]).await;
        let server = spawn_media_server(tag, demo_mode, &router).await;
        let server_code = browser.create_code(&swarm_id).await;
        server
            .register_with_stun(&stun_base, &server_code, "Server")
            .await
            .unwrap();
        let server_device_id = server.stun_link().await.unwrap().device_id;

        // A plain client identity — not a ServerCore, just what a TV is: an
        // identity, a REST registration, and a signaling session.
        let base = std::env::temp_dir().join(format!(
            "swarm-punch-core-client-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let client = ensure_identity(&base.join("client-id")).unwrap();
        let client_code = browser.create_code(&swarm_id).await;
        let client_registration = DeviceRegistration {
            name: "Bedroom TV".into(),
            device_type: DeviceType::Client,
            machine_id: "machine-client".into(),
            cert_fingerprint: client.fingerprint.clone(),
            platform: "test".into(),
            app_version: "0.1.0".into(),
            metadata: Default::default(),
        };
        let client_reg = StunClient::new(&stun_base)
            .register_device(&client_code, client_registration)
            .await
            .unwrap();

        // The server's roster sync is on a 30s timer; force it so the freshly
        // joined client is in AllowedPeers before the first connection.
        server.resync().await.unwrap();

        let (signaling, signals) = SignalingClient::connect(
            &stun_base,
            &client_reg.access_token,
            &client_reg.device_id,
            None,
        )
        .await
        .unwrap();
        Self {
            server,
            server_device_id,
            router,
            reflector_addr,
            client,
            signaling,
            signals,
        }
    }

    /// What a TV does. No test calls `respond_to_punch_offer`: the server is
    /// expected to answer entirely on its own.
    async fn connect(&mut self) -> quinn::Connection {
        initiate_punch_connection(
            &self.signaling,
            &mut self.signals,
            self.reflector_addr,
            &self.server_device_id,
            &self.client,
            &self.server.identity.fingerprint,
        )
        .await
        .unwrap()
    }

    /// Asks to connect from a network where no punched packet can arrive, and
    /// returns the port the server says is open on its router.
    async fn offer_from_a_closed_network(&mut self) -> Option<SocketAddr> {
        let offer = SignalPayload::Offer {
            punch_id: "closed-network".into(),
            candidates: vec![Candidate {
                kind: CandidateKind::Lan,
                ip: "127.0.0.1".into(),
                port: 9, // nobody there
            }],
            cert_fingerprint: self.client.fingerprint.clone(),
        };
        self.signaling
            .send_signal(&self.server_device_id, offer)
            .unwrap();
        loop {
            let SignalMessage::Signal { payload, .. } = self.signals.recv().await.unwrap() else {
                continue;
            };
            let SignalPayload::Answer { candidates, .. } = payload else {
                continue;
            };
            return candidates
                .iter()
                .find(|candidate| candidate.kind == CandidateKind::Forwarded)
                .map(|candidate| {
                    format!("{}:{}", candidate.ip, candidate.port)
                        .parse()
                        .unwrap()
                });
        }
    }

    async fn notifications(&self) -> Vec<String> {
        let notifications = self.server.library.list_server_notifications().await;
        let notifications = notifications.unwrap().into_iter();
        notifications
            .map(|notification| notification.message)
            .collect()
    }
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(10), wait).await;
    waited.unwrap_or_else(|_| panic!("never happened: {what}"));
}

/// Proves `MediaService` answers on this connection, not just that the
/// handshake finished.
async fn assert_serves(connection: &quinn::Connection) {
    let request = PeerRequest {
        path: "/catalog/thumbprint".into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    };
    let (header, mut recv) = send_request(connection, &request).await.unwrap();
    assert_eq!(header.status, 200);
    let body = read_body(&header, &mut recv).await.unwrap();
    let thumbprint: CatalogThumbprint = serde_json::from_slice(&body).unwrap();
    assert_eq!(thumbprint.entry_count, 0); // empty media root
}

/// Returns once the server has begun a handshake that nobody will finish.
async fn start_a_handshake(server: SocketAddr, device: &DeviceIdentity, fingerprint: &str) {
    let relay = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dial = swarm_p2p::endpoint::connect(relay.local_addr().unwrap(), device, fingerprint);
    let cut_off = async {
        let mut packet = [0u8; 1500];
        let mut dialer = None;
        loop {
            let (len, from) = relay.recv_from(&mut packet).await.unwrap();
            let to = if from != server {
                dialer = Some(from);
                server
            } else if packet[0] >> 4 == 0b1111 {
                dialer.unwrap() // a Retry: it has to prove its address first
            } else {
                return;
            };
            relay.send_to(&packet[..len], to).await.unwrap();
        }
    };
    tokio::select! {
        _ = dial => panic!("connected without an answer"),
        _ = cut_off => {}
    }
}

#[tokio::test]
async fn registering_with_stun_leaves_the_server_ready_to_accept_a_punched_connection() {
    let mut linked = Linked::new("punch", false).await;
    let connection = linked.connect().await;
    assert_serves(&connection).await;
    connection.close(0u32.into(), b"done");
}

#[tokio::test]
async fn a_device_connects_through_the_router_when_punching_is_impossible() {
    let mut linked = Linked::new("router", false).await;
    linked.server.set_router_port(RouterPortSettings {
        automatic: true,
        manual_port: None,
    });
    eventually("the port was opened", || {
        linked.server.router_port_state() == RouterPortState::Working
    })
    .await;
    let forwarded = linked.offer_from_a_closed_network().await;
    let forwarded = forwarded.expect("the open port is in the answer");
    assert_eq!(linked.router.open_ports(), [forwarded.port()]);

    let server = linked.server.identity.fingerprint.clone();
    let connection = swarm_p2p::endpoint::connect(forwarded, &linked.client, &server)
        .await
        .unwrap();
    assert_serves(&connection).await;

    // More at once than are let in without first proving their address.
    let burst = (0..20).map(|_| async {
        let dial = swarm_p2p::endpoint::connect(forwarded, &linked.client, &server);
        assert_serves(&dial.await.unwrap()).await;
    });
    futures_util::future::join_all(burst).await;

    // As many as can be under way at once, all stuck.
    let stuck = (0..64).map(|_| start_a_handshake(forwarded, &linked.client, &server));
    futures_util::future::join_all(stuck).await;
    let dial = swarm_p2p::endpoint::connect(forwarded, &linked.client, &server);
    let dial = tokio::time::timeout(Duration::from_secs(6), dial).await;
    let late = dial.expect("kept out by stuck handshakes").unwrap();
    assert_serves(&late).await;

    // The same door is shut for a device nobody approved.
    let stranger_dir = tempfile::tempdir().unwrap();
    let stranger = ensure_identity(stranger_dir.path()).unwrap();
    let refused = match swarm_p2p::endpoint::connect(forwarded, &stranger, &server).await {
        // The client side can finish first; the refusal follows at once.
        Ok(connection) => connection.accept_bi().await.is_err(),
        Err(_) => true,
    };
    assert!(refused, "an unapproved certificate was let in");

    // Punching to that network never worked, but the device got in, so there is
    // nothing to tell the user. Long enough for the punch to have given up.
    tokio::time::sleep(Duration::from_secs(8)).await;
    assert_serves(&connection).await;
    assert_eq!(linked.notifications().await, [""; 0]);
}

#[tokio::test]
async fn a_dead_forwarded_port_still_ends_in_a_punched_connection() {
    let mut linked = Linked::new("dead", false).await;
    // Takes packets and never answers, like a forward to the wrong computer.
    let dead = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead_port = dead.local_addr().unwrap().port();
    linked.server.set_router_port(RouterPortSettings {
        automatic: true,
        manual_port: Some(dead_port),
    });
    eventually("the port was published", || {
        linked.server.router_port_state() == RouterPortState::Working
    })
    .await;
    let connection = linked.connect().await;
    assert_serves(&connection).await;
    let mut packet = [0u8; 1500];
    let tried = tokio::time::timeout(Duration::from_secs(1), dead.recv_from(&mut packet)).await;
    assert!(tried.is_ok(), "the forwarded port was never tried");
}

#[tokio::test]
async fn a_blocked_device_is_reported_once_a_day() {
    let mut linked = Linked::new("blocked", false).await;
    for _attempt in 0..2 {
        assert_eq!(linked.offer_from_a_closed_network().await, None);
        // The server punches for four seconds, then allows for a late arrival.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(
            linked.notifications().await,
            ["Bedroom TV couldn't connect from outside your home because its network blocked the connection."]
        );
    }
}

#[tokio::test]
async fn the_demo_server_never_touches_a_router() {
    let mut linked = Linked::new("demo", true).await;
    linked.server.set_router_port(RouterPortSettings {
        automatic: true,
        manual_port: Some(4000),
    });
    assert_eq!(linked.offer_from_a_closed_network().await, None);
    assert_eq!(linked.server.router_port_state(), RouterPortState::Unused);
    assert_eq!(linked.router.state().contacts, 0);
}

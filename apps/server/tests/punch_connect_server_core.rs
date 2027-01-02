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
use swarm_server::roku_https::RokuAccess;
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

fn free_tcp_port() -> u16 {
    let probe = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    probe.local_addr().unwrap().port()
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
        roku_port: free_tcp_port(),
        ..Default::default()
    };
    ServerCore::start_with_router(config, demo_mode, policy)
        .await
        .unwrap()
}

/// A server and a client in one swarm, both with a live signaling session.
struct Linked {
    stun_base: String,
    swarm_id: String,
    browser: Browser,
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
            stun_base,
            swarm_id,
            browser,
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

    /// Registers a device with the service and returns its access token and id.
    async fn join(
        &self,
        name: &str,
        device_type: DeviceType,
        fingerprint: String,
    ) -> (String, String) {
        let code = self.browser.create_code(&self.swarm_id).await;
        let registration = DeviceRegistration {
            name: name.into(),
            device_type,
            machine_id: format!("machine-{name}"),
            cert_fingerprint: fingerprint,
            platform: "roku".into(),
            app_version: "test".into(),
            // Only the service itself may say this.
            metadata: [("roku_url".to_string(), "https://evil.example".to_string())].into(),
        };
        let service = StunClient::new(&self.stun_base);
        let joined = service.register_device(&code, registration).await.unwrap();
        (joined.access_token, joined.device_id)
    }

    /// Where the device list sends a Roku, and the authority to trust there.
    async fn roku_address(&self, token: &str, device_id: &str) -> Option<(String, String)> {
        let roster = StunClient::new(&self.stun_base)
            .swarm_devices(token, &self.swarm_id)
            .await;
        let roster = roster.unwrap();
        let device = roster
            .devices
            .iter()
            .find(|d| d.device_id == device_id)
            .unwrap();
        let url = device.metadata.get("roku_url")?.clone();
        Some((url, device.metadata["roku_ca"].clone()))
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
async fn a_device_is_punched_through_without_a_router_port_or_with_a_dead_one() {
    let mut linked = Linked::new("dead", false).await;
    let connection = linked.connect().await;
    assert_serves(&connection).await;
    connection.close(0u32.into(), b"done");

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
    linked.server.set_roku_port(RouterPortSettings {
        automatic: true,
        manual_port: None,
    });
    assert_eq!(linked.offer_from_a_closed_network().await, None);
    assert_eq!(linked.server.router_port_state(), RouterPortState::Unused);
    assert_eq!(linked.server.roku_access(), RokuAccess::Unused);
    assert_eq!(linked.router.state().contacts, 0);
}

/// A client that trusts one authority, as a Roku does.
fn trusting(ca_pem: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).unwrap())
        .build()
        .unwrap()
}

/// What a server's HTTPS port is to somebody without a secret.
async fn refuse_over_https(
    ca: &swarm_p2p::http_tls::HttpCa,
    device_id: &str,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::rustls;
    let names = vec![
        "127.0.0.1".to_string(),
        swarm_core::rest::roku_certificate_name(device_id),
    ];
    let leaf = swarm_p2p::http_tls::issue_http_leaf(ca, names).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.cert_der], leaf.key_der)
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let refusing = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = tls.accept(stream).await.unwrap();
            let _ = stream.read(&mut [0u8; 1024]).await;
            let refusal = b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n";
            stream.write_all(refusal).await.unwrap();
            let _ = stream.shutdown().await;
        }
    });
    (address, refusing)
}

#[tokio::test]
async fn a_roku_plays_over_https_away_from_home_while_it_is_approved() {
    use sha2::{Digest, Sha256};
    let linked = Linked::new("roku", false).await;
    let server = &linked.server;
    let film = server.media_roots.roots()[0].path.join("movies/film.mp4");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    // Far too long to finish at the remote upload limit.
    let file = std::fs::File::create(&film).unwrap();
    file.set_len(256 * 1024 * 1024).unwrap();
    server.rescan(None).await.unwrap();
    let key = server.library.list().await.unwrap().remove(0).entry_key;

    let secret = "5".repeat(64);
    let fingerprint = hex::encode(Sha256::digest(secret.as_bytes()));
    let (token, roku_id) = linked
        .join("Roku", DeviceType::Client, fingerprint.clone())
        .await;
    server.resync().await.unwrap();
    let address = || linked.roku_address(&token, &linked.server_device_id);
    let access = |wanted| eventually("Roku access", move || server.roku_access() == wanted);
    let port = |automatic, manual_port| {
        server.set_roku_port(RouterPortSettings {
            automatic,
            manual_port,
        });
    };

    port(false, None);
    access(RokuAccess::Off).await;
    assert_eq!(address().await, None);
    assert_eq!(linked.router.state().contacts, 0);

    port(true, None);
    access(RokuAccess::Working).await;
    let (url, ca) = address().await.expect("published once it was checked");
    let asked = linked.router.state().asked.clone();
    assert!(asked.iter().all(
        |asked| asked.protocol == "TCP" && url.ends_with(&format!(":{}", asked.internal_port))
    ));
    assert_eq!(
        linked.roku_address(&token, &roku_id).await,
        None,
        "a device cannot claim one"
    );

    let http = trusting(&ca);
    let status = |method: reqwest::Method, path: &str, bearer: &str| {
        let request = http
            .request(method, format!("{url}{path}"))
            .bearer_auth(bearer);
        async move { request.send().await.unwrap().status().as_u16() }
    };
    use reqwest::Method;
    assert_eq!(status(Method::GET, "/catalog/manifest", &secret).await, 200);
    let other_ca =
        swarm_p2p::http_tls::ensure_http_ca(tempfile::tempdir().unwrap().path()).unwrap();
    for stranger in [reqwest::Client::new(), trusting(&other_ca.cert_pem)] {
        assert!(
            stranger.get(&url).send().await.is_err(),
            "another authority was accepted"
        );
    }
    let (wrong, none) = ("6".repeat(64), String::new());
    for (case, method, path, bearer, expected) in [
        ("no secret", Method::GET, "/catalog/thumbprint", &none, 401),
        (
            "wrong secret",
            Method::GET,
            "/catalog/thumbprint",
            &wrong,
            401,
        ),
        (
            "fingerprint",
            Method::GET,
            "/catalog/thumbprint",
            &fingerprint,
            401,
        ),
        (
            "unknown path, no secret",
            Method::GET,
            "/health",
            &none,
            401,
        ),
        ("health", Method::GET, "/health", &secret, 404),
        ("pairing", Method::POST, "/pair/begin", &secret, 404),
        (
            "handing over a code",
            Method::POST,
            "/pair/service",
            &secret,
            404,
        ),
        (
            "proving itself, which somebody posing as it could pass on",
            Method::POST,
            "/pair/prove",
            &secret,
            404,
        ),
        (
            "error reports",
            Method::POST,
            "/errors/report",
            &secret,
            404,
        ),
        (
            "debug hook",
            Method::POST,
            "/errors/1/resolve",
            &secret,
            404,
        ),
    ] {
        assert_eq!(status(method, path, bearer).await, expected, "{case}");
    }

    // Nobody who only holds on to a connection keeps an approved device out.
    let this_server: SocketAddr = url.strip_prefix("https://").unwrap().parse().unwrap();
    let mut idle = Vec::new();
    for _ in 0..64 {
        idle.push(tokio::net::TcpStream::connect(this_server).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let newcomer = trusting(&ca)
        .get(format!("{url}/catalog/thumbprint"))
        .bearer_auth(&secret)
        .send();
    assert_eq!(newcomer.await.expect("kept out").status(), 200);
    let mut byte = [0u8; 1];
    let oldest = tokio::io::AsyncReadExt::read(&mut idle[0], &mut byte);
    let oldest = tokio::time::timeout(Duration::from_secs(1), oldest).await;
    assert!(!matches!(oldest.expect("still open"), Ok(1)));
    drop(idle);

    // Another server behind the same router can't have this one's address
    // listed as its own. With a certificate of its own it is listed until a
    // check fails, unless strangers could be why it failed.
    let (attic, attic_id) = linked
        .join("Attic", DeviceType::Server, "a".repeat(64))
        .await;
    let service = StunClient::new(&linked.stun_base);
    let publish = |address: SocketAddr, ca: &str, crowded: bool| {
        let SocketAddr::V4(address) = address else {
            panic!("{address}");
        };
        let (service, attic, ca) = (&service, &attic, ca.to_string());
        async move {
            let answer = service.publish_roku_address(attic, Some(address), Some(&ca), crowded);
            answer.await.unwrap()
        }
    };
    for crowded in [false, true] {
        assert!(
            !publish(this_server, &ca, crowded).await,
            "crowded: {crowded}"
        );
    }
    let (attics, closing) = refuse_over_https(&other_ca, &attic_id).await;
    assert!(publish(attics, &other_ca.cert_pem, false).await);
    closing.abort();
    let _ = closing.await;
    for (crowded, listed) in [(true, true), (false, false), (true, false)] {
        let verified = publish(attics, &other_ca.cert_pem, crowded).await;
        assert_eq!(verified, listed, "crowded: {crowded}");
        let address = linked.roku_address(&token, &attic_id).await;
        assert_eq!(address.is_some(), listed, "crowded: {crowded}");
    }

    let play = |http: &reqwest::Client, url: &str| {
        let request = http.get(format!("{url}/media/{key}")).bearer_auth(&secret);
        async move {
            let mut film = request.send().await.unwrap();
            assert_eq!(film.status(), 200);
            film.chunk().await.unwrap().expect("a first chunk");
            film
        }
    };
    let cut_off = |mut film: reqwest::Response| async move {
        let rest = async { while let Ok(Some(_)) = film.chunk().await {} };
        tokio::time::timeout(Duration::from_secs(10), rest)
            .await
            .expect("still streaming");
    };

    // Forwarded by hand to where nobody answers, and then to the right place.
    port(false, Some(free_tcp_port()));
    access(RokuAccess::Unreachable).await;
    assert_eq!(address().await, None, "withdrawn");
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let moved = relay.local_addr().unwrap();
    let inside = url.strip_prefix("https://").unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut outside, _)) = relay.accept().await {
            let inside = inside.clone();
            tokio::spawn(async move {
                let mut inside = tokio::net::TcpStream::connect(inside).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut outside, &mut inside).await;
            });
        }
    });
    port(false, Some(moved.port()));
    access(RokuAccess::Working).await;
    assert_eq!(
        address().await,
        Some((format!("https://{moved}"), ca.clone()))
    );

    // Switching it off ends what is playing and takes everything back.
    let film = play(&http, &format!("https://{moved}")).await;
    port(false, None);
    access(RokuAccess::Off).await;
    cut_off(film).await;
    assert!(http.get(&url).send().await.is_err(), "still listening");
    assert_eq!(address().await, None);
    assert_eq!(linked.router.open_ports(), [0u16; 0]);

    port(true, None);
    access(RokuAccess::Working).await;
    let film = play(&http, &url).await;
    let path = format!("/api/v1/devices/{roku_id}");
    let removed = linked
        .browser
        .request(Method::DELETE, &path)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), 200);
    server.resync().await.unwrap();
    cut_off(film).await;
    assert_eq!(
        status(Method::GET, "/catalog/thumbprint", &secret).await,
        401,
        "removed"
    );

    server.close_router_port().await;
    assert_eq!(linked.router.open_ports(), [0u16; 0], "open after the exit");

    // The service connects to nobody but the server that is asking.
    let (client, _) = linked.join("TV", DeviceType::Client, "b".repeat(64)).await;
    let ca = swarm_p2p::http_tls::ensure_http_ca(tempfile::tempdir().unwrap().path()).unwrap();
    let ca = ca.cert_pem.as_str();
    let target = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = target.local_addr().unwrap().port();
    let (here, neighbor) = (format!("127.0.0.1:{port}"), format!("127.0.0.2:{port}"));
    let two = format!("{ca}{ca}");
    for (case, token, address, ca, expected) in [
        ("another address", &attic, neighbor.as_str(), ca, 400),
        ("somebody on the internet", &attic, "8.8.8.8:443", ca, 400),
        ("home network", &attic, "192.168.0.1:80", ca, 400),
        ("no port", &attic, "127.0.0.1:0", ca, 400),
        ("no certificate", &attic, here.as_str(), "hello", 400),
        ("two certificates", &attic, here.as_str(), two.as_str(), 400),
        ("not a server", &client, here.as_str(), ca, 403),
    ] {
        let answer = service
            .publish_roku_address(token, Some(address.parse().unwrap()), Some(ca), false)
            .await;
        let Err(swarm_stun_client::StunClientError::Api { status, .. }) = answer else {
            panic!("{case}: {answer:?}");
        };
        assert_eq!(status, expected, "{case}");
    }
    let contacted = tokio::time::timeout(Duration::from_millis(200), target.accept()).await;
    assert!(contacted.is_err(), "the service connected anyway");
}

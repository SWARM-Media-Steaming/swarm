//! The library against a real media server, over real QUIC, and through the
//! real SWARM service (which needs Postgres, see `SWARM_TEST_DATABASE_URL`).

mod support;

use futures_util::future::join_all;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_NONE_MATCH, RANGE};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use support::{Account, Answer, Home, Service};
use swarm_core::peer::PeerRequest;
use swarm_core::signal::{Candidate, CandidateKind, ReflectorResponse, SignalMessage};
use swarm_mobile::client::{Client, Identity, ProxyState, Route, Target};
use swarm_mobile::error::ErrorCode;
use swarm_mobile::network::{NetworkCheck, NetworkStatus};
use swarm_mobile::signaling::{SessionConfig, SignalingEvent, SignalingState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

/// A phone with its own identity, allowed in by `home`.
fn phone(home: &Home) -> (Arc<Client>, Identity) {
    let identity = Identity::create().unwrap();
    home.allow(&identity);
    let client = Client::start_with(identity.clone(), || true).unwrap();
    (Arc::new(client), identity)
}

fn on_lan(home: &Home) -> Target {
    Target {
        server_id: "home".into(),
        fingerprint: home.identity.fingerprint.clone(),
        lan_address: Some(home.address.to_string()),
        allow_punch: false,
    }
}

fn session(service: &Service, account: &Account) -> SessionConfig {
    SessionConfig {
        service_url: service.url.clone(),
        token: account.token.clone(),
        device_id: account.device_id.clone(),
        capabilities: None,
    }
}

fn open_signaling(
    client: &Arc<Client>,
    config: SessionConfig,
) -> mpsc::UnboundedReceiver<SignalingEvent> {
    let (sender, events) = mpsc::unbounded_channel();
    let client = Arc::clone(client);
    tokio::spawn(async move {
        client
            .run_signaling(config, |event| drop(sender.send(event)))
            .await;
    });
    events
}

async fn get(url: &str) -> reqwest::Response {
    reqwest::get(url).await.unwrap()
}

#[tokio::test]
async fn a_player_reads_a_server_byte_for_byte() {
    let home = Home::start(3_000_001).await;
    let (client, _) = phone(&home);
    let connected = client.connect(on_lan(&home)).await.unwrap();
    assert_eq!(connected.route, Route::Lan);

    let manifest: PeerRequest = serde_json::from_str(r#"{"path":"/catalog/manifest"}"#).unwrap();
    let (header, asked) = client.request("home", &manifest).await.unwrap();
    assert_eq!(header.status, 200);
    let catalog = get(&client.proxy_url("home", "/catalog/manifest").unwrap()).await;
    assert_eq!(catalog.bytes().await.unwrap(), asked);
    assert!(String::from_utf8(asked).unwrap().contains("Film"));

    let film = client.proxy_url("home", &home.film_path).unwrap();
    assert!(
        get(&film).await.bytes().await.unwrap() == home.film,
        "the whole film differs"
    );

    let size = home.film.len();
    let ranges = [
        ("bytes=0-0", 0..1),
        ("bytes=65535-1500000", 65_535..1_500_001),
        ("bytes=2999000-", 2_999_000..size),
        ("bytes=-10", size - 10..size),
        ("bytes=2999000-9999999", 2_999_000..size),
    ];
    let http = reqwest::Client::new();
    for (range, bytes) in ranges {
        let part = http.get(&film).header(RANGE, range).send().await.unwrap();
        assert_eq!(part.status(), 206, "{range}");
        let expected = format!("bytes {}-{}/{size}", bytes.start, bytes.end - 1);
        assert_eq!(part.headers()[CONTENT_RANGE], expected, "{range}");
        assert!(
            part.bytes().await.unwrap() == home.film[bytes],
            "{range} differs"
        );
    }
    let past_the_end = http
        .get(&film)
        .header(RANGE, "bytes=9999999-")
        .send()
        .await
        .unwrap();
    assert_eq!(past_the_end.status(), 416);
    let poster = client.proxy_url("home", &home.poster_path).unwrap();
    let tag = get(&poster).await.headers()[ETAG].clone();
    let unchanged = http
        .get(&poster)
        .header(IF_NONE_MATCH, tag)
        .send()
        .await
        .unwrap();
    assert_eq!(unchanged.status(), 304);
}

#[tokio::test]
async fn a_dropped_connection_comes_back_under_the_same_url() {
    let service = Service::start(true).await;
    let home = Home::start(200_000).await;
    let server = service.add_server(&home.identity.fingerprint).await;
    let (client, identity) = phone(&home);
    let account = service.add_phone(&server, &identity.fingerprint).await;
    let mut events = open_signaling(&client, session(&service, &account));
    let connected = SignalingState::Connected {
        reflector_ports: vec![service.reflector.port()],
    };
    assert_eq!(
        events.recv().await,
        Some(SignalingEvent::Signaling(SignalingState::Connecting))
    );
    assert_eq!(
        events.recv().await,
        Some(SignalingEvent::Signaling(connected))
    );

    home.go_online(&service, &server, Answer::Punch).await;
    let presence = events.recv().await;
    let Some(SignalingEvent::Presence(SignalMessage::Presence {
        device_id, online, ..
    })) = presence
    else {
        panic!("expected presence, got {presence:?}");
    };
    assert_eq!((device_id, online), (server.device_id.clone(), true));

    let away = Target {
        server_id: server.device_id.clone(),
        lan_address: None,
        allow_punch: true,
        ..on_lan(&home)
    };
    for (target, route) in [(on_lan(&home), Route::Lan), (away, Route::Punched)] {
        let server_id = target.server_id.clone();
        let url = client.proxy_url(&server_id, &home.film_path).unwrap();
        assert_eq!(get(&url).await.status(), 404);
        assert_eq!(client.connect(target).await.unwrap().route, route);
        assert!(
            get(&url).await.bytes().await.unwrap() == home.film,
            "{route:?}"
        );

        let accepted = home.connections_accepted();
        let report = client.network_changed().await;
        assert_eq!(report.proxy, ProxyState::Ok);
        assert_eq!(report.servers[0].route, Some(route), "{report:?}");
        assert_eq!(
            home.connections_accepted(),
            accepted,
            "a working connection was replaced"
        );

        home.drop_connections();
        while get(&url).await.status() != 503 {}
        let report = client.network_changed().await;
        assert_eq!(report.servers[0].route, Some(route), "{report:?}");
        assert_eq!(client.proxy_url(&server_id, &home.film_path).unwrap(), url);
        assert!(
            get(&url).await.bytes().await.unwrap() == home.film,
            "{route:?} after a drop"
        );

        // The app no longer allows going through the service.
        let lan_only = Target {
            server_id: server_id.clone(),
            ..on_lan(&home)
        };
        assert_eq!(client.connect(lan_only).await.unwrap().route, Route::Lan);

        client.disconnect(&server_id);
        assert_eq!(get(&url).await.status(), 404);
        assert_eq!(client.network_changed().await.servers, []);
    }
    service.finish().await;
}

/// How a server answers an offer. `None`: it is not online.
type HowItAnswers = Box<dyn FnOnce(&Home) -> Option<Answer>>;

/// What a phone away from home gets.
async fn connect_from_away(service: &Service, answer: HowItAnswers) -> Result<Route, ErrorCode> {
    let home = Home::start(1).await;
    let server = service.add_server(&home.identity.fingerprint).await;
    let (client, identity) = phone(&home);
    let account = service.add_phone(&server, &identity.fingerprint).await;
    if let Some(answer) = answer(&home) {
        home.go_online(service, &server, answer).await;
    }
    let _events = open_signaling(&client, session(service, &account));
    let target = Target {
        server_id: server.device_id,
        // Known from an earlier visit, and no use here.
        lan_address: Some("127.0.0.1:1".into()),
        allow_punch: true,
        ..on_lan(&home)
    };
    let connected = client.connect(target).await;
    connected
        .map(|connected| connected.route)
        .map_err(|failure| failure.code)
}

fn candidate(kind: CandidateKind, address: SocketAddr) -> Candidate {
    Candidate {
        kind,
        ip: address.ip().to_string(),
        port: address.port(),
    }
}

#[tokio::test]
async fn connecting_through_the_service_ends_for_the_right_reason() {
    let service = Service::start(true).await;
    let udp_blocked = Service::start(false).await;
    // An address that takes packets and never answers.
    let dead_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dead = candidate(CandidateKind::Reflexive, dead_socket.local_addr().unwrap());
    let closed_port = candidate(CandidateKind::Forwarded, dead_socket.local_addr().unwrap());
    let stranger = Home::start(1).await;
    let open_port = |home: &Home| candidate(CandidateKind::Forwarded, home.address);
    let own_certificate = |home: &Home| home.identity.fingerprint.clone();

    let attempt = |service, answer: HowItAnswers| Box::pin(connect_from_away(service, answer));
    let answers = |candidates: Vec<Candidate>| {
        Box::new(move |home: &Home| Some(Answer::With(candidates, own_certificate(home))))
    };
    let with_open_port = {
        let dead = dead.clone();
        Box::new(move |home: &Home| {
            Some(Answer::With(
                vec![dead, open_port(home)],
                own_certificate(home),
            ))
        })
    };
    let cases = [
        (
            "punched",
            Ok(Route::Punched),
            attempt(&service, Box::new(|_| Some(Answer::Punch))),
        ),
        (
            "forwarded",
            Ok(Route::Forwarded),
            attempt(&service, with_open_port),
        ),
        (
            "not online",
            Err(ErrorCode::ServerOffline),
            attempt(&service, Box::new(|_| None)),
        ),
        (
            "never answers",
            Err(ErrorCode::ServerOffline),
            attempt(&service, Box::new(|_| Some(Answer::Nothing))),
        ),
        (
            "no path works",
            Err(ErrorCode::NetworkBlocked),
            attempt(&service, answers(vec![dead.clone(), closed_port])),
        ),
        (
            "no path works and the reflector is silent",
            Err(ErrorCode::UdpBlocked),
            attempt(&udp_blocked, answers(vec![dead.clone()])),
        ),
        (
            "answers with another certificate",
            Err(ErrorCode::IdentityMismatch),
            attempt(
                &service,
                Box::new(|_| Some(Answer::With(vec![], "0".repeat(64)))),
            ),
        ),
        (
            "another certificate behind the forwarded port",
            Err(ErrorCode::IdentityMismatch),
            attempt(
                &service,
                answers(vec![
                    dead,
                    candidate(CandidateKind::Forwarded, stranger.address),
                ]),
            ),
        ),
    ];
    let (expected, attempts): (Vec<_>, Vec<_>) = cases
        .into_iter()
        .map(|(case, expected, attempt)| ((case, expected), attempt))
        .unzip();
    for ((case, expected), result) in expected.into_iter().zip(join_all(attempts).await) {
        assert_eq!(result, expected, "{case}");
    }
    service.finish().await;
    udp_blocked.finish().await;
}

#[tokio::test]
async fn a_server_on_the_lan_refuses_or_is_refused() {
    let home = Home::start(1).await;
    let (client, _) = phone(&home);
    let nobody = UdpSocket::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();

    let wrong_certificate = Target {
        fingerprint: "0".repeat(64),
        // Must not be tried: another route leads to the same server.
        allow_punch: true,
        ..on_lan(&home)
    };
    let not_there = Target {
        lan_address: Some(nobody.to_string()),
        ..on_lan(&home)
    };
    let stranger = Client::start_with(Identity::create().unwrap(), || true).unwrap();
    let without_network = Client::start_with(Identity::create().unwrap(), || false).unwrap();
    let no_signaling = Target {
        allow_punch: true,
        lan_address: None,
        ..on_lan(&home)
    };
    let no_route = Target {
        lan_address: None,
        ..on_lan(&home)
    };
    let cases = [
        (
            "wrong certificate",
            &*client,
            wrong_certificate,
            ErrorCode::IdentityMismatch,
        ),
        (
            "phone the server does not know",
            &stranger,
            on_lan(&home),
            ErrorCode::NotAuthorized,
        ),
        (
            "nothing at that address",
            &client,
            not_there.clone(),
            ErrorCode::ServerOffline,
        ),
        (
            "no network",
            &without_network,
            not_there,
            ErrorCode::Offline,
        ),
        (
            "signaling was never opened",
            &client,
            no_signaling,
            ErrorCode::ServiceUnreachable,
        ),
        ("no route given", &client, no_route, ErrorCode::Internal),
    ];
    for (case, client, target, code) in cases {
        let refused = client.connect(target).await.unwrap_err();
        assert_eq!(refused.code, code, "{case}: {}", refused.message);
        assert_eq!(
            client.network_changed().await.servers,
            [],
            "{case} was retried"
        );
    }
}

#[tokio::test]
async fn signaling_reports_why_it_is_down() {
    let service = Service::start(true).await;
    let home = Home::start(1).await;
    let server = service.add_server(&home.identity.fingerprint).await;
    let (client, identity) = phone(&home);
    let account = service.add_phone(&server, &identity.fingerprint).await;
    let elsewhere = service.add_server(&home.identity.fingerprint).await;
    let through_service = |server_id: &str| Target {
        server_id: server_id.into(),
        lan_address: None,
        allow_punch: true,
        ..on_lan(&home)
    };

    let refused = SessionConfig {
        token: "0".repeat(64),
        ..session(&service, &account)
    };
    let ended = client.run_signaling(refused, |_| {}).await;
    assert_eq!(ended.code, ErrorCode::NotAuthorized);
    let failure = client
        .connect(through_service(&server.device_id))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::NotAuthorized);

    let gone = SessionConfig {
        service_url: "http://127.0.0.1:1".into(),
        ..session(&service, &account)
    };
    let mut events = open_signaling(&client, gone);
    let is_down = |event: &SignalingEvent| match event {
        SignalingEvent::Signaling(SignalingState::Disconnected { error }) => Some(error.code),
        _ => None,
    };
    let codes: Vec<_> = [events.recv().await, events.recv().await]
        .iter()
        .flatten()
        .map(is_down)
        .collect();
    assert_eq!(codes, [None, Some(ErrorCode::ServiceUnreachable)]);
    let failure = client
        .connect(through_service(&server.device_id))
        .await
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::ServiceUnreachable);

    // A later call takes over from the one that is still trying.
    let _events = open_signaling(&client, session(&service, &account));
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.recv().await.is_some() {}
    })
    .await
    .expect("the replaced session goes on");
    let failure = client
        .connect(through_service(&elsewhere.device_id))
        .await
        .unwrap_err();
    assert_eq!(
        failure.code,
        ErrorCode::NotAuthorized,
        "a server of someone else's"
    );
    service.finish().await;
}

/// The service as seen from far away: whatever it sends arrives `delay` later.
/// Returns its URL.
async fn far_away(service: &Service, delay: Duration) -> String {
    let address = service.url.strip_prefix("http://").unwrap().to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((phone, _)) = listener.accept().await {
            let (mut from_phone, mut to_phone) = phone.into_split();
            let service = TcpStream::connect(&address).await.unwrap();
            let (mut from_service, mut to_service) = service.into_split();
            tokio::spawn(async move {
                let _ = tokio::io::copy(&mut from_phone, &mut to_service).await;
            });
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                while let Ok(read @ 1..) = from_service.read(&mut buffer).await {
                    tokio::time::sleep(delay).await;
                    if to_phone.write_all(&buffer[..read]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    url
}

#[tokio::test]
async fn an_abandoned_attempts_error_is_not_the_next_ones() {
    let service = Service::start(true).await;
    let home = Home::start(1).await;
    let server = service.add_server(&home.identity.fingerprint).await;
    let (client, identity) = phone(&home);
    let account = service.add_phone(&server, &identity.fingerprint).await;
    home.go_online(&service, &server, Answer::Punch).await;
    let delay = Duration::from_millis(400);
    let config = SessionConfig {
        service_url: far_away(&service, delay).await,
        ..session(&service, &account)
    };
    let mut events = open_signaling(&client, config);
    let connected = |event| {
        let SignalingEvent::Signaling(state) = event else {
            return false;
        };
        matches!(state, SignalingState::Connected { .. })
    };
    while !connected(events.recv().await.unwrap()) {}

    let target = |server_id: &str| Target {
        server_id: server_id.into(),
        lan_address: None,
        allow_punch: true,
        ..on_lan(&home)
    };
    // The service refuses this one, but the app does not wait to hear it.
    let abandoned = tokio::time::timeout(delay / 2, client.connect(target("elsewhere"))).await;
    assert!(abandoned.is_err(), "{abandoned:?}");
    let next = client.connect(target(&server.device_id)).await;
    assert_eq!(next.map(|next| next.route), Ok(Route::Punched));
    service.finish().await;
}

/// A reflector that is behind another NAT mapping for each of its ports.
async fn reflector(port_offset: Option<u16>) -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buffer = [0; 64];
        while let Ok((_, from)) = socket.recv_from(&mut buffer).await {
            if let Some(offset) = port_offset {
                let seen = ReflectorResponse {
                    ip: "203.0.113.9".into(),
                    port: 40_000 + offset,
                };
                let _ = socket
                    .send_to(&serde_json::to_vec(&seen).unwrap(), from)
                    .await;
            }
        }
    });
    port
}

#[tokio::test]
async fn a_network_check_tells_blocked_from_symmetric() {
    let client = Client::start_with(Identity::create().unwrap(), || true).unwrap();
    let (first, same, other) = (
        reflector(Some(0)).await,
        reflector(Some(0)).await,
        reflector(Some(1)).await,
    );
    let (silent, silent_too) = (reflector(None).await, reflector(None).await);
    let local = "http://127.0.0.1";
    let cases = [
        (local, vec![first, same], Ok(NetworkStatus::Ok)),
        (local, vec![first, silent], Ok(NetworkStatus::Ok)),
        (local, vec![first, other], Ok(NetworkStatus::SymmetricNat)),
        (
            local,
            vec![silent, silent_too],
            Ok(NetworkStatus::UdpBlocked),
        ),
        (
            "https://service.invalid",
            vec![first],
            Err(ErrorCode::ServiceUnreachable),
        ),
        // A token must not go anywhere in the clear.
        (
            "http://swarm.example",
            vec![first],
            Err(ErrorCode::Internal),
        ),
        (
            "https://user:password@swarm.example",
            vec![first],
            Err(ErrorCode::Internal),
        ),
        (local, vec![], Err(ErrorCode::Internal)),
    ];
    for (service_url, reflector_ports, expected) in cases {
        let check = NetworkCheck {
            service_url: service_url.into(),
            reflector_ports,
        };
        let result = client.check_network(check.clone()).await;
        assert_eq!(
            result.map_err(|failure| failure.code),
            expected,
            "{check:?}"
        );
    }
}

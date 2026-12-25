//! Issue #711: what is left on the home router once SWARM is done with it.
//! Drives the task behind the app's switch against the repository's own
//! simulated router.

#[path = "../../../../crates/swarm-p2p/tests/support/fake_router.rs"]
mod fake_router;

use fake_router::{Behavior, FakeRouter, Mapping};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use swarm_p2p::port_mapping::Router;
use swarm_server::link::{SwarmLinkState, SwarmLinkStatus};
use swarm_server::router_port::{
    RouterPort, RouterPortPolicy, RouterPortSettings, RouterPortState,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::watch;

/// What the stand-in reflector sees, so also "our public address".
const HOME: Ipv4Addr = Ipv4Addr::LOCALHOST;
const PORT: u16 = 8543;
const SOON: Duration = Duration::from_millis(50);
const NOT_IN_THIS_TEST: Duration = Duration::from_secs(600);

struct Setup {
    port: RouterPort,
    _serving: watch::Sender<bool>,
    _link: watch::Sender<SwarmLinkStatus>,
}

impl Setup {
    /// A server with remote access set up and the switch on.
    async fn new(router: Router, renew_every: Duration, recheck: Duration) -> Self {
        let policy = RouterPortPolicy {
            find_router: Arc::new(move || Some(router.clone())),
            reachable: |ip| ip == HOME,
            renew_every,
            recheck,
            retry_every: recheck,
        };
        let serving = watch::Sender::new(true);
        let link = watch::Sender::new(SwarmLinkStatus {
            state: SwarmLinkState::Connected,
            ..SwarmLinkStatus::not_linked()
        });
        let port = RouterPort::start(
            PORT,
            *b"twelve bytes",
            policy,
            serving.subscribe(),
            link.subscribe(),
            |_| {},
        );
        port.set_reflector(Some(reflector().await));
        let setup = Self {
            port,
            _serving: serving,
            _link: link,
        };
        setup.switch(true);
        setup
    }

    fn switch(&self, automatic: bool) {
        self.port.configure(RouterPortSettings {
            automatic,
            manual_port: None,
        });
    }
}

async fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(limit, wait).await.is_ok()
}

const LONG_ENOUGH: Duration = Duration::from_secs(5);

/// "The port closes when the switch is turned off or the app exits normally."
/// In every case the router still has the mapping and answers normally again
/// at the latest right after the switch is turned off.
#[tokio::test]
async fn the_port_closes_even_when_the_router_had_a_hiccup() {
    let mut left_open = Vec::new();
    for (case, method) in [
        ("PCP refused one renewal", "pcp"),
        ("NAT-PMP refused one renewal", "nat-pmp"),
        ("UPnP refused one renewal", "upnp"),
        ("UPnP failed one lookup during a renewal", "upnp"),
        ("UPnP failed one lookup while closing", "upnp"),
    ] {
        let fake = FakeRouter::start(HOME, &[method]).await;
        let (router, lookup_fails_once) = if method == "upnp" {
            behind_proxy(&fake).await
        } else {
            (fake.router(), Arc::default())
        };
        let while_closing = case.ends_with("closing");
        // A failed renewal must not be repaired by the next one before the
        // switch is turned off.
        let (renew_every, recheck) = match while_closing {
            true => (NOT_IN_THIS_TEST, SOON),
            false => (Duration::from_millis(300), NOT_IN_THIS_TEST),
        };
        let setup = Setup::new(router, renew_every, recheck).await;
        let working = || setup.port.state() == RouterPortState::Working;
        assert!(within(LONG_ENOUGH, working).await, "{case}: not opened");
        assert_eq!(fake.open_ports(), [PORT], "{case}");

        let refuses = case.contains("refused");
        let answers = |behavior| {
            let mut state = fake.state();
            match method {
                "pcp" => state.pcp = behavior,
                "nat-pmp" => state.nat_pmp = behavior,
                _ => state.upnp = behavior,
            }
            state.contacts
        };
        if refuses {
            let contacts = answers(Behavior::Refuses);
            let renewing = || fake.state().contacts > contacts;
            assert!(within(LONG_ENOUGH, renewing).await, "{case}: no renewal");
        } else {
            lookup_fails_once.store(true, Ordering::SeqCst);
            let failed = || !lookup_fails_once.load(Ordering::SeqCst);
            if !while_closing {
                assert!(within(LONG_ENOUGH, failed).await, "{case}: no lookup");
            }
        }
        if !while_closing {
            // Enough for the renewal to have tried everything it wants to.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        answers(Behavior::Works);

        setup.switch(false);
        if !within(LONG_ENOUGH, || fake.open_ports().is_empty()).await {
            let state = setup.port.state();
            left_open.push(format!(
                "{case}: status {state:?}, open {:?}",
                fake.open_ports()
            ));
        }
    }
    assert!(
        left_open.is_empty(),
        "the switch is off, but: {left_open:#?}"
    );
}

/// "Never replace or delete a mapping SWARM did not create." SWARM only ever
/// asks for a limited lease, so a rule without an end was made by hand, even
/// when its author named it after the app it is for.
#[tokio::test]
async fn a_permanent_rule_the_user_made_by_hand_survives() {
    let fake = FakeRouter::start(HOME, &["upnp"]).await;
    let router = fake.router();
    let by_hand = Mapping {
        protocol: "UDP",
        external_port: PORT,
        client: router.client,
        internal_port: PORT,
        description: "SWARM Server".into(),
        lease: 0,
        nonce: None,
    };
    fake.state().mappings.push(by_hand.clone());

    let setup = Setup::new(router, NOT_IN_THIS_TEST, NOT_IN_THIS_TEST).await;
    let settled = || {
        let state = setup.port.state();
        state != RouterPortState::Unused && state != RouterPortState::Checking
    };
    assert!(within(LONG_ENOUGH, settled).await);
    let while_running = fake.state().mappings.contains(&by_hand);
    setup.port.shutdown().await;
    let after_exit = fake.state().mappings.contains(&by_hand);
    assert!(
        while_running && after_exit,
        "the user's own rule: intact while running {while_running}, after exit {after_exit}"
    );
}

/// Answers "what is my address" the way `docs/PROTOCOL.md` describes.
async fn reflector() -> SocketAddr {
    let socket = UdpSocket::bind((HOME, 0)).await.unwrap();
    let address = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 64];
        while let Ok((_, from)) = socket.recv_from(&mut buf).await {
            let reply = format!("{{\"ip\": \"{}\", \"port\": {}}}", from.ip(), from.port());
            let _ = socket.send_to(reply.as_bytes(), from).await;
        }
    });
    address
}

/// Puts a proxy in front of the fake router's UPnP server. Setting the flag
/// makes it answer the next lookup of a mapping with 501 "Action Failed".
async fn behind_proxy(fake: &FakeRouter) -> (Router, Arc<AtomicBool>) {
    let localhost = Ipv4Addr::LOCALHOST;
    let search = UdpSocket::bind((localhost, 0)).await.unwrap();
    search.send_to(b"?", fake.router().discovery).await.unwrap();
    let mut buf = [0u8; 1100];
    let len = search.recv(&mut buf).await.unwrap();
    let answer = String::from_utf8_lossy(&buf[..len]).into_owned();
    let (_, upstream) = answer.split_once("http://127.0.0.1:").unwrap();
    let upstream: u16 = upstream.split_once('/').unwrap().0.parse().unwrap();

    let http = TcpListener::bind((localhost, 0)).await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    let discovery = UdpSocket::bind((localhost, 0)).await.unwrap();
    let mut router = fake.router();
    router.discovery = SocketAddrV4::new(localhost, discovery.local_addr().unwrap().port());
    let answer = answer.replace(&format!(":{upstream}/"), &format!(":{http_port}/"));
    tokio::spawn(async move {
        let mut buf = [0u8; 1100];
        while let Ok((_, from)) = discovery.recv_from(&mut buf).await {
            let _ = discovery.send_to(answer.as_bytes(), from).await;
        }
    });

    let fails_once = Arc::new(AtomicBool::new(false));
    let flag = fails_once.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = http.accept().await {
            tokio::spawn(relay(stream, upstream, flag.clone()));
        }
    });
    (router, fails_once)
}

async fn relay(mut client: TcpStream, upstream: u16, fails_once: Arc<AtomicBool>) {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let Ok(len @ 1..) = client.read(&mut buf).await else {
            return;
        };
        request.extend_from_slice(&buf[..len]);
        let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head.split_once("content-length:").map_or(0, |(_, rest)| {
            rest.lines().next().unwrap().trim().parse().unwrap()
        });
        if body.len() >= length {
            break;
        }
    }
    let is_lookup = String::from_utf8_lossy(&request).contains("#GetSpecificPortMappingEntry");
    let mut reply = Vec::new();
    if is_lookup && fails_once.swap(false, Ordering::SeqCst) {
        let body = "<?xml version=\"1.0\"?><s:Envelope \
            xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><s:Fault>\
            <faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail>\
            <UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\"><errorCode>501</errorCode>\
            <errorDescription>Action Failed</errorDescription></UPnPError></detail>\
            </s:Fault></s:Body></s:Envelope>";
        let head = "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/xml\r\n\
            Connection: close\r\nContent-Length: ";
        reply.extend(format!("{head}{}\r\n\r\n{body}", body.len()).into_bytes());
    } else {
        let mut server = TcpStream::connect((Ipv4Addr::LOCALHOST, upstream))
            .await
            .unwrap();
        server.write_all(&request).await.unwrap();
        let _ = server.read_to_end(&mut reply).await;
    }
    let _ = client.write_all(&reply).await;
}

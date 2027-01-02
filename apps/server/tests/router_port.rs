//! Keeping the QUIC port open on the home router: what is published, what the
//! user is told, and that nothing is asked of the router when it should not
//! be. The router is simulated and the reflector is the real one on loopback,
//! so "our public address" is 127.0.0.1 here.

#[path = "../../../crates/swarm-p2p/tests/support/fake_router.rs"]
mod fake_router;

use fake_router::{Behavior, FakeRouter};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;
use swarm_p2p::local_addr::is_public_ipv4;
use swarm_server::link::{SwarmLinkState, SwarmLinkStatus};
use swarm_server::router_port::{
    RouterPort, RouterPortPolicy, RouterPortSettings, RouterPortState,
};
use tokio::sync::watch;

const PORT: u16 = 8543;
const HOME: Ipv4Addr = Ipv4Addr::LOCALHOST;
const ON: RouterPortSettings = RouterPortSettings {
    automatic: true,
    manual_port: None,
};
const OFF: RouterPortSettings = RouterPortSettings {
    automatic: false,
    manual_port: None,
};

struct Setup {
    router: FakeRouter,
    port: RouterPort,
    serving: watch::Sender<bool>,
    link: watch::Sender<SwarmLinkStatus>,
    reflector: SocketAddr,
}

fn linked() -> SwarmLinkStatus {
    SwarmLinkStatus {
        state: SwarmLinkState::Connected,
        ..SwarmLinkStatus::not_linked()
    }
}

impl Setup {
    /// A server with remote access set up, not yet told any settings.
    async fn new(external_ip: Ipv4Addr, speaks: &[&str]) -> Self {
        let probe = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let reflector = probe.local_addr().unwrap();
        drop(probe);
        tokio::spawn(stun_server::reflector::run(reflector.port()));
        let router = FakeRouter::start(external_ip, speaks).await;
        let found = router.router();
        let policy = RouterPortPolicy {
            find_router: Arc::new(move || Some(found.clone())),
            reachable: |ip| ip == HOME || is_public_ipv4(ip),
            renew_every: Duration::from_millis(100),
            recheck: Duration::from_millis(50),
            retry_every: Duration::from_millis(100),
            roku_port: PORT,
        };
        let serving = watch::Sender::new(true);
        let link = watch::Sender::new(linked());
        let port = RouterPort::start(
            PORT,
            [7; 12],
            policy,
            serving.subscribe(),
            link.subscribe(),
            |_| {},
        );
        port.set_reflector(Some(reflector));
        Self {
            router,
            port,
            serving,
            link,
            reflector,
        }
    }

    async fn eventually(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let wait = async {
            while !done(self) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), wait).await;
        let state = self.port.state();
        assert!(waited.is_ok(), "never happened: {what} (state {state:?})");
    }

    async fn open(&self, what: &str) {
        self.eventually(what, |s| {
            s.port.state() == RouterPortState::Working
                && s.port.forwarded() == Some(SocketAddrV4::new(HOME, PORT))
                && s.router.open_ports() == [PORT]
        })
        .await;
    }

    async fn closed(&self, what: &str, state: RouterPortState) {
        self.eventually(what, |s| {
            s.port.state() == state
                && s.port.forwarded().is_none()
                && s.router.open_ports().is_empty()
        })
        .await;
    }
}

#[tokio::test]
async fn the_port_is_open_exactly_while_remote_access_needs_it() {
    let setup = Setup::new(HOME, &["pcp", "nat-pmp", "upnp"]).await;
    setup.port.configure(ON);
    setup.open("opened at the start").await;

    setup.router.restart();
    setup.open("opened again after the router restarted").await;

    setup.port.configure(OFF);
    setup.closed("switched off", RouterPortState::Off).await;
    setup.port.configure(ON);
    setup.open("switched on").await;

    setup.serving.send_replace(false);
    setup
        .closed("server stopped", RouterPortState::Unused)
        .await;
    setup.serving.send_replace(true);
    setup.open("server resumed").await;

    let forgotten = SwarmLinkStatus::not_linked();
    setup.link.send_replace(forgotten);
    let what = "remote access turned off";
    setup.closed(what, RouterPortState::Unused).await;
    setup.link.send_replace(linked());
    setup.open("remote access turned on").await;

    setup.port.shutdown().await;
    assert!(setup.router.open_ports().is_empty(), "open after the exit");
}

#[tokio::test]
async fn closing_is_tried_again_until_the_router_does_it() {
    for (what, state) in [
        ("switched off", RouterPortState::Off),
        ("the app exits", RouterPortState::Unused),
    ] {
        let setup = Setup::new(HOME, &["pcp"]).await;
        setup.port.configure(ON);
        setup.open(what).await;
        setup.router.state().pcp = Behavior::Refuses;
        let router_recovers = async {
            setup.eventually(what, |s| s.port.state() == state).await;
            let contacts = setup.router.state().contacts;
            let refused = |s: &Setup| s.router.state().contacts > contacts;
            setup.eventually("closing was refused", refused).await;
            assert_eq!(setup.router.open_ports(), [PORT], "{what}");
            setup.router.state().pcp = Behavior::Works;
        };
        if state == RouterPortState::Off {
            setup.port.configure(OFF);
            router_recovers.await;
        } else {
            tokio::join!(setup.port.shutdown(), router_recovers);
        }
        setup.closed(what, state).await;
    }
}

#[tokio::test]
async fn a_port_that_leads_nowhere_is_closed_and_explained() {
    let cases = [
        ("no router answers", HOME, None, "unsupported"),
        (
            "the router refuses",
            HOME,
            Some(Behavior::Refuses),
            "unsupported",
        ),
        (
            "second router",
            Ipv4Addr::new(192, 168, 1, 1),
            None,
            "blocked",
        ),
        (
            "shared address",
            Ipv4Addr::new(100, 64, 1, 1),
            None,
            "blocked",
        ),
        (
            "another address",
            Ipv4Addr::new(5, 6, 7, 8),
            None,
            "blocked",
        ),
    ];
    for (case, external_ip, upnp, expected) in cases {
        let speaks: &[&str] = if expected == "blocked" {
            &["upnp"]
        } else {
            &[]
        };
        let setup = Setup::new(external_ip, speaks).await;
        if let Some(upnp) = upnp {
            setup.router.state().upnp = upnp;
        }
        setup.port.configure(ON);
        let state = match expected {
            "blocked" => RouterPortState::Blocked,
            _ => RouterPortState::Unsupported,
        };
        setup.closed(case, state).await;
    }
}

#[tokio::test]
async fn the_router_is_left_alone_unless_the_switch_and_remote_access_are_on() {
    let setup = Setup::new(HOME, &["pcp", "upnp"]).await;
    let quiet = || async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        setup.router.state().contacts
    };
    assert_eq!(quiet().await, 0, "before the settings are known");
    setup.port.configure(OFF);
    assert_eq!(quiet().await, 0, "switched off");
    setup.link.send_replace(SwarmLinkStatus::not_linked());
    setup.port.configure(ON);
    assert_eq!(quiet().await, 0, "remote access not set up");

    // A port forwarded by hand needs no request either, and works with the
    // switch off.
    for automatic in [true, false] {
        setup.link.send_replace(linked());
        setup.port.set_reflector(Some(setup.reflector));
        setup.port.configure(RouterPortSettings {
            automatic,
            manual_port: Some(4000),
        });
        let state = if automatic {
            RouterPortState::Working
        } else {
            RouterPortState::Off
        };
        let what = format!("port forwarded by hand, switch {automatic}");
        setup
            .eventually(&what, |s| {
                s.port.forwarded() == Some(SocketAddrV4::new(HOME, 4000)) && s.port.state() == state
            })
            .await;
        assert_eq!(quiet().await, 0, "{what}");
    }
}

//! Opening the QUIC port on a home router, against a simulated one.

#[path = "support/fake_router.rs"]
mod fake_router;

use fake_router::{Behavior, FakeRouter};
use std::alloc::{GlobalAlloc, Layout, System};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;
use swarm_p2p::port_mapping::{MapError, PortMapper, ROKU_HTTPS_PORT};

const PUBLIC: Ipv4Addr = Ipv4Addr::new(5, 6, 7, 8);
const NEIGHBOR: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 50);
const PORT: u16 = 8543;
const LEASE: Duration = Duration::from_secs(3600);
const METHODS: [&str; 3] = ["pcp", "nat-pmp", "upnp"];

/// Knows how much memory the tests hold, and the most they ever held.
struct Counting;
static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(held, Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        System.dealloc(memory, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn mapper() -> PortMapper {
    mapper_for(PORT)
}

fn mapper_for(port: u16) -> PortMapper {
    if port == ROKU_HTTPS_PORT {
        PortMapper::roku_https(port, *b"roku mapping")
    } else {
        PortMapper::new(port, *b"twelve bytes")
    }
}

#[tokio::test]
async fn opens_renews_and_closes_only_the_media_ports() {
    for (protocol, port_number) in [("UDP", PORT), ("TCP", ROKU_HTTPS_PORT)] {
        for method in METHODS {
            let fake = FakeRouter::start(PUBLIC, &[method]).await;
            let mut mapper = mapper_for(port_number);
            for round in ["open", "renew", "renew after a router restart"] {
                if round.ends_with("restart") {
                    fake.restart();
                }
                let port = mapper.open(&fake.router(), port_number, LEASE).await;
                let port = port.unwrap_or_else(|e| panic!("{method}: {round}: {e}"));
                assert_eq!(
                    port.external.to_string(),
                    format!("5.6.7.8:{port_number}"),
                    "{method}"
                );
                assert_eq!(port.lease, LEASE, "{method}: {round}");
                assert_eq!(fake.open_ports(), [port_number], "{method}: {round}");
            }
            for asked in &fake.state().asked {
                assert_eq!(
                    (asked.protocol, asked.internal_port),
                    (protocol, port_number)
                );
                assert!(asked.lease > 0, "{method} asked for a permanent mapping");
            }
            mapper.close().await;
            assert!(fake.open_ports().is_empty(), "{method}: still open");
        }
    }
}

#[tokio::test]
async fn never_touches_a_mapping_that_belongs_to_someone_else() {
    for port_number in [PORT, ROKU_HTTPS_PORT] {
        for method in METHODS {
            // Same name as ours, so only the address behind it tells them apart.
            let fake = FakeRouter::start(PUBLIC, &[method]).await;
            let theirs = fake.occupy(port_number, NEIGHBOR, "SWARM Server");
            let mut mapper = mapper_for(port_number);
            let port = mapper
                .open(&fake.router(), port_number, LEASE)
                .await
                .unwrap();
            assert_ne!(port.external.port(), port_number, "{method}");
            assert!(fake.open_ports().contains(&port.external.port()));
            mapper.close().await;
            assert_eq!(fake.state().mappings, [theirs], "{method}");
        }

        // Made by hand for this computer and named after the app. Only a missing
        // end tells it apart, because SWARM always asks for one.
        let fake = FakeRouter::start(PUBLIC, &["upnp"]).await;
        let by_hand = fake.occupy(port_number, fake.router().client, "SWARM Server");
        let mut before = mapper_for(port_number);
        let port = before
            .open(&fake.router(), port_number, LEASE)
            .await
            .unwrap();
        assert_ne!(port.external.port(), port_number);
        assert!(before.close().await);
        assert_eq!(fake.state().mappings, [by_hand]);

        // Our port was lost and somebody took it: it is theirs now.
        for client in [NEIGHBOR, fake.router().client] {
            fake.restart();
            let mut mapper = mapper_for(port_number);
            mapper
                .open(&fake.router(), port_number, LEASE)
                .await
                .unwrap();
            fake.restart();
            let theirs = fake.occupy(port_number, client, "SWARM Server");
            assert!(mapper.close().await);
            assert_eq!(fake.state().mappings, [theirs]);
        }
    }
}

#[tokio::test]
async fn a_port_the_router_did_not_close_is_not_forgotten() {
    for (method, hiccup) in [
        ("pcp", "refuses"),
        ("nat-pmp", "refuses"),
        ("upnp", "refuses"),
        ("upnp", "cannot look it up"),
    ] {
        let case = format!("{method} {hiccup}");
        let fake = FakeRouter::start(PUBLIC, &[method]).await;
        let router = fake.router();
        let mut mapper = mapper();
        mapper.open(&router, PORT, LEASE).await.unwrap();

        let answers = |behavior| match (method, hiccup) {
            ("pcp", _) => fake.state().pcp = behavior,
            ("nat-pmp", _) => fake.state().nat_pmp = behavior,
            (_, "refuses") => fake.state().upnp = behavior,
            _ => fake.state().upnp_lookups_fail = behavior != Behavior::Works,
        };
        answers(Behavior::Refuses);
        assert!(mapper.open(&router, PORT, LEASE).await.is_err(), "{case}");
        assert!(!mapper.close().await, "{case}: said it was closed");
        assert_eq!(fake.open_ports(), [PORT], "{case}");

        answers(Behavior::Works);
        assert!(mapper.close().await, "{case}");
        assert!(fake.open_ports().is_empty(), "{case}: left open");
    }

    // Another method took over in the meantime: only its port stays open.
    let fake = FakeRouter::start(PUBLIC, &["pcp", "upnp"]).await;
    let router = fake.router();
    let mut mapper = mapper();
    mapper.open(&router, PORT, LEASE).await.unwrap();
    fake.state().pcp = Behavior::Refuses;
    let port = mapper.open(&router, PORT, LEASE).await.unwrap();
    assert_ne!(port.external.port(), PORT);
    fake.state().pcp = Behavior::Works;
    assert_eq!(mapper.open(&router, PORT, LEASE).await, Ok(port));
    assert_eq!(fake.open_ports(), [port.external.port()]);
}

#[tokio::test]
async fn reports_a_router_that_cannot_help_without_hanging() {
    let cases = [
        ("no router", MapError::NoAnswer),
        ("only an answer from another device", MapError::NoAnswer),
        ("refusal", MapError::Refused),
        ("only permanent mappings", MapError::Refused),
        ("permanent mappings without saying so", MapError::Refused),
    ];
    for (case, expected) in cases {
        let fake = FakeRouter::start(PUBLIC, &[]).await;
        let mut router = fake.router();
        if case.contains("another device") {
            fake.state().upnp = Behavior::Works;
            router.trusted = vec![NEIGHBOR.into()];
        } else if case != "no router" {
            let mut state = fake.state();
            state.pcp = Behavior::Refuses;
            state.nat_pmp = Behavior::Refuses;
            state.upnp = Behavior::Refuses;
            if case.contains("permanent") {
                state.upnp = Behavior::Works;
                state.upnp_only_permanent = case.starts_with("only");
                state.upnp_ignores_leases = !state.upnp_only_permanent;
            }
        }
        let mut mapper = mapper();
        let open = mapper.open(&router, PORT, LEASE);
        let result = tokio::time::timeout(Duration::from_secs(5), open).await;
        assert_eq!(result.expect("hung"), Err(expected), "{case}");
        assert!(fake.open_ports().is_empty(), "{case}");
    }
}

#[tokio::test]
async fn closes_a_port_the_router_opened_without_answering() {
    let fake = FakeRouter::start(PUBLIC, &["upnp"]).await;
    fake.state().upnp_loses_answers = true;
    let router = fake.router();

    let mut gave_up = mapper();
    assert!(gave_up.open(&router, PORT, LEASE).await.is_err());
    assert!(fake.open_ports().is_empty(), "left open after giving up");

    // The app exits while the request is still waiting for its answer.
    let mut interrupted = mapper();
    tokio::select! {
        _ = interrupted.open(&router, PORT, LEASE) => panic!("must still be waiting"),
        _ = async {
            while fake.open_ports().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    interrupted.close().await;
    assert!(fake.open_ports().is_empty(), "left open after exit");
}

#[tokio::test]
async fn a_small_answer_cannot_use_up_the_memory() {
    for bloated in ["description", "replies"] {
        let fake = FakeRouter::start(PUBLIC, &["upnp"]).await;
        fake.state().upnp_bloats_description = bloated == "description";
        fake.state().upnp_bloats_replies = bloated == "replies";
        let before = HELD.load(Relaxed);
        PEAK.store(before, Relaxed);
        let mut mapper = mapper();
        let opened = mapper.open(&fake.router(), PORT, LEASE).await;
        let used = PEAK.load(Relaxed).saturating_sub(before) / 1_000_000;
        assert!(used < 32, "{bloated}: 20 KB took {used} MB");
        // The description is only searched for what is needed, so it still works.
        assert_eq!(opened.is_ok(), bloated == "description");
        assert_eq!(fake.open_ports().is_empty(), opened.is_err());
    }
}

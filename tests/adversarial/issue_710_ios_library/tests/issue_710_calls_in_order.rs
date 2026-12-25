//! Issue #710: the app makes its calls one after another, from one thread. What
//! an earlier call set up has to be there for the next one, although both go on
//! in the background.

mod support;

use serde_json::json;
use std::time::Duration;
use support::*;
use swarm_core::signal::{Candidate, CandidateKind, SignalPayload};
use swarm_p2p::endpoint::listen;
use swarm_p2p::pin::AllowedPeers;

const ATTEMPTS: u32 = 500;

/// "`service_unreachable` | The SWARM service cannot be reached" and "Each error
/// code is produced by its own situation."
///
/// The service is up, signaling was opened first, and the server is online.
#[test]
fn connecting_right_after_opening_signaling_reaches_the_server() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _runtime = runtime.enter();
    let phone = create_identity();
    let allowed = AllowedPeers::new();
    allowed.replace([phone["fingerprint"].as_str().unwrap().to_owned()]);
    let home = server_identity();
    let endpoint = listen(loopback(), &home, allowed).unwrap();
    let address = endpoint.local_addr().unwrap();
    runtime.spawn(serve(endpoint));
    let fingerprint = home.fingerprint.clone();
    let url = runtime.block_on(service(Duration::ZERO, move |to, payload, replies| {
        if let SignalPayload::Offer { punch_id, .. } = payload {
            let forwarded = Candidate {
                kind: CandidateKind::Forwarded,
                ip: address.ip().to_string(),
                port: address.port(),
            };
            let answer = SignalPayload::Answer {
                punch_id,
                candidates: vec![forwarded],
                cert_fingerprint: fingerprint.clone(),
            };
            let _ = replies.send(relayed(&to, answer));
        }
    }));

    // A race between two threads: how often it goes wrong depends on the load.
    let failures: Vec<_> = (0..ATTEMPTS)
        .filter_map(|_| {
            let app = App::start(&phone);
            app.open_signaling(&url, "token");
            let connect = app.connect("home", &home.fingerprint);
            let ended = app.end_of(connect);
            let connected = json!({"result": {"server_id": "home", "route": "forwarded"}});
            (ended != connected).then_some(ended)
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {ATTEMPTS} failed: {}",
        failures.len(),
        failures[0]
    );
}

/// "Open signaling | Service URL, token, device ID | Presence updates and
/// connection state". As the header says, a session is "replaced by another
/// call", so the one opened last is the one that stays.
#[test]
fn the_signaling_session_opened_last_is_the_one_that_stays() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let url = runtime.block_on(service(Duration::ZERO, |_, _, _| {}));
    let phone = create_identity();
    // The same race.
    for attempt in 0..ATTEMPTS {
        let app = App::start(&phone);
        let old = app.open_signaling(&url, "revoked");
        let new = app.open_signaling(&url, "token");
        let (_, news) = app.wait_for(|operation, json| {
            let connected = json["event"]["state"] == "connected";
            let ended = json.get("error").is_some();
            assert!(!(operation == old && connected));
            operation == new && (connected || ended)
        });
        assert_eq!(
            news["event"]["state"], "connected",
            "attempt {attempt}: the later session ended with {news}"
        );
    }
}

//! Issue #710: "Each error code is produced by its own situation."
//!
//! The service reports that an offer could not be delivered without saying which
//! offer. Someone taps a server that is offline, gives up at once and taps
//! another: the first one's error arrives while the second is being reached, and
//! says nothing about it.

mod support;

use serde_json::json;
use std::time::Duration;
use support::*;
use swarm_core::signal::{Candidate, CandidateKind, SignalMessage, SignalPayload};
use swarm_mobile::ffi::swarm_cancel;
use swarm_p2p::endpoint::listen;
use swarm_p2p::pin::AllowedPeers;

/// To the service and back, on a phone's network.
const ROUND_TRIP: Duration = Duration::from_millis(200);

#[test]
fn an_abandoned_attempts_error_does_not_fail_the_next_one() {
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
    let (offered, offers) = std::sync::mpsc::channel();
    let url = runtime.block_on(service(ROUND_TRIP, move |to, payload, replies| {
        let SignalPayload::Offer { punch_id, .. } = payload else {
            return;
        };
        let reply = if to == "home" {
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
            relayed(&to, answer)
        } else {
            SignalMessage::Error {
                code: "peer_offline".into(),
                message: "that device is not online".into(),
            }
        };
        let _ = replies.send(reply);
        let _ = offered.send(to);
    }));

    let app = App::start(&phone);
    app.open_signaling(&url, "token");
    app.wait_until_signaling_is_connected();
    let cancel = |operation| swarm_cancel(app.client, operation);
    let disconnect = |_| app.disconnect("offline");
    let ways_to_give_up: [(&str, &dyn Fn(u64)); 2] =
        [("cancel", &cancel), ("disconnect", &disconnect)];
    for (case, give_up) in ways_to_give_up {
        let abandoned = app.connect("offline", &home.fingerprint);
        assert_eq!(offers.recv().unwrap(), "offline");
        give_up(abandoned);
        assert_eq!(app.end_of(abandoned)["error"]["code"], "cancelled");

        let connect = app.connect("home", &home.fingerprint);
        assert_eq!(
            app.end_of(connect),
            json!({"result": {"server_id": "home", "route": "forwarded"}}),
            "after giving up on another server with {case}"
        );
        assert_eq!(offers.recv().unwrap(), "home");
        app.disconnect("home");
    }
}

//! Issue #710: "If the server's answer includes a `forwarded` candidate, dial it
//! directly as `docs/PROTOCOL.md` step 3 describes, without using up the time
//! available for hole punching if that fails."
//!
//! A router that no longer forwards the port drops the packets, so the direct
//! dial gets no answer at all. The server punches for its usual 4 seconds.

mod support;

use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use support::*;
use swarm_core::signal::{Candidate, CandidateKind, SignalPayload};
use swarm_p2p::endpoint::listen_on_socket;
use swarm_p2p::pin::AllowedPeers;
use tokio::net::UdpSocket;

#[test]
fn a_forwarded_port_that_does_not_answer_leaves_time_to_punch() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let phone = create_identity();
    let allowed = AllowedPeers::new();
    allowed.replace([phone["fingerprint"].as_str().unwrap().to_owned()]);
    let home = server_identity();
    let silent = runtime.block_on(UdpSocket::bind(loopback())).unwrap();
    let silent_address = silent.local_addr().unwrap();

    let server = Arc::clone(&home);
    let url = runtime.block_on(service(Duration::ZERO, move |to, payload, replies| {
        let SignalPayload::Offer {
            punch_id,
            candidates,
            ..
        } = payload
        else {
            return;
        };
        let (server, allowed) = (Arc::clone(&server), allowed.clone());
        tokio::spawn(async move {
            let socket = UdpSocket::bind(loopback()).await.unwrap();
            let candidate = |kind, address: SocketAddr| Candidate {
                kind,
                ip: address.ip().to_string(),
                port: address.port(),
            };
            let answer = SignalPayload::Answer {
                punch_id: punch_id.clone(),
                candidates: vec![
                    candidate(CandidateKind::Forwarded, silent_address),
                    candidate(CandidateKind::Reflexive, socket.local_addr().unwrap()),
                ],
                cert_fingerprint: server.fingerprint.clone(),
            };
            let _ = replies.send(relayed(&to, answer));
            let phone = |c: &&Candidate| c.kind == CandidateKind::Reflexive;
            let phone = candidates.iter().find(phone).expect("our public address");
            let phone = format!("{}:{}", phone.ip, phone.port).parse().unwrap();
            if swarm_p2p::punch::punch(&socket, &[phone]).await.is_err() {
                return;
            }
            let _ = replies.send(relayed(&to, SignalPayload::Punched { punch_id, ok: true }));
            let socket = socket.into_std().unwrap();
            serve(listen_on_socket(socket, &server, allowed).unwrap()).await;
        });
    }));

    let app = App::start(&phone);
    app.open_signaling(&url, "token");
    app.wait_until_signaling_is_connected();
    let connect = app.connect("home", &home.fingerprint);
    assert_eq!(
        app.end_of(connect),
        json!({"result": {"server_id": "home", "route": "punched"}})
    );
}

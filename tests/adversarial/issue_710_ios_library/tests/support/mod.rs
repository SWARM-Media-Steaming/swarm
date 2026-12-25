//! An app that uses the C interface, a scripted SWARM service, and a media
//! server's QUIC side. No database and no fixed ports.
//!
//! The service speaks the real wire types over a real WebSocket. It answers
//! frames in the order it received them, as the real one does
//! (`apps/stun-server/src/routes/ws.rs`).

// Each test file is a crate of its own and uses its own part of this.
#![allow(dead_code)]

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CStr, CString};
use std::net::SocketAddr;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;
use swarm_core::peer::PeerResponseHeader;
use swarm_core::signal::{ReflectorResponse, SignalMessage, SignalPayload};
use swarm_mobile::ffi::*;
use swarm_p2p::endpoint::{read_request, write_response_header};
use swarm_p2p::identity::{DeviceIdentity, IdentityPem};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message;

const PLENTY: Duration = Duration::from_secs(30);

// ------------------------------------------------------------- the app ----

pub struct App {
    pub client: u64,
    pub fingerprint: String,
    callbacks: Receiver<(u64, Value)>,
    context: *mut c_void,
}

unsafe extern "C" fn record(
    context: *mut c_void,
    operation: u64,
    json: *const c_char,
    _body: *const u8,
    _body_len: usize,
) {
    let json = unsafe { CStr::from_ptr(json) }.to_str().unwrap();
    // Never freed, so a late callback is safe.
    let callbacks = unsafe { &*context.cast::<Sender<(u64, Value)>>() };
    let _ = callbacks.send((operation, serde_json::from_str(json).unwrap()));
}

fn text(value: impl ToString) -> CString {
    CString::new(value.to_string()).unwrap()
}

fn take(returned: *mut c_char) -> Value {
    let value: Value =
        serde_json::from_str(unsafe { CStr::from_ptr(returned) }.to_str().unwrap()).unwrap();
    unsafe { swarm_string_free(returned) };
    value["result"].clone()
}

pub fn create_identity() -> Value {
    take(swarm_identity_create())
}

impl App {
    pub fn start(identity: &Value) -> Self {
        let started = take(unsafe { swarm_start(text(identity).as_ptr()) });
        let (sender, callbacks) = channel::<(u64, Value)>();
        Self {
            client: started["client"].as_u64().expect("started"),
            fingerprint: identity["fingerprint"].as_str().unwrap().into(),
            callbacks,
            context: Box::into_raw(Box::new(sender)).cast(),
        }
    }

    pub fn open_signaling(&self, service_url: &str, token: &str) -> u64 {
        let session = text(json!({
            "service_url": service_url, "token": token, "device_id": "phone",
        }));
        unsafe { swarm_open_signaling(self.client, session.as_ptr(), Some(record), self.context) }
    }

    /// Connects through the service: no LAN address is known.
    pub fn connect(&self, server_id: &str, fingerprint: &str) -> u64 {
        let target = text(json!({
            "server_id": server_id, "fingerprint": fingerprint, "allow_punch": true,
        }));
        unsafe { swarm_connect(self.client, target.as_ptr(), Some(record), self.context) }
    }

    pub fn disconnect(&self, server_id: &str) {
        unsafe { swarm_disconnect(self.client, text(server_id).as_ptr()) };
    }

    /// The next callback for which `wanted` holds.
    pub fn wait_for(&self, wanted: impl Fn(u64, &Value) -> bool) -> (u64, Value) {
        loop {
            let call = self.callbacks.recv_timeout(PLENTY).expect("no callback");
            if wanted(call.0, &call.1) {
                return call;
            }
        }
    }

    pub fn end_of(&self, operation: u64) -> Value {
        let is_end = |json: &Value| json.get("event").is_none();
        self.wait_for(|from, json| from == operation && is_end(json))
            .1
    }

    pub fn wait_until_signaling_is_connected(&self) {
        self.wait_for(|_, json| json["event"]["state"] == "connected");
    }
}

impl Drop for App {
    fn drop(&mut self) {
        swarm_stop(self.client);
    }
}

// --------------------------------------------------------- the service ----

pub type Replies = UnboundedSender<SignalMessage>;

/// Starts a service that hands every relayed payload to `on_signal`, with the
/// id of the device it is for, and delivers each reply `latency` later. It
/// refuses the token "revoked". Returns its URL.
pub async fn service(
    latency: Duration,
    on_signal: impl Fn(String, SignalPayload, Replies) + Send + Sync + 'static,
) -> String {
    let reflector = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let reflector_port = reflector.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buffer = [0; 64];
        while let Ok((_, from)) = reflector.recv_from(&mut buffer).await {
            let seen = ReflectorResponse {
                ip: from.ip().to_string(),
                port: from.port(),
            };
            let reply = serde_json::to_vec(&seen).unwrap();
            let _ = reflector.send_to(&reply, from).await;
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let on_signal = Arc::new(on_signal);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let on_signal = Arc::clone(&on_signal);
            tokio::spawn(async move {
                let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let (mut sink, mut frames) = socket.split();
                let (replies, mut outbound) = tokio::sync::mpsc::unbounded_channel();
                tokio::spawn(async move {
                    while let Some((due, reply)) = outbound.recv().await {
                        tokio::time::sleep_until(due).await;
                        let reply: SignalMessage = reply;
                        let frame = Message::Text(serde_json::to_string(&reply).unwrap());
                        if sink.send(frame).await.is_err() {
                            return;
                        }
                    }
                });
                // Stamps each reply with the moment it is due.
                let (undelayed, mut inbound) = tokio::sync::mpsc::unbounded_channel();
                tokio::spawn(async move {
                    while let Some(reply) = inbound.recv().await {
                        let _ = replies.send((tokio::time::Instant::now() + latency, reply));
                    }
                });
                while let Some(Ok(frame)) = frames.next().await {
                    let Message::Text(frame) = frame else {
                        continue;
                    };
                    match serde_json::from_str(&frame).unwrap() {
                        SignalMessage::Hello { access_token, .. } if access_token == "revoked" => {
                            let _ = undelayed.send(SignalMessage::Error {
                                code: "unauthorized".into(),
                                message: "unknown token".into(),
                            });
                        }
                        SignalMessage::Hello { .. } => {
                            let _ = undelayed.send(SignalMessage::HelloAck {
                                session_id: "session".into(),
                                observed_addr: "127.0.0.1:1".into(),
                                reflector_ports: vec![reflector_port],
                            });
                        }
                        SignalMessage::Signal { to, payload, .. } => {
                            on_signal(to, payload, undelayed.clone());
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    url
}

/// A payload as the service relays it, from the device `from`.
pub fn relayed(from: &str, payload: SignalPayload) -> SignalMessage {
    SignalMessage::Signal {
        from: Some(from.into()),
        to: "phone".into(),
        payload,
    }
}

// ---------------------------------------------------- the media server ----

pub fn server_identity() -> Arc<DeviceIdentity> {
    Arc::new(IdentityPem::generate().unwrap().load().unwrap())
}

/// Answers every request on every connection `endpoint` accepts with an empty
/// `200`, which is all it takes to be a server that works.
pub async fn serve(endpoint: quinn::Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(async move {
            let Ok(connection) = incoming.await else {
                return;
            };
            while let Ok((mut send, mut receive)) = connection.accept_bi().await {
                let _ = read_request(&mut receive).await;
                let header = PeerResponseHeader {
                    status: 200,
                    len: 0,
                    content_type: None,
                    content_range: None,
                    etag: None,
                };
                let _ = write_response_header(&mut send, &header).await;
                let _ = send.finish();
            }
        });
    }
}

pub fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

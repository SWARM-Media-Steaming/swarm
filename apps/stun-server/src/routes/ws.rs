//! WSS signaling endpoint (`/api/v1/ws`).
//!
//! First frame must be `hello`; the server validates the access token against
//! the claimed device, replies `hello_ack`, and joins the device to the hub.
//! `signal` frames are routed only between devices sharing a swarm, with
//! `from` stamped server-side; payloads are never interpreted. Presence
//! deltas fan out to online swarm-mates on connect, disconnect, and when a
//! device pushes an updated `presence` (e.g. a server advertising transcode
//! load).

use crate::authn::authenticate_device;
use crate::db::now;
use crate::routes::swarms::parse_device_type;
use crate::security::new_id;
use crate::state::SharedState;
use axum::extract::ws::{close_code, CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::response::IntoResponse;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use swarm_core::signal::{SignalMessage, StreamingStatus};
use swarm_core::PROTOCOL_VERSION;
use tokio::sync::watch;

/// Largest signaling frame accepted. Real frames (hello, presence, a
/// hole-punch payload) are a few hundred bytes; the cap keeps one session from
/// making the server and its peers handle huge messages.
const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Frames one session may send per window, and the multiple of that at which
/// the session is closed instead of just ignored.
const FRAME_BUDGET: u32 = 120;
const FRAME_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);
const FRAME_DISCONNECT_FACTOR: u32 = 3;

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    Allow,
    Drop,
    Close,
}

/// Per-session fixed-window frame counter. A device flooding the relay (for
/// example a stranger on the public demo) is ignored, then disconnected,
/// before it costs a database lookup or fills a peer's inbox per frame.
struct FrameBudget {
    window_start: std::time::Instant,
    count: u32,
}

impl FrameBudget {
    fn new(now: std::time::Instant) -> Self {
        Self {
            window_start: now,
            count: 0,
        }
    }

    fn admit(&mut self, now: std::time::Instant) -> Admission {
        if now.duration_since(self.window_start) >= FRAME_WINDOW {
            self.window_start = now;
            self.count = 0;
        }
        self.count = self.count.saturating_add(1);
        if self.count > FRAME_BUDGET * FRAME_DISCONNECT_FACTOR {
            Admission::Close
        } else if self.count > FRAME_BUDGET {
            Admission::Drop
        } else {
            Admission::Allow
        }
    }
}

pub async fn upgrade(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| handle(state, addr, socket))
}

fn to_frame(message: &SignalMessage) -> Message {
    Message::Text(serde_json::to_string(message).unwrap_or_default().into())
}

async fn send(socket: &mut WebSocket, message: &SignalMessage) -> bool {
    socket.send(to_frame(message)).await.is_ok()
}

async fn stopping(shutdown: &mut watch::Receiver<bool>) {
    // An error means the hub is gone, which is also the end of the session.
    let _ = shutdown.wait_for(|stop| *stop).await;
}

/// Tell the client the server is restarting, so it reconnects at once, and
/// give it a moment to answer before the connection is dropped.
async fn close_for_restart(mut socket: WebSocket) {
    let frame = CloseFrame {
        code: close_code::RESTART,
        reason: "server restarting".into(),
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
        if socket.send(Message::Close(Some(frame))).await.is_ok() {
            while let Some(Ok(_)) = socket.recv().await {}
        }
    })
    .await;
}

/// Apply the same policy in both directions for presence and direct signals.
/// Even a stale regular membership cannot grant a demo device a private peer.
async fn peers(
    state: &SharedState,
    device_id: &str,
    target: Option<&str>,
) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT b.device_id, a.swarm_id FROM swarm_devices a
         JOIN swarm_devices b ON b.swarm_id = a.swarm_id AND b.device_id <> a.device_id
         JOIN devices sender ON sender.id = a.device_id AND sender.is_demo = a.is_demo
         JOIN devices recipient ON recipient.id = b.device_id AND recipient.is_demo = b.is_demo
         LEFT JOIN managed_swarm_owners m ON m.swarm_id = a.swarm_id
         WHERE a.device_id = $1 AND ($2::text IS NULL OR b.device_id = $2)
           AND (NOT a.is_demo OR (a.swarm_id = $3 AND b.device_id = m.owner_device_id))
           AND (NOT b.is_demo OR (b.swarm_id = $3 AND a.device_id = m.owner_device_id))
         ORDER BY b.device_id, a.swarm_id",
    )
    .bind(device_id)
    .bind(target)
    .bind(&state.config.demo.swarm_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default()
}

async fn broadcast_presence(
    state: &SharedState,
    device_id: &str,
    device_type: swarm_core::rest::DeviceType,
    online: bool,
    streaming: Option<StreamingStatus>,
) {
    let mut mates = BTreeMap::<String, Vec<String>>::new();
    for (mate, swarm) in peers(state, device_id, None).await {
        mates.entry(mate).or_default().push(swarm);
    }
    for (mate, shared_swarm_ids) in mates {
        state.hub.send_to(
            &mate,
            SignalMessage::Presence {
                device_id: device_id.to_string(),
                device_type,
                online,
                swarm_ids: shared_swarm_ids,
                streaming: streaming.clone(),
            },
        );
    }
}

async fn handle(state: SharedState, addr: SocketAddr, mut socket: WebSocket) {
    let mut shutdown = state.hub.shutdown_signal();
    // --- Handshake: first frame must be a valid hello within 10s. ---
    let hello = tokio::select! {
        biased;
        () = stopping(&mut shutdown) => return close_for_restart(socket).await,
        hello = tokio::time::timeout(std::time::Duration::from_secs(10), socket.recv()) => hello,
    };
    let Ok(Some(Ok(Message::Text(text)))) = hello else {
        return;
    };
    let parsed: Result<SignalMessage, _> = serde_json::from_str(&text);
    let (device_id, token) = match parsed {
        Ok(SignalMessage::Hello {
            protocol_version,
            access_token,
            device_id,
            ..
        }) => {
            if protocol_version != PROTOCOL_VERSION {
                let _ = send(
                    &mut socket,
                    &SignalMessage::Error {
                        code: "protocol_version".into(),
                        message: format!(
                            "server speaks protocol v{PROTOCOL_VERSION}; please update"
                        ),
                    },
                )
                .await;
                return;
            }
            (device_id, access_token)
        }
        _ => {
            let _ = send(
                &mut socket,
                &SignalMessage::Error {
                    code: "expected_hello".into(),
                    message: "first frame must be hello".into(),
                },
            )
            .await;
            return;
        }
    };
    let Ok(device) = authenticate_device(&state, &token, Some(&device_id)).await else {
        state.blocker.record_failure(addr.ip());
        let _ = send(
            &mut socket,
            &SignalMessage::Error {
                code: "unauthorized".into(),
                message: "unknown device or bad token".into(),
            },
        )
        .await;
        return;
    };
    let device_type = parse_device_type(&device.device_type);

    let session_id = new_id();
    let mut inbox = state.hub.connect(&device_id, &session_id);
    if !send(
        &mut socket,
        &SignalMessage::HelloAck {
            session_id: session_id.clone(),
            observed_addr: addr.to_string(),
            reflector_ports: state.config.reflector_ports.clone(),
        },
    )
    .await
    {
        state.hub.disconnect(&device_id, &session_id);
        return;
    }
    tracing::debug!("signaling session open");
    broadcast_presence(&state, &device_id, device_type, true, None).await;

    // --- Main loop: fan hub messages out, route socket messages in. ---
    let mut budget = FrameBudget::new(std::time::Instant::now());
    let mut restarting = false;
    loop {
        tokio::select! {
            () = stopping(&mut shutdown) => {
                restarting = true;
                break;
            }
            outbound = inbox.recv() => {
                match outbound {
                    // Channel closed means a newer connection replaced us.
                    None => break,
                    Some(message) => {
                        if !send(&mut socket, &message).await {
                            break;
                        }
                    }
                }
            }
            inbound = socket.recv() => {
                let Some(Ok(frame)) = inbound else { break };
                let Message::Text(text) = frame else { continue };
                match budget.admit(std::time::Instant::now()) {
                    Admission::Allow => {}
                    Admission::Drop => continue,
                    Admission::Close => break,
                }
                let Ok(message) = serde_json::from_str::<SignalMessage>(&text) else {
                    let _ = send(&mut socket, &SignalMessage::Error {
                        code: "bad_message".into(),
                        message: "unparseable signal message".into(),
                    }).await;
                    continue;
                };
                match message {
                    SignalMessage::Ping { seq } => {
                        if !send(&mut socket, &SignalMessage::Pong { seq }).await {
                            break;
                        }
                    }
                    SignalMessage::Signal { to, payload, .. } => {
                        if peers(&state, &device_id, Some(&to)).await.is_empty() {
                            let _ = send(&mut socket, &SignalMessage::Error {
                                code: "not_swarm_mates".into(),
                                message: "target device does not share a swarm with you".into(),
                            }).await;
                            continue;
                        }
                        let delivered = state.hub.send_to(&to, SignalMessage::Signal {
                            from: Some(device_id.clone()),
                            to: to.clone(),
                            payload,
                        });
                        if !delivered {
                            let _ = send(&mut socket, &SignalMessage::Error {
                                code: "peer_offline".into(),
                                message: format!("device {to} has no live signaling session"),
                            }).await;
                        }
                    }
                    // A device may push presence to update its streaming
                    // status; identity fields are overridden server-side.
                    SignalMessage::Presence { streaming, .. } => {
                        broadcast_presence(&state, &device_id, device_type, true, streaming).await;
                    }
                    SignalMessage::WebsiteReady { server_id } if server_id.len() == 32 => {
                        state.hub.website_ready(&device_id, &session_id, server_id);
                    }
                    SignalMessage::WebsiteReply { request_id, result } => {
                        state.hub.website_reply(&device_id, &session_id, &request_id, result);
                    }
                    SignalMessage::Bye {} => break,
                    // hello twice, acks, pongs, errors from clients: ignore.
                    _ => {}
                }
            }
        }
    }

    state.hub.disconnect(&device_id, &session_id);
    if restarting {
        close_for_restart(socket).await;
    }
    let _ = sqlx::query("UPDATE devices SET last_seen_at = $1 WHERE id = $2")
        .bind(now())
        .bind(&device_id)
        .execute(&state.db)
        .await;
    tracing::debug!("signaling session closed");
    // On shutdown every session is closing and clients reconnect, so telling
    // swarm-mates this device went offline would only be misleading.
    if !restarting {
        broadcast_presence(&state, &device_id, device_type, false, None).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_flooding_session_is_ignored_then_closed_and_recovers_next_window() {
        let start = Instant::now();
        let mut budget = FrameBudget::new(start);
        let outcomes: Vec<_> = (0..FRAME_BUDGET * FRAME_DISCONNECT_FACTOR + 1)
            .map(|_| budget.admit(start))
            .collect();
        assert!(outcomes[..FRAME_BUDGET as usize]
            .iter()
            .all(|o| *o == Admission::Allow));
        assert!(outcomes[FRAME_BUDGET as usize..outcomes.len() - 1]
            .iter()
            .all(|o| *o == Admission::Drop));
        assert_eq!(outcomes.last(), Some(&Admission::Close));
        assert_eq!(
            budget.admit(start + FRAME_WINDOW + Duration::from_millis(1)),
            Admission::Allow
        );
    }

    #[test]
    fn ordinary_signaling_traffic_is_never_limited() {
        let start = Instant::now();
        let mut budget = FrameBudget::new(start);
        for second in 0..60 {
            let at = start + Duration::from_secs(second);
            assert_eq!(budget.admit(at), Admission::Allow);
        }
    }
}

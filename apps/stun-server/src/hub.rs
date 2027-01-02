//! In-memory signaling hub: which devices hold a live WSS session, and a
//! sender handle to push messages to each. Swarm-membership checks stay in
//! the route layer (they need the database); the hub is pure connection
//! bookkeeping.

use crate::security::new_id;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swarm_core::signal::{SignalMessage, WebsiteOperation, WebsiteResult};
use tokio::sync::{mpsc, oneshot, watch};

/// How long the website waits for a media server's answer.
const WEBSITE_ANSWER: Duration = Duration::from_secs(4);

/// Most undelivered messages one device's session may hold. A session that
/// does not drain (a stalled TV, or a peer flooding it) loses new messages
/// instead of growing the server's memory without limit.
pub const INBOX_CAPACITY: usize = 256;

pub struct Hub {
    inner: Mutex<HashMap<String, Connected>>,
    /// Where a Roku reaches each media server away from home.
    pub roku: crate::routes::roku::Addresses,
    route_hints: Mutex<HashMap<String, (String, Instant)>>,
    /// Turns true once, when the process is asked to stop. Every WebSocket
    /// session holds a receiver until it has closed.
    shutdown: watch::Sender<bool>,
}

struct Connected {
    session_id: String,
    sender: mpsc::Sender<SignalMessage>,
    /// The registration this media server answers website questions for.
    /// `None` for every other device and for servers too old to be asked.
    website_server: Option<String>,
    requests: HashMap<String, oneshot::Sender<WebsiteResult>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            roku: Default::default(),
            route_hints: Mutex::new(HashMap::new()),
            shutdown: watch::Sender::new(false),
        }
    }

    /// A session's view of shutdown. Hold it for as long as the socket is
    /// open: [`Hub::sessions_closed`] waits for every one to be dropped.
    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// Ask every WebSocket session, including ones opened later, to close.
    pub fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Resolves once no session holds a shutdown signal.
    pub async fn sessions_closed(&self) {
        self.shutdown.closed().await;
    }

    /// Register a device connection. A newer connection replaces an older one
    /// (the old receiver drops, ending its socket task).
    pub fn connect(&self, device_id: &str, session_id: &str) -> mpsc::Receiver<SignalMessage> {
        let (tx, rx) = mpsc::channel(INBOX_CAPACITY);
        self.inner.lock().unwrap().insert(
            device_id.to_string(),
            Connected {
                session_id: session_id.to_string(),
                sender: tx,
                website_server: None,
                requests: HashMap::new(),
            },
        );
        rx
    }

    /// Remove the connection, but only if it is still the one identified by
    /// `session_id` — a reconnect that already replaced us must not be torn
    /// down by the old socket's cleanup.
    pub fn disconnect(&self, device_id: &str, session_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .get(device_id)
            .is_some_and(|c| c.session_id == session_id)
        {
            inner.remove(device_id);
        }
    }

    pub fn is_online(&self, device_id: &str) -> bool {
        self.inner.lock().unwrap().contains_key(device_id)
    }

    /// This session can answer questions for `server_id`. Nothing is asked
    /// unless that id belongs to a server this device owns; see `pairing.rs`.
    pub fn website_ready(&self, device: &str, session: &str, server_id: String) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(c) = inner.get_mut(device).filter(|c| c.session_id == session) {
            if c.website_server.as_ref() != Some(&server_id) {
                c.requests.clear();
                c.website_server = Some(server_id);
            }
        }
    }

    pub fn supports_website(&self, device: &str, server: &str) -> bool {
        self.inner
            .lock()
            .unwrap()
            .get(device)
            .is_some_and(|c| c.website_server.as_deref() == Some(server))
    }

    pub fn website_reply(&self, device: &str, session: &str, id: &str, result: WebsiteResult) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(c) = inner.get_mut(device).filter(|c| c.session_id == session) {
            if let Some(reply) = c.requests.remove(id) {
                let _ = reply.send(result);
            }
        }
    }

    /// Ask a media server something and wait a few seconds for its answer.
    /// `None` when it is offline, too old, busy or silent.
    pub async fn ask(
        &self,
        device: &str,
        server: &str,
        operation: WebsiteOperation,
    ) -> Option<WebsiteResult> {
        let request_id = new_id();
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            let connected = inner.get_mut(device)?;
            if connected.website_server.as_deref() != Some(server) {
                return None;
            }
            connected.requests.retain(|_, reply| !reply.is_closed());
            if connected.requests.len() >= 16 {
                return None;
            }
            connected
                .sender
                .try_send(SignalMessage::WebsiteRequest {
                    request_id: request_id.clone(),
                    server_id: server.into(),
                    operation,
                })
                .ok()?;
            connected.requests.insert(request_id, tx);
        }
        tokio::time::timeout(WEBSITE_ANSWER, rx).await.ok()?.ok()
    }

    /// Keep only the latest connectable address in memory. Clients refresh
    /// it via the existing roster metadata API.
    pub fn set_peer_addr(&self, device: &str, address: Option<&str>) {
        let mut hints = self.route_hints.lock().unwrap();
        let Some(address) = address.filter(|value| !value.is_empty()) else {
            hints.remove(device);
            return;
        };
        let now = Instant::now();
        hints.retain(|_, (_, expiry)| *expiry > now);
        if hints.len() < 10_000 || hints.contains_key(device) {
            hints.insert(
                device.to_owned(),
                (address.to_owned(), now + Duration::from_secs(120)),
            );
        }
    }

    pub fn peer_addr(&self, device: &str) -> Option<String> {
        let mut hints = self.route_hints.lock().unwrap();
        match hints.get(device) {
            Some((address, expiry)) if *expiry > Instant::now() => Some(address.clone()),
            _ => {
                hints.remove(device);
                None
            }
        }
    }

    /// Push a message to a connected device. Returns false if it is offline,
    /// its channel already closed, or its inbox is full (the message is
    /// dropped rather than queued).
    pub fn send_to(&self, device_id: &str, message: SignalMessage) -> bool {
        let inner = self.inner.lock().unwrap();
        match inner.get(device_id) {
            Some(connected) => connected.sender.try_send(message).is_ok(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_stale_disconnect() {
        let hub = Hub::new();
        let _rx1 = hub.connect("dev", "s1");
        let _rx2 = hub.connect("dev", "s2"); // reconnect replaces s1
        hub.disconnect("dev", "s1"); // stale cleanup must be a no-op
        assert!(hub.is_online("dev"));
        hub.disconnect("dev", "s2");
        assert!(!hub.is_online("dev"));
    }

    #[test]
    fn a_flooded_inbox_drops_messages_instead_of_growing() {
        let hub = Hub::new();
        let mut rx = hub.connect("tv", "s1");
        let accepted = (0..INBOX_CAPACITY * 4)
            .filter(|seq| hub.send_to("tv", SignalMessage::Ping { seq: *seq as u64 }))
            .count();
        assert_eq!(accepted, INBOX_CAPACITY);
        // The oldest messages are intact, and draining makes room again.
        assert!(matches!(rx.try_recv(), Ok(SignalMessage::Ping { seq: 0 })));
        assert!(hub.send_to("tv", SignalMessage::Ping { seq: 1 }));
    }

    #[test]
    fn send_to_offline_is_false() {
        let hub = Hub::new();
        assert!(!hub.send_to("nobody", SignalMessage::Ping { seq: 1 }));
    }
}

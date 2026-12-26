//! One running client: the device's identity, its connections to servers, the
//! signaling session, and the proxy a player reads through.

use crate::error::Failure;
use crate::network::{self, NetworkCheck, NetworkStatus, ServiceUrl};
use crate::signaling::{OpenSession, SessionConfig, Signaling, SignalingEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use swarm_core::peer::{PeerRequest, PeerResponseHeader};
use swarm_p2p::endpoint::{check_identity, connect, send_request};
use swarm_p2p::identity::{DeviceIdentity, IdentityPem};
use swarm_p2p::proxy::{is_url_safe_id, LoopbackProxy, PeerRoutes, ProxyCheck};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// A server on this network answers in milliseconds. This leaves room for a
/// lost packet or a radio waking up, and gets on to other routes soon enough
/// when the phone is somewhere else.
const LAN_TIMEOUT: Duration = Duration::from_secs(3);
/// A server that has just started can take a while over its first answer.
const FIRST_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// After a network change, how long an existing connection gets to prove it
/// survived. Reconnecting needlessly is cheap; keeping a dead one is not.
const STILL_ALIVE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the proxy holds a player's request while a server reconnects.
const RECONNECT_WAIT: Duration = Duration::from_secs(20);
/// A catalog of tens of thousands of titles is a few megabytes. Media goes
/// through the proxy and is never held in memory.
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

/// A device identity for the app to keep in the Keychain.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// PEM.
    pub certificate: String,
    /// PEM (PKCS #8).
    pub private_key: String,
    /// Lowercase hex SHA-256 of the certificate.
    pub fingerprint: String,
}

impl Identity {
    pub fn create() -> Result<Self, Failure> {
        const FAILED: Failure = Failure::invalid("could not create an identity");
        let pem = IdentityPem::generate().map_err(|_| FAILED)?;
        let fingerprint = pem.load().map_err(|_| FAILED)?.fingerprint;
        Ok(Self {
            certificate: pem.certificate,
            private_key: pem.private_key,
            fingerprint,
        })
    }

    fn load(self) -> Result<DeviceIdentity, Failure> {
        const UNUSABLE: Failure = Failure::invalid("the stored identity is damaged");
        let pem = IdentityPem {
            certificate: self.certificate,
            private_key: self.private_key,
        };
        let identity = pem.load().map_err(|_| UNUSABLE)?;
        check_identity(&identity).map_err(|_| UNUSABLE)?;
        if !identity.fingerprint.eq_ignore_ascii_case(&self.fingerprint) {
            return Err(UNUSABLE);
        }
        Ok(identity)
    }
}

/// Which server to connect to, and how it may be reached.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub server_id: String,
    /// The pinned SHA-256 fingerprint of the server's certificate.
    pub fingerprint: String,
    /// `ip:port` or `host:port` on this network, if known.
    #[serde(default)]
    pub lan_address: Option<String>,
    /// Whether to go through the SWARM service when the LAN address is
    /// missing or does not answer.
    pub allow_punch: bool,
}

impl Target {
    fn checked(mut self) -> Result<Self, Failure> {
        if !is_url_safe_id(&self.server_id) {
            return Err(Failure::invalid("invalid server id"));
        }
        self.fingerprint.make_ascii_lowercase();
        let is_sha256 =
            self.fingerprint.len() == 64 && self.fingerprint.bytes().all(|b| b.is_ascii_hexdigit());
        if !is_sha256 {
            return Err(Failure::invalid("invalid server fingerprint"));
        }
        if self.lan_address.is_none() && !self.allow_punch {
            return Err(Failure::invalid("no way to reach the server was given"));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Lan,
    Forwarded,
    Punched,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connected {
    pub server_id: String,
    pub route: Route,
}

/// What [`Client::network_changed`] found and did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkReport {
    pub proxy: ProxyState,
    pub servers: Vec<ServerReport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyState {
    Ok,
    /// It had stopped and is back. Another app may have had its port meanwhile,
    /// so port and secret are new. URLs handed out before open nothing: ask for
    /// every one again.
    Moved,
    /// It is not running. Check again, which moves it.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerReport {
    pub server_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

#[derive(Clone)]
enum Link {
    /// Not known to work right now, but someone is on it.
    Connecting,
    Up(quinn::Connection, Route),
    Down,
}

struct Server {
    target: Mutex<Target>,
    link: watch::Sender<Link>,
    /// Held for as long as one attempt to (re)connect takes.
    attempt: tokio::sync::Mutex<()>,
    /// Whether a network change should bring it back: it has worked before,
    /// and has not shown the wrong certificate since.
    restore: AtomicBool,
    removed: CancellationToken,
}

pub(crate) struct Attempt {
    server: Arc<Server>,
    target: Target,
}

/// Every server the app has asked for and not disconnected from.
#[derive(Default)]
struct Servers(Mutex<HashMap<String, Arc<Server>>>);

pub struct Client {
    identity: DeviceIdentity,
    servers: Arc<Servers>,
    proxy: LoopbackProxy<Servers>,
    signaling: Mutex<Option<Arc<Signaling>>>,
    has_network: fn() -> bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// Loads the identity and starts the proxy. Needs a Tokio runtime.
    pub fn start(identity: Identity) -> Result<Self, Failure> {
        Self::start_with(identity, network::has_usable_network)
    }

    /// [`Self::start`] with another way to tell whether there is a network.
    pub fn start_with(identity: Identity, has_network: fn() -> bool) -> Result<Self, Failure> {
        // rustls picks a provider by itself only while exactly one is compiled
        // in, which another dependency of an app could change.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let servers = Arc::new(Servers::default());
        Ok(Self {
            identity: identity.load()?,
            proxy: LoopbackProxy::start(Arc::clone(&servers))
                .map_err(|_| Failure::invalid("could not start the local proxy"))?,
            servers,
            signaling: Mutex::new(None),
            has_network,
        })
    }

    /// Ends every connection. The proxy goes when the last user of this client
    /// lets go of it.
    pub fn stop(&self) {
        if let Some(signaling) = lock(&self.signaling).take() {
            signaling.stop();
        }
        for (_, server) in lock(&self.servers.0).drain() {
            server.remove();
        }
    }

    /// Runs a signaling session until it is replaced, stopped, or refused, and
    /// returns why it ended. A later call replaces an earlier session.
    pub async fn run_signaling(
        &self,
        config: SessionConfig,
        emit: impl Fn(SignalingEvent),
    ) -> Failure {
        match self.begin_signaling(config) {
            Ok(session) => session.run(emit).await,
            Err(failure) => failure,
        }
    }

    /// The part of [`Self::run_signaling`] that takes no time. From here on
    /// [`Self::connect`] waits for this session, and an earlier one is over.
    pub(crate) fn begin_signaling(&self, config: SessionConfig) -> Result<OpenSession, Failure> {
        let signaling = Arc::new(Signaling::new(config, self.has_network)?);
        if let Some(previous) = lock(&self.signaling).replace(Arc::clone(&signaling)) {
            previous.stop();
        }
        Ok(OpenSession(signaling))
    }

    /// Connects to a server, or confirms the connection it already has. Calling
    /// it again after a connection was lost reconnects under the same URLs.
    pub async fn connect(&self, target: Target) -> Result<Connected, Failure> {
        self.finish_connect(self.begin_connect(target)?).await
    }

    /// The part of [`Self::connect`] that takes no time. From here on
    /// [`Self::disconnect`] cancels the attempt.
    pub(crate) fn begin_connect(&self, target: Target) -> Result<Attempt, Failure> {
        let target = target.checked()?;
        let server = self.servers.entry(&target);
        Ok(Attempt { server, target })
    }

    pub(crate) async fn finish_connect(&self, attempt: Attempt) -> Result<Connected, Failure> {
        let Attempt { server, target } = attempt;
        let server_id = target.server_id.clone();
        let route = self.establish(&server, target).await?;
        Ok(Connected { server_id, route })
    }

    /// Makes `server` reachable: keeps its connection if that still answers,
    /// otherwise opens another.
    async fn establish(&self, server: &Server, target: Target) -> Result<Route, Failure> {
        let _attempt = server.attempt.lock().await;
        let old = lock(&server.target).clone();
        let same_server = old.fingerprint == target.fingerprint;
        *lock(&server.target) = target.clone();
        // If the caller gives up half way, the proxy must not be left waiting.
        let mut link = SetOnDrop {
            link: &server.link,
            value: server.link.send_replace(Link::Connecting),
        };
        let previous = link.value.clone();
        let attempt = async {
            if let Link::Up(connection, route) = &previous {
                let limit = STILL_ALIVE_TIMEOUT;
                let suits = same_server
                    && match route {
                        Route::Lan => old.lan_address == target.lan_address,
                        _ => {
                            target.allow_punch
                                && (target.lan_address.is_none()
                                    || old.lan_address == target.lan_address)
                        }
                    };
                if suits && self.confirm(connection, limit).await.is_ok() {
                    return Ok(*route);
                }
                connection.close(0u32.into(), b"replaced");
            }
            link.value = Link::Down;
            let (connection, route) = self.dial(&target).await?;
            link.value = Link::Up(connection, route);
            Ok(route)
        };
        let result = tokio::select! {
            biased;
            _ = server.removed.cancelled() => Err(Failure::CANCELLED),
            result = attempt => result,
        };
        if server.removed.is_cancelled() {
            for link in [&previous, &link.value] {
                link.close();
            }
            link.value = Link::Down;
            return Err(Failure::CANCELLED);
        }
        match result {
            Ok(_) => server.restore.store(true, Ordering::SeqCst),
            Err(Failure::IDENTITY_MISMATCH) => server.restore.store(false, Ordering::SeqCst),
            Err(_) => {}
        }
        result.map_err(|failure| failure.or_offline(self.has_network))
    }

    async fn dial(&self, target: &Target) -> Result<(quinn::Connection, Route), Failure> {
        if let Some(address) = &target.lan_address {
            match self.dial_lan(address, &target.fingerprint).await {
                Ok(connection) => return Ok((connection, Route::Lan)),
                // The wrong certificate, or a server that refuses this device.
                // Another route leads to the same place.
                Err(Some(failure)) => return Err(failure),
                Err(None) => {}
            }
        }
        if !target.allow_punch {
            return Err(Failure::SERVER_OFFLINE);
        }
        let (connection, route) = self.dial_through_service(target).await?;
        match self.confirm(&connection, FIRST_ANSWER_TIMEOUT).await {
            Ok(()) => Ok((connection, route)),
            Err(failure) => Err(failure.unwrap_or(Failure::NETWORK_BLOCKED)),
        }
    }

    async fn dial_through_service(
        &self,
        target: &Target,
    ) -> Result<(quinn::Connection, Route), Failure> {
        let current = || lock(&self.signaling).clone();
        let mut signaling = current().ok_or(Failure::SIGNALING_NOT_OPEN)?;
        loop {
            let dialed = signaling.dial(&self.identity, target).await;
            // The app may have opened another session in place of this one.
            let newer = current().filter(|newer| !Arc::ptr_eq(newer, &signaling));
            match (&dialed, newer) {
                (Err(Failure::SIGNALING_NOT_OPEN), Some(newer)) => signaling = newer,
                _ => return dialed,
            }
        }
    }

    /// `Err(None)` is a network reason, which leaves other routes worth trying.
    async fn dial_lan(
        &self,
        address: &str,
        fingerprint: &str,
    ) -> Result<quinn::Connection, Option<Failure>> {
        let dial = async {
            let resolved = tokio::net::lookup_host(address).await.map_err(|_| None)?;
            let mut addresses: Vec<SocketAddr> = resolved.collect();
            addresses.sort_by_key(SocketAddr::is_ipv6);
            let mut failure = None;
            for address in addresses {
                match connect(address, &self.identity, fingerprint).await {
                    Ok(connection) => return Ok(connection),
                    Err(error) => failure = Failure::from_dial(&error),
                }
                if failure.is_some() {
                    break;
                }
            }
            Err(failure)
        };
        let connection = tokio::time::timeout(LAN_TIMEOUT, dial)
            .await
            .map_err(|_| None)??;
        self.confirm(&connection, FIRST_ANSWER_TIMEOUT).await?;
        Ok(connection)
    }

    /// Asks the server something small. A server that refuses this device does
    /// so just after the handshake, so an answer is the first proof that a
    /// connection is usable. Closes a connection that is not.
    async fn confirm(
        &self,
        connection: &quinn::Connection,
        limit: Duration,
    ) -> Result<(), Option<Failure>> {
        let question = PeerRequest {
            path: "/catalog/thumbprint".into(),
            range: None,
            if_none_match: None,
            playback: None,
            error_report: None,
            like: None,
        };
        let answered = tokio::time::timeout(limit, fetch(connection, &question)).await;
        if matches!(answered, Ok(Ok(_))) {
            return Ok(());
        }
        let refused = connection
            .close_reason()
            .as_ref()
            .and_then(Failure::from_close);
        connection.close(0u32.into(), b"no answer");
        Err(refused)
    }

    pub async fn request(
        &self,
        server_id: &str,
        request: &PeerRequest,
    ) -> Result<(PeerResponseHeader, Vec<u8>), Failure> {
        let connection = match self.servers.route(server_id).await {
            swarm_p2p::proxy::Route::Connected(connection) => connection,
            _ => return Err(Failure::NOT_CONNECTED.or_offline(self.has_network)),
        };
        fetch(&connection, request)
            .await
            .map_err(|failure| failure.or_offline(self.has_network))
    }

    /// The URL a player opens for `path` on `server_id`.
    pub fn proxy_url(&self, server_id: &str, path: &str) -> Result<String, Failure> {
        self.proxy
            .url(server_id, path)
            .ok_or(Failure::invalid("invalid server id or path"))
    }

    pub async fn check_network(&self, check: NetworkCheck) -> Result<NetworkStatus, Failure> {
        let service = ServiceUrl::parse(&check.service_url)?;
        let status = network::check(&service, &check.reflector_ports)
            .await
            .map_err(|failure| failure.or_offline(self.has_network))?;
        if status == NetworkStatus::UdpBlocked && !(self.has_network)() {
            return Err(Failure::OFFLINE);
        }
        Ok(status)
    }

    /// For when the network changed or the app came back to the foreground.
    /// Checks the proxy and every connection, and restores what died.
    pub async fn network_changed(&self) -> NetworkReport {
        let proxy = match self.proxy.check().await {
            Ok(ProxyCheck::Healthy) => ProxyState::Ok,
            Ok(ProxyCheck::Moved) => ProxyState::Moved,
            Err(_) => ProxyState::Failed,
        };
        if let Some(signaling) = &*lock(&self.signaling) {
            signaling.reconnect();
        }
        let mut servers = lock(&self.servers.0).clone();
        servers.retain(|_, server| server.restore.load(Ordering::SeqCst));
        let checks = servers.into_iter().map(|(server_id, server)| async move {
            let target = lock(&server.target).clone();
            let result = self.establish(&server, target).await;
            ServerReport {
                server_id,
                route: result.ok(),
                error: result.err(),
            }
        });
        let mut servers = futures_util::future::join_all(checks).await;
        servers.sort_by(|a, b| a.server_id.cmp(&b.server_id));
        NetworkReport { proxy, servers }
    }

    pub fn disconnect(&self, server_id: &str) {
        let server = lock(&self.servers.0).remove(server_id);
        if let Some(server) = server {
            server.remove();
        }
    }
}

/// One request and its whole response.
async fn fetch(
    connection: &quinn::Connection,
    request: &PeerRequest,
) -> Result<(PeerResponseHeader, Vec<u8>), Failure> {
    let (header, mut stream) = send_request(connection, request)
        .await
        .map_err(|_| Failure::NOT_CONNECTED)?;
    if header.len > MAX_RESPONSE_BYTES {
        return Err(Failure::invalid(
            "the response is too large, read it through the proxy",
        ));
    }
    let len = header.len as usize;
    // Reading up to the end of the stream, and not just `len` bytes, is what
    // tells the server its response arrived. It frees a playback session whose
    // plan did not.
    let body = stream
        .read_to_end(len)
        .await
        .map_err(|_| Failure::NOT_CONNECTED)?;
    if body.len() != len {
        return Err(Failure::NOT_CONNECTED);
    }
    Ok((header, body))
}

impl Link {
    fn close(&self) {
        if let Link::Up(connection, _) = self {
            connection.close(0u32.into(), b"disconnected");
        }
    }
}

impl Server {
    fn remove(&self) {
        self.removed.cancel();
        self.link.borrow().close();
    }
}

impl Servers {
    fn entry(&self, target: &Target) -> Arc<Server> {
        let mut servers = lock(&self.0);
        let server = servers.entry(target.server_id.clone()).or_insert_with(|| {
            Arc::new(Server {
                target: Mutex::new(target.clone()),
                link: watch::Sender::new(Link::Down),
                attempt: tokio::sync::Mutex::new(()),
                restore: AtomicBool::new(false),
                removed: CancellationToken::new(),
            })
        });
        Arc::clone(server)
    }
}

impl PeerRoutes for Servers {
    async fn route(&self, server_id: &str) -> swarm_p2p::proxy::Route {
        use swarm_p2p::proxy::Route;
        let Some(server) = lock(&self.0).get(server_id).cloned() else {
            return Route::Unknown;
        };
        let mut link = server.link.subscribe();
        let settled = link.wait_for(|link| !matches!(link, Link::Connecting));
        let _ = tokio::time::timeout(RECONNECT_WAIT, settled).await;
        let link = server.link.borrow();
        match &*link {
            Link::Up(connection, _) if connection.close_reason().is_none() => {
                Route::Connected(connection.clone())
            }
            _ => Route::Unavailable,
        }
    }
}

struct SetOnDrop<'a> {
    link: &'a watch::Sender<Link>,
    value: Link,
}

impl Drop for SetOnDrop<'_> {
    fn drop(&mut self) {
        self.link.send_replace(self.value.clone());
    }
}

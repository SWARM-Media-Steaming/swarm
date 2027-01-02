//! HTTPS straight to this server for a Roku away from home, which cannot use
//! QUIC (issue #906).
//!
//! The only TCP listener the home router is ever asked to open. It shares
//! nothing with the listeners for the home network but the library: it has its
//! own routes (browse and play), its own sign-in (the synced device list only)
//! and its own limits, so whatever happens here cannot slow down a device at
//! home or a QUIC connection.
//!
//! One task ([`keep`]) owns all of it, in this order: claim the port on this
//! computer, ask the router to forward it, present a certificate for the
//! address that gives, have the SWARM service confirm it from outside. Only
//! then does the service tell the approved devices. The certificate comes from
//! this server's own HTTP authority, which the service hands out with the
//! address, so a Roku accepts this server and no other.

use crate::link::SwarmLinkState;
use crate::router_port::{RouterPort, RouterPortSettings, RouterPortState};
use crate::ServerCore;
use axum::extract::ConnectInfo;
use axum::{Extension, Router};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::Serialize;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swarm_media::serve::is_lan_ip;
use swarm_p2p::http_tls::{issue_http_leaf, HttpCa};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::TlsAcceptor;

/// The service forgets an address it has not confirmed for five minutes.
const RECHECK: Duration = Duration::from_secs(120);
const RETRY: Duration = Duration::from_secs(30);
/// How soon a change at the router is noticed. Costs no network traffic.
const TICK: Duration = Duration::from_secs(2);
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// Leaves are valid for 30 days.
const REISSUE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Also how long an idle connection is kept.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONNECTIONS: usize = 128;
/// What addresses no approved device has used lately may take of that.
const MAX_STRANGERS: usize = 64;
const MAX_HANDSHAKES: usize = 32;
const MAX_PER_ADDRESS: usize = 32;
const MAX_HANDSHAKES_PER_ADDRESS: usize = 16;
const MAX_FAILURES: usize = 240;
const MAX_FAILURES_PER_ADDRESS: usize = 20;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const KNOWN_FOR: Duration = Duration::from_secs(60 * 60);

/// What the owner is told in Remote access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RokuAccess {
    /// Remote access is not set up, so there is nothing to say.
    Unused,
    Off,
    Checking,
    Working,
    Unsupported,
    Blocked,
    /// The port is open, but nothing gets through from outside.
    Unreachable,
    /// Another program on this computer has the port.
    Busy,
    Failed,
}

// ---------- limits ----------

#[derive(Default)]
struct Caller {
    connections: usize,
    handshakes: usize,
    failures: Vec<Instant>,
    /// An approved device used this address.
    known: Option<Instant>,
}

impl Caller {
    fn recent_failures(&mut self, now: Instant) -> usize {
        self.failures
            .retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
        self.failures.len()
    }

    fn is_known(&self, now: Instant) -> bool {
        self.known
            .is_some_and(|at| now.duration_since(at) < KNOWN_FOR)
    }
}

#[derive(Default)]
struct Counts {
    total: Caller,
    strangers: usize,
    callers: HashMap<IpAddr, Caller>,
}

/// Who may connect. A flood from strangers never uses up what the addresses of
/// approved devices need.
#[derive(Default)]
pub(crate) struct Limits(Mutex<Counts>);

/// A router that puts its own address on everything it forwards hides who is
/// calling, so only the totals apply then.
fn address_of(ip: IpAddr) -> Option<IpAddr> {
    Some(ip.to_canonical()).filter(|ip| !is_lan_ip(*ip))
}

impl Limits {
    fn admit(self: &Arc<Self>, ip: IpAddr, now: Instant) -> Option<Permit> {
        let address = address_of(ip);
        let mut counts = self.0.lock().unwrap();
        let counts = &mut *counts;
        // Nothing is kept about an address longer than it matters.
        counts.callers.retain(|_, caller| {
            caller.connections > 0 || caller.is_known(now) || caller.recent_failures(now) > 0
        });
        let known = address
            .and_then(|address| counts.callers.get(&address))
            .is_some_and(|caller| caller.is_known(now));
        if counts.total.connections >= MAX_CONNECTIONS
            || (!known
                && (counts.strangers >= MAX_STRANGERS
                    || counts.total.handshakes >= MAX_HANDSHAKES
                    || counts.total.recent_failures(now) >= MAX_FAILURES))
        {
            return None;
        }
        if let Some(address) = address {
            let caller = counts.callers.entry(address).or_default();
            if caller.connections >= MAX_PER_ADDRESS
                || caller.handshakes >= MAX_HANDSHAKES_PER_ADDRESS
                || caller.recent_failures(now) >= MAX_FAILURES_PER_ADDRESS
            {
                return None;
            }
            caller.connections += 1;
            caller.handshakes += 1;
        }
        counts.total.connections += 1;
        counts.total.handshakes += 1;
        counts.strangers += usize::from(!known);
        Some(Permit {
            limits: Arc::clone(self),
            address,
            stranger: !known,
            shaking_hands: true,
        })
    }

    pub(crate) fn sign_in_failed(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut counts = self.0.lock().unwrap();
        // The list stays as short as the limit, however many fail.
        if counts.total.recent_failures(now) < MAX_FAILURES {
            counts.total.failures.push(now);
        }
        if let Some(caller) = address_of(ip).and_then(|ip| counts.callers.get_mut(&ip)) {
            if caller.recent_failures(now) < MAX_FAILURES_PER_ADDRESS {
                caller.failures.push(now);
            }
        }
    }

    pub(crate) fn signed_in(&self, ip: IpAddr) {
        let mut counts = self.0.lock().unwrap();
        if let Some(caller) = address_of(ip).and_then(|ip| counts.callers.get_mut(&ip)) {
            caller.known = Some(Instant::now());
        }
    }
}

/// One connection's place, given back when it is dropped.
struct Permit {
    limits: Arc<Limits>,
    address: Option<IpAddr>,
    stranger: bool,
    shaking_hands: bool,
}

impl Permit {
    fn handshake_done(&mut self) {
        if !std::mem::take(&mut self.shaking_hands) {
            return;
        }
        let mut counts = self.limits.0.lock().unwrap();
        counts.total.handshakes -= 1;
        if let Some(caller) = self.address.and_then(|ip| counts.callers.get_mut(&ip)) {
            caller.handshakes -= 1;
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.handshake_done();
        let mut counts = self.limits.0.lock().unwrap();
        counts.total.connections -= 1;
        counts.strangers -= usize::from(self.stranger);
        if let Some(caller) = self.address.and_then(|ip| counts.callers.get_mut(&ip)) {
            caller.connections -= 1;
        }
    }
}

// ---------- the listener ----------

struct Certificate {
    ip: Ipv4Addr,
    issued: Instant,
}

/// Ends, with every connection it accepted, when dropped.
struct Listener {
    task: JoinHandle<()>,
    tls: watch::Sender<Option<Arc<ServerConfig>>>,
    certificate: Option<Certificate>,
    _open: watch::Sender<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listener {
    async fn bind(port: u16, app: Router, limits: Arc<Limits>) -> std::io::Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
        let (tls, tls_rx) = watch::channel(None);
        let (open, open_rx) = watch::channel(());
        Ok(Self {
            task: tokio::spawn(accept(socket, tls_rx, app, limits, open_rx)),
            tls,
            certificate: None,
            _open: open,
        })
    }

    /// Presents a certificate for `ip` from now on.
    fn certify(&mut self, ca: &HttpCa, ip: Ipv4Addr) -> Result<(), String> {
        let current = self.certificate.as_ref();
        if current.is_some_and(|have| have.ip == ip && have.issued.elapsed() < REISSUE) {
            return Ok(());
        }
        let leaf = issue_http_leaf(ca, vec![ip.to_string()]).map_err(|err| err.to_string())?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map(|builder| builder.with_no_client_auth())
            .and_then(|builder| builder.with_single_cert(vec![leaf.cert_der], leaf.key_der))
            .map_err(|err| err.to_string())?;
        self.tls.send_replace(Some(Arc::new(config)));
        self.certificate = Some(Certificate {
            ip,
            issued: Instant::now(),
        });
        Ok(())
    }
}

async fn accept(
    socket: TcpListener,
    tls: watch::Receiver<Option<Arc<ServerConfig>>>,
    app: Router,
    limits: Arc<Limits>,
    open: watch::Receiver<()>,
) {
    loop {
        let (stream, caller) = match socket.accept().await {
            Ok(accepted) => accepted,
            Err(err) => {
                // Out of file handles, or the caller was gone already.
                tracing::debug!(%err, "could not accept a connection from outside");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(config) = tls.borrow().clone() else {
            continue;
        };
        let Some(permit) = limits.admit(caller.ip(), Instant::now()) else {
            continue;
        };
        let app = app.clone().layer(Extension(ConnectInfo(caller)));
        let mut open = open.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = serve(stream, TlsAcceptor::from(config), app, permit) => {}
                // Only ever ends: nothing is sent.
                _ = open.changed() => {}
            }
        });
    }
}

async fn serve(stream: TcpStream, tls: TlsAcceptor, app: Router, mut permit: Permit) {
    let _ = stream.set_nodelay(true);
    let Ok(Ok(stream)) = timeout(HANDSHAKE_TIMEOUT, tls.accept(stream)).await else {
        return;
    };
    permit.handshake_done();
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .max_buf_size(16 * 1024)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app))
        .await;
}

// ---------- keeping it reachable ----------

pub(crate) struct Remote {
    port: u16,
    router: RouterPort,
    settings: Mutex<Option<RouterPortSettings>>,
    limits: Arc<Limits>,
    state: watch::Sender<RokuAccess>,
    wake: Notify,
    /// Set while the address must not be published, whatever a check says.
    withdrawn: AtomicBool,
    /// One conversation with the service at a time, so that a late answer
    /// cannot publish an address again after it was withdrawn.
    asking: tokio::sync::Mutex<()>,
    /// Something changed that makes the last check worthless.
    stale: AtomicBool,
}

impl Remote {
    pub(crate) fn new(port: u16, router: RouterPort) -> Self {
        Self {
            port,
            router,
            settings: Mutex::new(None),
            limits: Arc::default(),
            state: watch::Sender::new(RokuAccess::Unused),
            wake: Notify::new(),
            withdrawn: AtomicBool::new(false),
            asking: Default::default(),
            stale: AtomicBool::new(false),
        }
    }

    pub(crate) fn configure(&self, settings: RouterPortSettings) {
        *self.settings.lock().unwrap() = Some(settings);
        self.wake.notify_one();
    }

    pub(crate) fn state(&self) -> RokuAccess {
        *self.state.borrow()
    }

    pub(crate) fn set_reflector(&self, reflector: Option<SocketAddr>) {
        self.router.set_reflector(reflector);
        self.recheck();
    }

    /// The network or the connection to the service changed.
    pub(crate) fn network_changed(&self) {
        self.router.wake();
        self.recheck();
    }

    fn recheck(&self) {
        self.stale.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    /// Acts on a stopped or resumed server now.
    pub(crate) fn notice(&self) {
        self.wake.notify_one();
    }

    fn show(&self, state: RokuAccess) {
        if self.state.send_replace(state) != state {
            tracing::info!(?state, "Roku access away from home");
        }
    }

    /// Takes the address back from the service and keeps it back until
    /// [`Self::allow`].
    pub(crate) async fn withdraw(&self, core: &ServerCore) {
        self.withdrawn.store(true, Ordering::SeqCst);
        let _asking = self.asking.lock().await;
        let _ = self.ask(core, None).await;
    }

    pub(crate) fn allow(&self) {
        self.withdrawn.store(false, Ordering::SeqCst);
        self.recheck();
    }

    pub(crate) async fn shutdown(&self, core: &ServerCore) {
        tokio::join!(self.router.shutdown(), self.withdraw(core));
    }

    /// Has the service check `address` and publish it if that works, or
    /// withdraw the one it has. `None` when the service gave no answer.
    async fn ask(&self, core: &ServerCore, address: Option<SocketAddrV4>) -> Option<bool> {
        let (client, token) = {
            let stun = core.stun.lock().await;
            let context = stun.as_ref()?;
            (context.client.clone(), context.access_token.clone())
        };
        let ca = core.http_ca.as_deref().map(|ca| ca.cert_pem.as_str());
        let request = client.publish_roku_address(&token, address, ca);
        match timeout(CHECK_TIMEOUT, request).await {
            Ok(Ok(verified)) => Some(verified),
            Ok(Err(err)) => {
                tracing::debug!(%err, "the service did not check the address for Roku");
                None
            }
            Err(_) => None,
        }
    }

    async fn publish(&self, core: &ServerCore, address: SocketAddrV4) -> Option<bool> {
        let _asking = self.asking.lock().await;
        if self.withdrawn.load(Ordering::SeqCst) {
            return None;
        }
        self.ask(core, Some(address)).await
    }

    fn wanted(&self, core: &ServerCore) -> Result<RouterPortSettings, RokuAccess> {
        let linked = core.link_status.borrow().state != SwarmLinkState::NotLinked;
        let settings = *self.settings.lock().unwrap();
        let settings = settings
            .filter(|_| linked && core.is_serving() && !self.withdrawn.load(Ordering::SeqCst))
            .ok_or(RokuAccess::Unused)?;
        if settings.automatic || settings.manual_port.is_some() {
            Ok(settings)
        } else {
            Err(RokuAccess::Off)
        }
    }
}

#[derive(Default)]
struct Keeper {
    listener: Option<Listener>,
    /// The address last asked about, when, and whether it worked.
    checked: Option<(SocketAddrV4, Instant, Option<bool>)>,
}

impl Keeper {
    async fn step(&mut self, core: &ServerCore) -> RokuAccess {
        let remote = &core.roku_https;
        let address = match self.open(core).await {
            Ok(address) => address,
            Err((state, close)) => {
                if close {
                    self.listener = None;
                    remote.router.disable();
                }
                if self.checked.take().is_some() {
                    let _asking = remote.asking.lock().await;
                    let _ = remote.ask(core, None).await;
                }
                return state;
            }
        };
        let stale = remote.stale.swap(false, Ordering::SeqCst);
        let previous = self.checked.filter(|(checked, ..)| *checked == address);
        let due = previous.is_none_or(|(_, at, verified)| {
            let wait = if verified == Some(true) {
                RECHECK
            } else {
                RETRY
            };
            stale || at.elapsed() >= wait
        });
        if due {
            let verified = remote.publish(core, address).await;
            // No answer says nothing about an address that worked before.
            let verified = verified.or(previous.and_then(|(.., verified)| verified));
            self.checked = Some((address, Instant::now(), verified));
        }
        match self.checked.and_then(|(.., verified)| verified) {
            Some(true) => RokuAccess::Working,
            Some(false) => RokuAccess::Unreachable,
            None => RokuAccess::Checking,
        }
    }

    /// Gets as far as an address worth checking. Otherwise says why not, and
    /// whether that means closing everything.
    async fn open(&mut self, core: &ServerCore) -> Result<SocketAddrV4, (RokuAccess, bool)> {
        let remote = &core.roku_https;
        let settings = remote.wanted(core).map_err(|state| (state, true))?;
        let ca = core.http_ca.as_deref().ok_or((RokuAccess::Failed, true))?;
        if self
            .listener
            .as_ref()
            .is_none_or(|live| live.task.is_finished())
        {
            // Before the router is asked, or the port could lead to whatever
            // other program has it.
            let app = core.http_media.remote_router(Arc::clone(&remote.limits));
            let bound = Listener::bind(remote.port, app, Arc::clone(&remote.limits)).await;
            self.listener = Some(bound.map_err(|err| {
                tracing::warn!(%err, port = remote.port, "could not listen for Roku away from home");
                let busy = err.kind() == std::io::ErrorKind::AddrInUse;
                (if busy { RokuAccess::Busy } else { RokuAccess::Failed }, true)
            })?);
        }
        remote.router.configure(settings);
        let address = remote.router.forwarded().ok_or_else(|| {
            let state = match remote.router.state() {
                RouterPortState::Unsupported => RokuAccess::Unsupported,
                RouterPortState::Blocked => RokuAccess::Blocked,
                _ => RokuAccess::Checking,
            };
            (state, false)
        })?;
        let listener = self.listener.as_mut().ok_or((RokuAccess::Failed, true))?;
        listener.certify(ca, *address.ip()).map_err(|err| {
            tracing::warn!(%err, "could not issue a certificate for Roku");
            (RokuAccess::Failed, true)
        })?;
        Ok(address)
    }
}

pub(crate) fn keep(core: &Arc<ServerCore>) {
    let weak = Arc::downgrade(core);
    tokio::spawn(async move {
        let mut keeper = Keeper::default();
        // Never holds on to the core while there is nothing to do.
        while let Some(core) = weak.upgrade() {
            let state = keeper.step(&core).await;
            core.roku_https.show(state);
            let pause = match state {
                RokuAccess::Busy | RokuAccess::Failed => RETRY,
                _ => TICK,
            };
            let _ = timeout(pause, core.roku_https.wake.notified()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strangers_are_limited_without_keeping_an_approved_device_out() {
        let now = Instant::now();
        let device: IpAddr = "203.0.113.7".parse().unwrap();
        let open = |limits: &Arc<Limits>, calls: usize, ip: fn(usize) -> String| -> Vec<Permit> {
            (0..calls)
                .filter_map(|call| limits.admit(ip(call).parse().unwrap(), now))
                .map(|mut permit| {
                    permit.handshake_done();
                    permit
                })
                .collect()
        };
        let one: fn(usize) -> String = |_| "198.51.100.1".into();
        let many: fn(usize) -> String = |i| format!("198.51.100.{i}");
        let router: fn(usize) -> String = |_| "192.168.1.1".into();

        let limits = Arc::new(Limits::default());
        drop(limits.admit(device, now).map(|permit| {
            limits.signed_in(device);
            permit
        }));
        for (case, ip, expected) in [
            ("one address", one, MAX_PER_ADDRESS),
            ("many addresses", many, MAX_STRANGERS),
            ("behind the router's own address", router, MAX_STRANGERS),
        ] {
            let held = open(&limits, 200, ip);
            assert_eq!(held.len(), expected, "{case}");
            assert!(limits.admit(device, now).is_some(), "{case}");
            drop(held);
        }

        let stuck: Vec<_> = (0..200)
            .filter_map(|i| limits.admit(many(i).parse().unwrap(), now))
            .collect();
        assert_eq!(stuck.len(), MAX_HANDSHAKES);
        assert!(limits.admit(device, now).is_some(), "unfinished handshakes");
        drop(stuck);

        let guesser = one(0).parse().unwrap();
        let held = limits.admit(guesser, now);
        for _ in 0..MAX_FAILURES_PER_ADDRESS {
            limits.sign_in_failed(guesser);
        }
        drop(held);
        assert!(limits.admit(guesser, now).is_none(), "too many guesses");
        assert!(limits.admit(many(2).parse().unwrap(), now).is_some());
        assert!(limits.admit(device, now).is_some());
        let later = Instant::now() + FAILURE_WINDOW;
        assert!(limits.admit(guesser, later).is_some(), "a minute later");
    }
}

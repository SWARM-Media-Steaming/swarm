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
//! address, so a Roku accepts this server and no other. It also names this
//! server's record at the service, which lists it for no other one.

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
use swarm_core::rest::roku_certificate_name;
use swarm_media::serve::is_lan_ip;
use swarm_p2p::http_tls::{issue_http_leaf, HttpCa};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch, Notify};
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
const MAX_PER_ADDRESS: usize = 32;
/// How many of those may be strangers: nobody has signed in on them, if their
/// handshake is over at all, or lately from their address.
const MAX_STRANGERS: usize = 64;
const MAX_STRANGERS_PER_ADDRESS: usize = 16;
/// How long a stranger may keep its place when others need it. Several round
/// trips on a slow connection.
const FAIR_CHANCE: Duration = Duration::from_secs(2);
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

/// One open connection.
struct Place {
    id: u64,
    /// `None` when the router hides who is calling.
    address: Option<IpAddr>,
    started: Instant,
    /// An approved device used the address lately.
    known: bool,
    signed_in: bool,
    /// Ends the connection when dropped.
    _open: oneshot::Sender<()>,
}

impl Place {
    fn is_stranger(&self) -> bool {
        !self.known && !self.signed_in
    }
}

#[derive(Default)]
struct Caller {
    failures: Vec<Instant>,
    /// An approved device used this address.
    known: Option<Instant>,
}

#[derive(Default)]
struct Book {
    /// The oldest one first.
    places: Vec<Place>,
    last_id: u64,
    callers: HashMap<IpAddr, Caller>,
    failures: Vec<Instant>,
    /// Somebody was turned away or had to go because of the others.
    full: Option<Instant>,
}

impl Book {
    /// Nothing is kept about an address longer than it matters.
    fn forget(&mut self, now: Instant) {
        let recent = |at: &Instant| now.duration_since(*at) < FAILURE_WINDOW;
        self.failures.retain(recent);
        self.callers.retain(|_, caller| {
            caller.failures.retain(recent);
            caller.known = caller
                .known
                .filter(|at| now.duration_since(*at) < KNOWN_FOR);
            caller.known.is_some() || !caller.failures.is_empty()
        });
    }

    fn count(&self, which: impl Fn(&Place) -> bool) -> usize {
        self.places.iter().filter(|place| which(place)).count()
    }

    /// The oldest of `which`, once it has had its chance.
    fn oldest(&self, which: impl Fn(&Place) -> bool, now: Instant) -> Option<usize> {
        let oldest = self.places.iter().position(which)?;
        let waited = now.duration_since(self.places[oldest].started);
        (waited >= FAIR_CHANCE).then_some(oldest)
    }

    /// The stranger that makes room for a caller at `address`. Whoever holds
    /// more places than the caller would gives one up at once, so it takes as
    /// many addresses as there are places to make anybody wait.
    fn stranger_to_close(&self, address: Option<IpAddr>, now: Instant) -> Option<usize> {
        let held = |address| self.count(|place| place.is_stranger() && place.address == address);
        let strangers = self.places.iter().enumerate().rev();
        let greediest = strangers
            .filter(|(_, place)| place.is_stranger())
            .map(|(index, place)| (held(place.address), index))
            .max_by_key(|(held, _)| *held);
        greediest
            .filter(|(most, _)| *most > held(address) + 1)
            .map(|(_, index)| index)
            .or_else(|| self.oldest(Place::is_stranger, now))
    }
}

/// Who may connect. At a limit, a newcomer takes the place of somebody who has
/// not signed in, so that strangers never keep an approved device out, not even
/// one on a network it was never on before.
#[derive(Default)]
pub(crate) struct Limits(Mutex<Book>);

/// A router that puts its own address on everything it forwards hides who is
/// calling, so only the totals apply then.
fn address_of(ip: IpAddr) -> Option<IpAddr> {
    Some(ip.to_canonical()).filter(|ip| !is_lan_ip(*ip))
}

impl Limits {
    /// The receiver resolves when the connection has to end.
    fn admit(
        self: &Arc<Self>,
        ip: IpAddr,
        now: Instant,
    ) -> Option<(Permit, oneshot::Receiver<()>)> {
        let address = address_of(ip);
        let mut book = self.0.lock().unwrap();
        let book = &mut *book;
        book.forget(now);
        let caller = address.and_then(|address| book.callers.get(&address));
        let known = caller.is_some_and(|caller| caller.known.is_some());
        let failed = caller.map_or(0, |caller| caller.failures.len());
        if failed >= MAX_FAILURES_PER_ADDRESS {
            return None;
        }
        // Too many wrong guesses in all: one is enough now to be turned away.
        if !known && book.failures.len() >= MAX_FAILURES && (failed > 0 || address.is_none()) {
            book.full = Some(now);
            return None;
        }

        let here = |place: &Place| address.is_some() && place.address == address;
        let waiting_here = |place: &Place| here(place) && !place.signed_in;
        let gives_way = if book.count(here) >= MAX_PER_ADDRESS
            || book.count(waiting_here) >= MAX_STRANGERS_PER_ADDRESS
        {
            Some(book.oldest(waiting_here, now)?)
        } else if book.places.len() >= MAX_CONNECTIONS
            || (!known && book.count(Place::is_stranger) >= MAX_STRANGERS)
        {
            book.full = Some(now);
            Some(book.stranger_to_close(address, now)?)
        } else {
            None
        };
        if let Some(index) = gives_way {
            book.places.remove(index);
        }

        book.last_id += 1;
        let id = book.last_id;
        let (open, closed) = oneshot::channel();
        book.places.push(Place {
            id,
            address,
            started: now,
            known,
            signed_in: false,
            _open: open,
        });
        let limits = Arc::clone(self);
        Some((
            Permit(Visitor {
                limits,
                id,
                address,
            }),
            closed,
        ))
    }

    /// Strangers take up so much that somebody may be turned away who should
    /// not be, such as the SWARM service when it checks the address.
    fn crowded(&self, now: Instant) -> bool {
        let book = self.0.lock().unwrap();
        let lately = |at: &Instant| now.duration_since(*at) < FAILURE_WINDOW;
        book.full.as_ref().is_some_and(lately)
            || book.count(Place::is_stranger) >= MAX_STRANGERS
            || book.failures.iter().filter(|at| lately(at)).count() >= MAX_FAILURES
    }
}

/// Whoever is on the other end of a connection. Comes with each request.
#[derive(Clone)]
pub(crate) struct Visitor {
    limits: Arc<Limits>,
    id: u64,
    address: Option<IpAddr>,
}

impl Visitor {
    pub(crate) fn sign_in_failed(&self) {
        let now = Instant::now();
        let mut book = self.limits.0.lock().unwrap();
        let book = &mut *book;
        book.forget(now);
        // The lists stay as short as the limits, however many fail.
        if book.failures.len() < MAX_FAILURES {
            book.failures.push(now);
        }
        if let Some(address) = self.address {
            let caller = book.callers.entry(address).or_default();
            if caller.failures.len() < MAX_FAILURES_PER_ADDRESS {
                caller.failures.push(now);
            }
        }
    }

    pub(crate) fn signed_in(&self) {
        let mut book = self.limits.0.lock().unwrap();
        for place in &mut book.places {
            place.signed_in |= place.id == self.id;
            place.known |= self.address.is_some() && place.address == self.address;
        }
        if let Some(address) = self.address {
            book.callers.entry(address).or_default().known = Some(Instant::now());
        }
    }
}

/// One connection's place, given back when it is dropped.
struct Permit(Visitor);

impl Drop for Permit {
    fn drop(&mut self) {
        let mut book = self.0.limits.0.lock().unwrap();
        book.places.retain(|place| place.id != self.0.id);
    }
}

// ---------- the listener ----------

struct Certificate {
    names: Vec<String>,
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

    /// Presents a certificate for these names from now on.
    fn certify(&mut self, ca: &HttpCa, names: Vec<String>) -> Result<(), String> {
        let current = self.certificate.as_ref();
        if current.is_some_and(|have| have.names == names && have.issued.elapsed() < REISSUE) {
            return Ok(());
        }
        let leaf = issue_http_leaf(ca, names.clone()).map_err(|err| err.to_string())?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map(|builder| builder.with_no_client_auth())
            .and_then(|builder| builder.with_single_cert(vec![leaf.cert_der], leaf.key_der))
            .map_err(|err| err.to_string())?;
        self.tls.send_replace(Some(Arc::new(config)));
        self.certificate = Some(Certificate {
            names,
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
        let Some((permit, displaced)) = limits.admit(caller.ip(), Instant::now()) else {
            continue;
        };
        let app = app
            .clone()
            .layer(Extension(permit.0.clone()))
            .layer(Extension(ConnectInfo(caller)));
        let mut open = open.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = serve(stream, TlsAcceptor::from(config), app) => {}
                // These only ever end: nothing is sent.
                _ = open.changed() => {}
                _ = displaced => {}
            }
            drop(permit);
        });
    }
}

async fn serve(stream: TcpStream, tls: TlsAcceptor, app: Router) {
    let _ = stream.set_nodelay(true);
    let Ok(Ok(stream)) = timeout(HANDSHAKE_TIMEOUT, tls.accept(stream)).await else {
        return;
    };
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
        let crowded = self.limits.crowded(Instant::now());
        let request = client.publish_roku_address(&token, address, ca, crowded);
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
            // While it is crowded, a good answer can be one from before.
            let sure = verified == Some(true) && !remote.limits.crowded(Instant::now());
            let wait = if sure { RECHECK } else { RETRY };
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
            let app = core.http_media.remote_router();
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
        let stun = core.stun.lock().await;
        let record = stun.as_ref().ok_or((RokuAccess::Checking, false))?;
        let names = vec![
            address.ip().to_string(),
            roku_certificate_name(&record.link.device_id),
        ];
        drop(stun);
        let listener = self.listener.as_mut().ok_or((RokuAccess::Failed, true))?;
        listener.certify(ca, names).map_err(|err| {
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
        let start = Instant::now();
        let later = start + FAIR_CHANCE;
        let at_home: IpAddr = "203.0.113.7".parse().unwrap();
        let on_the_road: IpAddr = "203.0.113.8".parse().unwrap();
        let hidden: IpAddr = "192.168.1.1".parse().unwrap();
        type Ip = fn(usize) -> String;
        // Who floods, how many of them get in, and who may have to wait until
        // the oldest of them has had its chance.
        let cases: [(&str, Ip, usize, &[IpAddr]); 5] = [
            ("one address", |_| "198.51.100.1".into(), 16, &[]),
            (
                "a few addresses",
                |i| format!("198.51.100.{}", i % 4),
                64,
                &[],
            ),
            (
                "many addresses",
                |i| format!("198.51.100.{i}"),
                64,
                &[on_the_road, hidden],
            ),
            (
                "the device's own network",
                |_| "203.0.113.8".into(),
                16,
                &[on_the_road],
            ),
            (
                "behind the router's own address",
                |_| "192.168.1.1".into(),
                64,
                &[hidden],
            ),
        ];
        for (case, ip, expected, waits) in cases {
            for device in [at_home, on_the_road, hidden] {
                let limits = Arc::new(Limits::default());
                let (permit, _) = limits.admit(at_home, start).unwrap();
                permit.0.signed_in();
                drop(permit);
                let flood: Vec<_> = (0..200)
                    .filter_map(|call| limits.admit(ip(call).parse().unwrap(), start))
                    .collect();
                let open = || limits.0.lock().unwrap().places.len();
                assert_eq!(open(), expected, "{case}");
                assert_eq!(limits.crowded(start), expected == MAX_STRANGERS, "{case}");

                let waits = waits.contains(&device);
                let (now, when) = if waits {
                    (later, "waits")
                } else {
                    (start, "at once")
                };
                assert_eq!(
                    limits.admit(device, start).is_none(),
                    waits,
                    "{case}: {device}"
                );
                let (permit, mut displaced) = limits.admit(device, now).unwrap_or_else(|| {
                    panic!("{case}: {device} was kept out ({when})");
                });
                permit.0.signed_in();
                // Nobody takes a place that somebody signed in on.
                let again: Vec<_> = (0..200)
                    .filter_map(|call| limits.admit(ip(call).parse().unwrap(), later))
                    .collect();
                assert!(displaced.try_recv() == Err(oneshot::error::TryRecvError::Empty));
                drop((flood, again, permit));
                assert_eq!(open(), 0, "{case}: places are given back");
            }
        }
    }

    #[test]
    fn wrong_guesses_are_limited_without_keeping_others_out() {
        let now = Instant::now();
        let limits = Arc::new(Limits::default());
        let guess = |ip: &str| {
            let permit = limits
                .admit(ip.parse().unwrap(), now)
                .map(|(permit, _)| permit);
            permit.map(|permit| permit.0.sign_in_failed()).is_some()
        };
        let guesses = (0..100).filter(|_| guess("198.51.100.1")).count();
        assert_eq!(guesses, MAX_FAILURES_PER_ADDRESS);
        let guesses = (0..1000)
            .filter(|i| guess(&format!("192.0.2.{}", i % 20)))
            .count();
        assert_eq!(guesses, MAX_FAILURES - MAX_FAILURES_PER_ADDRESS);
        assert!(guess("203.0.113.7"), "an address nobody guessed from");
        assert!(!guess("203.0.113.7"), "at the limit, one is enough");
        assert!(limits.crowded(now));
        let later = Instant::now() + FAILURE_WINDOW;
        assert!(limits
            .admit("198.51.100.1".parse().unwrap(), later)
            .is_some());
    }
}

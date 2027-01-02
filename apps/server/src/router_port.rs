//! Keeps a port open on the home router while remote access is on, so devices
//! away from home connect more often, and says whether it worked. One instance
//! does it for QUIC, another for the HTTPS a Roku needs (`roku_https.rs`).
//!
//! One background task owns everything the router is asked (see
//! `swarm_p2p::port_mapping`). It decides from four inputs what should be
//! true now: the settings, whether the server is serving, whether it is linked
//! to a SWARM service, and where that service's reflector is. Nothing waits
//! for it except [`RouterPort::shutdown`], so a slow router can never delay
//! startup, LAN use or playback.
//!
//! The address is only published once it is known to work from outside: the
//! router's own external address must be public and be the one the reflector
//! sees. Anything else means a second router or an address shared by the
//! internet provider, where an open port on this router leads nowhere.

use crate::link::{SwarmLinkState, SwarmLinkStatus};
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use swarm_p2p::local_addr::is_public_ipv4;
use swarm_p2p::port_mapping::{MapError, PortMapper, Router};
use tokio::net::UdpSocket;
use tokio::sync::watch;

/// How long the router keeps the port open if this app vanishes.
const LEASE: Duration = Duration::from_secs(60 * 60);
/// Longest sleep in one go. Deadlines use the wall clock, and this is how soon
/// after the computer wakes from sleep a passed one is noticed.
const TICK: Duration = Duration::from_secs(30);
/// Failed renewals in a row before a router that did work counts as one that
/// does not: enough for it to restart.
const RENEWAL_GRACE: u32 = 10;
/// How often, and how soon after each other, closing the port is tried when the
/// app exits. There is no later for it then, except the end of the lease.
const GOODBYE_TRIES: u32 = 5;
const GOODBYE_PAUSE: Duration = Duration::from_millis(200);

/// What the user is told in Remote access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RouterPortState {
    /// Remote access is not set up, so there is nothing to say.
    Unused,
    Off,
    Checking,
    Working,
    Unsupported,
    /// A second router or a shared internet address is in the way.
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterPortSettings {
    pub automatic: bool,
    /// An external port the user forwarded to this computer by hand.
    pub manual_port: Option<u16>,
}

/// How the router is found and how often it is asked. Only tests change it.
#[derive(Clone)]
pub struct RouterPortPolicy {
    pub find_router: Arc<dyn Fn() -> Option<Router> + Send + Sync>,
    /// Whether an external address can be reached from outside.
    pub reachable: fn(Ipv4Addr) -> bool,
    /// Asking again this often is what notices a restarted router.
    pub renew_every: Duration,
    /// After a failure that is likely to pass by itself.
    pub recheck: Duration,
    /// After the router turned out not to support this.
    pub retry_every: Duration,
    /// The port of this computer a Roku away from home is sent to.
    pub roku_port: u16,
}

impl Default for RouterPortPolicy {
    fn default() -> Self {
        Self {
            find_router: Arc::new(Router::detect),
            reachable: is_public_ipv4,
            renew_every: Duration::from_secs(5 * 60),
            recheck: Duration::from_secs(30),
            retry_every: Duration::from_secs(15 * 60),
            roku_port: swarm_p2p::port_mapping::ROKU_HTTPS_PORT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Published {
    state: RouterPortState,
    forwarded: Option<SocketAddrV4>,
}

#[derive(Clone, Default)]
struct Inputs {
    /// `None` until the app hands them over, and always in demo mode.
    settings: Option<RouterPortSettings>,
    reflector: Option<SocketAddr>,
    wakes: u64,
    exiting: bool,
}

pub struct RouterPort {
    inputs: watch::Sender<Inputs>,
    published: watch::Receiver<Published>,
}

impl RouterPort {
    /// `on_router` is told the router's address on the home network while its
    /// port is in use, because some routers put their own address on the
    /// connections they pass on.
    pub fn start(
        internal_port: u16,
        nonce: [u8; 12],
        policy: RouterPortPolicy,
        serving: watch::Receiver<bool>,
        link: watch::Receiver<SwarmLinkStatus>,
        on_router: impl Fn(Option<IpAddr>) + Send + Sync + 'static,
    ) -> Self {
        let mapper = PortMapper::new(internal_port, nonce);
        Self::start_mapper(internal_port, mapper, policy, serving, link, on_router)
    }

    /// The TCP port for [`crate::roku_https`], with the same guarantees.
    pub fn start_roku_https(
        nonce: [u8; 12],
        policy: RouterPortPolicy,
        serving: watch::Receiver<bool>,
        link: watch::Receiver<SwarmLinkStatus>,
    ) -> Self {
        let port = policy.roku_port;
        let mapper = PortMapper::roku_https(port, nonce);
        Self::start_mapper(port, mapper, policy, serving, link, |_| {})
    }

    fn start_mapper(
        internal_port: u16,
        mapper: PortMapper,
        policy: RouterPortPolicy,
        serving: watch::Receiver<bool>,
        link: watch::Receiver<SwarmLinkStatus>,
        on_router: impl Fn(Option<IpAddr>) + Send + Sync + 'static,
    ) -> Self {
        let (inputs, inputs_rx) = watch::channel(Inputs::default());
        let (publish, published) = watch::channel(Published {
            state: RouterPortState::Unused,
            forwarded: None,
        });
        let signals = Signals {
            inputs: inputs_rx,
            serving,
            link,
        };
        let keeper = Keeper {
            internal_port,
            policy,
            publish,
            mapper,
            pursued: Goal::Closed(RouterPortState::Unused),
            verified: None,
            misses: 0,
            on_router: Box::new(on_router),
        };
        tokio::spawn(keeper.run(signals));
        Self { inputs, published }
    }

    /// Applies the user's settings. Until the first call nothing is done.
    pub fn configure(&self, settings: RouterPortSettings) {
        self.inputs
            .send_modify(|inputs| inputs.settings = Some(settings));
    }

    /// Closes the port until the next [`Self::configure`].
    pub(crate) fn disable(&self) {
        self.inputs.send_modify(|inputs| inputs.settings = None);
    }

    /// A signaling session went live with this reflector, or the service was
    /// forgotten.
    pub fn set_reflector(&self, reflector: Option<SocketAddr>) {
        self.inputs.send_modify(|inputs| {
            inputs.reflector = reflector;
            inputs.wakes += 1;
        });
    }

    /// Checks again now, because the network changed.
    pub fn wake(&self) {
        self.inputs.send_modify(|inputs| inputs.wakes += 1);
    }

    pub fn state(&self) -> RouterPortState {
        self.published.borrow().state
    }

    /// The address devices away from home can dial directly, if there is one.
    pub fn forwarded(&self) -> Option<SocketAddrV4> {
        self.published.borrow().forwarded
    }

    /// Closes the port and ends the task. For when the app exits.
    pub async fn shutdown(&self) {
        self.inputs.send_modify(|inputs| inputs.exiting = true);
        let mut published = self.published.clone();
        while published.changed().await.is_ok() {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Goal {
    Exit,
    Closed(RouterPortState),
    /// Open the port, checked with this reflector.
    Automatic(SocketAddr),
    /// The user forwarded `port` by hand. Used even with the switch off.
    Manual {
        reflector: SocketAddr,
        port: u16,
        automatic: bool,
    },
}

/// Everything the task reacts to.
struct Signals {
    inputs: watch::Receiver<Inputs>,
    serving: watch::Receiver<bool>,
    link: watch::Receiver<SwarmLinkStatus>,
}

impl Signals {
    fn goal(&self) -> Goal {
        // The server is gone without a goodbye (a dropped core).
        let gone = self.inputs.has_changed().is_err()
            || self.serving.has_changed().is_err()
            || self.link.has_changed().is_err();
        let inputs = self.inputs.borrow();
        if inputs.exiting || gone {
            return Goal::Exit;
        }
        let linked = self.link.borrow().state != SwarmLinkState::NotLinked;
        let Some(settings) = inputs.settings.filter(|_| linked && *self.serving.borrow()) else {
            return Goal::Closed(RouterPortState::Unused);
        };
        let RouterPortSettings {
            automatic,
            manual_port,
        } = settings;
        match (inputs.reflector, manual_port) {
            (Some(reflector), Some(port)) => Goal::Manual {
                reflector,
                port,
                automatic,
            },
            _ if !automatic => Goal::Closed(RouterPortState::Off),
            (Some(reflector), None) => Goal::Automatic(reflector),
            (None, _) => Goal::Closed(RouterPortState::Checking),
        }
    }

    fn wakes(&self) -> u64 {
        self.inputs.borrow().wakes
    }

    /// Resolves when any input changed, relevant or not.
    async fn changed(&mut self) {
        let _ = tokio::select! {
            result = self.inputs.changed() => result,
            result = self.serving.changed() => result,
            result = self.link.changed() => result,
        };
    }

    async fn goal_changes(&mut self, from: Goal) {
        if from == Goal::Exit {
            return std::future::pending().await;
        }
        while self.goal() == from {
            self.changed().await;
        }
    }

    /// Waits until there is something to do again.
    async fn pause(&mut self, goal: Goal, wakes: u64, delay: Option<Duration>) {
        let started = SystemTime::now();
        while self.goal() == goal && self.wakes() == wakes {
            let left = match (delay, started.elapsed()) {
                (None, _) => TICK,
                (Some(delay), Ok(elapsed)) if elapsed < delay => (delay - elapsed).min(TICK),
                // Due, or the clock was set back.
                _ => return,
            };
            tokio::select! {
                _ = self.changed() => {}
                _ = tokio::time::sleep(left) => {}
            }
        }
    }
}

struct Keeper {
    internal_port: u16,
    policy: RouterPortPolicy,
    publish: watch::Sender<Published>,
    mapper: PortMapper,
    /// The goal worked on last.
    pursued: Goal,
    /// The external address that was last confirmed from outside.
    verified: Option<Ipv4Addr>,
    misses: u32,
    on_router: Box<dyn Fn(Option<IpAddr>) + Send + Sync>,
}

impl Keeper {
    async fn run(mut self, mut signals: Signals) {
        loop {
            let goal = signals.goal();
            let wakes = signals.wakes();
            // A change of mind interrupts whatever the router is being asked.
            // The mapper remembers what it may have opened, so closing works.
            let delay = tokio::select! {
                delay = self.pursue(goal) => delay,
                _ = signals.goal_changes(goal) => continue,
            };
            if goal == Goal::Exit {
                return;
            }
            signals.pause(goal, wakes, delay).await;
        }
    }

    /// Does what `goal` asks and returns when to do it again.
    async fn pursue(&mut self, goal: Goal) -> Option<Duration> {
        let previous = std::mem::replace(&mut self.pursued, goal);
        match goal {
            Goal::Exit | Goal::Closed(_) => {
                let state = match goal {
                    Goal::Closed(state) => state,
                    _ => RouterPortState::Unused,
                };
                self.show(state, None);
                let mut closed = self.close().await;
                if goal == Goal::Exit {
                    for _again in 1..GOODBYE_TRIES {
                        if closed {
                            break;
                        }
                        tokio::time::sleep(GOODBYE_PAUSE).await;
                        closed = self.close().await;
                    }
                }
                if !closed {
                    // Devices may still come in through the router.
                    return Some(self.policy.recheck);
                }
                (self.on_router)(None);
                None
            }
            Goal::Automatic(reflector) => {
                // Only when it was not on before: a retry in the background
                // must not make the status flicker.
                if !matches!(previous, Goal::Automatic(_)) {
                    self.show(RouterPortState::Checking, None);
                }
                let (state, forwarded, delay) = self.open_automatically(reflector).await;
                self.show(state, forwarded);
                Some(delay)
            }
            Goal::Manual {
                reflector,
                port,
                automatic,
            } => {
                let shown = |state| {
                    if automatic {
                        state
                    } else {
                        RouterPortState::Off
                    }
                };
                if previous != goal {
                    self.show(shown(RouterPortState::Checking), None);
                }
                // The one opened automatically. Asks nothing once it is gone.
                let closed = self.close().await;
                self.find_router().await;
                let (state, forwarded, delay) = self.trust_manual_port(reflector, port).await;
                self.show(shown(state), forwarded);
                Some(if closed {
                    delay
                } else {
                    delay.min(self.policy.recheck)
                })
            }
        }
    }

    fn show(&self, state: RouterPortState, forwarded: Option<SocketAddrV4>) {
        let next = Published { state, forwarded };
        let previous = self.publish.borrow().state;
        if previous != state {
            tracing::info!(?state, "router port");
        }
        self.publish.send_if_modified(|published| {
            let changed = *published != next;
            *published = next;
            changed
        });
    }

    /// False when the router has not closed the port, so it has to be tried
    /// again.
    async fn close(&mut self) -> bool {
        self.verified = None;
        self.misses = 0;
        self.mapper.close().await
    }

    async fn open_automatically(
        &mut self,
        reflector: SocketAddr,
    ) -> (RouterPortState, Option<SocketAddrV4>, Duration) {
        use RouterPortState::*;
        let RouterPortPolicy {
            reachable,
            renew_every,
            recheck,
            retry_every,
            ..
        } = self.policy.clone();
        let seen = observed_ip(reflector).await;
        if seen.is_none() && self.verified.is_none() {
            // A port nobody can confirm is not worth opening.
            return (Checking, None, recheck);
        }
        if seen.is_some_and(|ip| !reachable(ip)) {
            self.close().await;
            return (Blocked, None, retry_every);
        }
        let opened = match self.find_router().await {
            Some(router) => self.mapper.open(&router, self.internal_port, LEASE).await,
            None => Err(MapError::NoAnswer),
        };
        let port = match opened {
            Ok(port) => port,
            Err(error) => {
                self.misses += 1;
                tracing::debug!(%error, misses = self.misses, "could not open the router port");
                if self.verified.is_some() && self.misses <= RENEWAL_GRACE {
                    return (Checking, None, recheck);
                }
                self.close().await;
                return (Unsupported, None, retry_every);
            }
        };
        self.misses = 0;
        let ip = *port.external.ip();
        if !reachable(ip) || seen.is_some_and(|seen| seen != ip) {
            self.close().await;
            return (Blocked, None, retry_every);
        }
        if seen.is_none() && self.verified != Some(ip) {
            // The address changed and the reflector cannot confirm it yet.
            return (Checking, None, recheck);
        }
        self.verified = Some(ip);
        let renew = renew_every
            .min(port.lease / 2)
            .max(recheck.min(renew_every));
        (Working, Some(port.external), renew)
    }

    async fn trust_manual_port(
        &self,
        reflector: SocketAddr,
        port: u16,
    ) -> (RouterPortState, Option<SocketAddrV4>, Duration) {
        use RouterPortState::*;
        match observed_ip(reflector).await {
            Some(ip) if (self.policy.reachable)(ip) => (
                Working,
                Some(SocketAddrV4::new(ip, port)),
                self.policy.renew_every,
            ),
            Some(_) => (Blocked, None, self.policy.retry_every),
            // Keep what was confirmed before; the service may just be down.
            None => {
                let forwarded = self.publish.borrow().forwarded;
                let state = if forwarded.is_some() {
                    Working
                } else {
                    Checking
                };
                (state, forwarded, self.policy.recheck)
            }
        }
    }

    async fn find_router(&self) -> Option<Router> {
        let find = Arc::clone(&self.policy.find_router);
        let router = tokio::task::spawn_blocking(move || find())
            .await
            .ok()
            .flatten();
        let gateway = router.as_ref().and_then(|router| router.mapping_server);
        (self.on_router)(gateway.map(|gateway| IpAddr::V4(*gateway.ip())));
        router
    }
}

/// This network's address as the internet sees it.
async fn observed_ip(reflector: SocketAddr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    match swarm_p2p::reflector::reflexive_addr(&socket, reflector).await {
        Ok(SocketAddr::V4(seen)) => Some(*seen.ip()),
        Ok(SocketAddr::V6(_)) => None,
        Err(error) => {
            tracing::debug!(%error, "could not ask the reflector for our address");
            None
        }
    }
}

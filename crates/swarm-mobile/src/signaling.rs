//! The signaling session, kept open: it reconnects by itself, reports presence
//! to the app, and lends the session to one connection attempt at a time.

use crate::client::{Route, Target};
use crate::error::{ErrorCode, Failure};
use crate::network::ServiceUrl;
use futures_util::FutureExt;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use swarm_connect::{initiate_with_translation, InitiatedRoute, PunchConnectError};
use swarm_core::capability::CapabilityProfile;
use swarm_core::signal::SignalMessage;
use swarm_p2p::identity::DeviceIdentity;
use swarm_stun_client::{SignalingClient, SignalingError};
use tokio::sync::{mpsc, watch, Notify};
use tokio_util::sync::CancellationToken;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// A session that lasted this long did work, so the next outage starts over
/// with a short wait.
const STABLE_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionConfig {
    pub service_url: String,
    pub token: String,
    pub device_id: String,
    #[serde(default)]
    pub capabilities: Option<CapabilityProfile>,
}

/// What an app hears about while signaling is open.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignalingEvent {
    Signaling(SignalingState),
    /// `{"type":"presence", ...}`, as `swarm-core` defines it.
    #[serde(untagged)]
    Presence(SignalMessage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SignalingState {
    Connecting,
    Connected {
        reflector_ports: Vec<u16>,
    },
    /// Trying again shortly.
    Disconnected {
        error: Failure,
    },
}

#[derive(Clone)]
enum Session {
    Connecting,
    Up(SignalingClient),
    Down(Failure),
    /// Over for good, for this reason.
    Closed(Failure),
}

enum Ended {
    Stopped,
    Reconnect,
    Lost,
}

pub struct Signaling {
    service: ServiceUrl,
    config: SessionConfig,
    has_network: fn() -> bool,
    session: watch::Sender<Session>,
    /// Where messages for the attempt under way go.
    attempt: Mutex<Option<mpsc::UnboundedSender<SignalMessage>>>,
    /// The service reports errors without saying which offer they are about,
    /// so only one offer is outstanding at a time (see also [`Attempt`]).
    turn: tokio::sync::Mutex<()>,
    reconnect: Notify,
    stop: CancellationToken,
}

impl Signaling {
    pub fn new(config: SessionConfig, has_network: fn() -> bool) -> Result<Self, Failure> {
        Ok(Self {
            service: ServiceUrl::parse(&config.service_url)?,
            config,
            has_network,
            session: watch::Sender::new(Session::Connecting),
            attempt: Mutex::new(None),
            turn: tokio::sync::Mutex::new(()),
            reconnect: Notify::new(),
            stop: CancellationToken::new(),
        })
    }

    /// Drop the current session and open a new one now. After a network change
    /// the old socket can look healthy for a minute and a half.
    pub fn reconnect(&self) {
        // From here on, a connection attempt waits for the new session.
        self.session.send_if_modified(|session| {
            let old = matches!(session, Session::Up(_) | Session::Down(_));
            if old {
                *session = Session::Connecting;
            }
            old
        });
        self.reconnect.notify_one();
    }

    pub fn stop(&self) {
        self.stop.cancel();
    }

    fn close(&self, reason: Failure) {
        self.end_attempt();
        self.session.send_if_modified(|session| {
            let open = !matches!(session, Session::Closed(_));
            if open {
                *session = Session::Closed(reason);
            }
            open
        });
    }

    async fn keep_open(&self, emit: impl Fn(SignalingEvent)) -> Failure {
        let state = |state| emit(SignalingEvent::Signaling(state));
        let mut failures = 0;
        loop {
            self.session.send_replace(Session::Connecting);
            // Whoever asked for a new session up to now is about to get it.
            let _ = self.reconnect.notified().now_or_never();
            state(SignalingState::Connecting);
            let connect = SignalingClient::connect(
                self.service.as_str(),
                &self.config.token,
                &self.config.device_id,
                self.config.capabilities.clone(),
            );
            let connected = tokio::select! {
                biased;
                _ = self.stop.cancelled() => return Failure::CANCELLED,
                // The network changed under this one.
                _ = self.reconnect.notified() => continue,
                connected = tokio::time::timeout(CONNECT_TIMEOUT, connect) => {
                    connected.unwrap_or(Err(SignalingError::HelloTimeout))
                }
            };
            let failure = match connected {
                Ok((client, inbound)) => {
                    let since = tokio::time::Instant::now();
                    let reflector_ports = client.reflector_ports.clone();
                    self.session.send_replace(Session::Up(client));
                    state(SignalingState::Connected { reflector_ports });
                    let ended = self.pump(inbound, &emit).await;
                    self.end_attempt();
                    if since.elapsed() >= STABLE_AFTER {
                        failures = 0;
                    }
                    match ended {
                        Ended::Stopped => return Failure::CANCELLED,
                        Ended::Reconnect => continue,
                        Ended::Lost => Failure::SERVICE_UNREACHABLE,
                    }
                }
                Err(error) => {
                    let failure = Failure::from(&error);
                    if failure.code != ErrorCode::ServiceUnreachable {
                        return failure;
                    }
                    failure
                }
            };
            let error = failure.or_offline(self.has_network);
            self.session.send_replace(Session::Down(error));
            state(SignalingState::Disconnected { error });
            failures += 1;
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => return Failure::CANCELLED,
                _ = self.reconnect.notified() => failures = 0,
                _ = tokio::time::sleep(backoff(failures)) => {}
            }
        }
    }

    async fn pump(
        &self,
        mut inbound: mpsc::UnboundedReceiver<SignalMessage>,
        emit: &impl Fn(SignalingEvent),
    ) -> Ended {
        loop {
            let message = tokio::select! {
                biased;
                _ = self.stop.cancelled() => return Ended::Stopped,
                _ = self.reconnect.notified() => return Ended::Reconnect,
                message = inbound.recv() => message,
            };
            match message {
                None => return Ended::Lost,
                Some(presence @ SignalMessage::Presence { .. }) => {
                    emit(SignalingEvent::Presence(presence));
                }
                Some(message @ (SignalMessage::Signal { .. } | SignalMessage::Error { .. })) => {
                    if let Some(attempt) = &*self.attempt() {
                        let _ = attempt.send(message);
                    }
                }
                Some(_) => {}
            }
        }
    }

    fn attempt(&self) -> std::sync::MutexGuard<'_, Option<mpsc::UnboundedSender<SignalMessage>>> {
        self.attempt.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The attempt under way sees its channel close, and so its session end.
    fn end_attempt(&self) {
        self.attempt().take();
    }

    /// The session, once it is up. Someone is waiting, so one that is between
    /// attempts makes its next one now.
    async fn live(&self) -> Result<SignalingClient, Failure> {
        let mut session = self.session.subscribe();
        if matches!(&*session.borrow(), Session::Down(_)) {
            self.reconnect();
        }
        let settled = session.wait_for(|session| !matches!(session, Session::Connecting));
        let settled = settled.await.map(|session| session.clone());
        match settled.unwrap_or(Session::Connecting) {
            Session::Up(client) => Ok(client),
            // The app closed it, not whoever is asking now.
            Session::Closed(Failure::CANCELLED) => Err(Failure::SIGNALING_NOT_OPEN),
            Session::Closed(reason) | Session::Down(reason) => Err(reason),
            Session::Connecting => Err(Failure::SERVICE_UNREACHABLE),
        }
    }

    /// Reach `target` through the service: its forwarded port if it has one,
    /// otherwise by hole punching.
    pub async fn dial(
        &self,
        identity: &DeviceIdentity,
        target: &Target,
    ) -> Result<(quinn::Connection, Route), Failure> {
        let _turn = self.turn.lock().await;
        let mut retry = true;
        loop {
            let client = self.live().await?;
            let reflectors = self.service.reflectors(&client.reflector_ports).await;
            let reflectors = reflectors.unwrap_or_default();
            let nat64 = crate::network::translation(&reflectors).await;
            if reflectors
                .first()
                .is_some_and(std::net::SocketAddr::is_ipv6)
                && nat64.is_none()
            {
                return Err(Failure::NETWORK_BLOCKED);
            }
            let (sender, mut inbound) = mpsc::unbounded_channel();
            *self.attempt() = Some(sender);
            let mut attempt = Attempt {
                signaling: self,
                finished: false,
            };
            let dialed = initiate_with_translation(
                &client,
                &mut inbound,
                &reflectors,
                &target.server_id,
                identity,
                &target.fingerprint,
                nat64,
            )
            .await;
            attempt.finished = true;
            let failure = match dialed {
                Ok((connection, InitiatedRoute::Forwarded)) => {
                    return Ok((connection, Route::Forwarded));
                }
                Ok((connection, InitiatedRoute::Punched)) => {
                    return Ok((connection, Route::Punched));
                }
                Err(failure) => failure,
            };
            // `reconnect` replaces a session under an attempt that may have
            // nothing wrong with it.
            let session_ended = matches!(
                failure.error,
                PunchConnectError::SignalingClosed | PunchConnectError::Signaling(_)
            );
            if !(session_ended && std::mem::take(&mut retry)) {
                return Err(Failure::from(&failure));
            }
        }
    }
}

/// A session that connection attempts already wait for. Dropping this closes
/// it, also before it ever ran, so nobody waits for a session that no longer
/// has anyone to open it.
pub(crate) struct OpenSession(pub(crate) Arc<Signaling>);

impl OpenSession {
    /// Runs until [`Signaling::stop`], or until the service refuses this
    /// device. Returns why it ended.
    pub(crate) async fn run(self, emit: impl Fn(SignalingEvent)) -> Failure {
        let reason = self.0.keep_open(emit).await;
        self.0.close(reason);
        reason
    }
}

impl Drop for OpenSession {
    fn drop(&mut self) {
        self.0.close(Failure::CANCELLED);
    }
}

/// One attempt's hold on the session.
struct Attempt<'a> {
    signaling: &'a Signaling,
    finished: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.signaling.end_attempt();
        // The app gave up half way. An error about that offer may still be on
        // its way, and the next attempt would take it for its own. It cannot
        // follow to another session.
        if !self.finished {
            self.signaling.reconnect();
        }
    }
}

/// Doubles from one second, with up to half as much again added at random so
/// that a service restart does not bring every app back at the same moment.
fn backoff(failures: u32) -> Duration {
    let wait = Duration::from_secs(1 << failures.clamp(1, 6).saturating_sub(1)).min(MAX_BACKOFF);
    wait.mul_f64(rand::thread_rng().gen_range(1.0..1.5))
}

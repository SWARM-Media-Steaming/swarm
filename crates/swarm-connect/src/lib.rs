//! Ties `swarm_p2p`'s hole-punch primitives (`reflector`, `punch`,
//! `endpoint::{listen_on_socket, connect_on_socket}`) to
//! `swarm_stun_client::SignalingClient` into one "establish a connection to
//! this peer" flow — `docs/PROTOCOL.md`'s connection-establishment section,
//! made concrete. A crate of its own because it needs both in scope and both
//! the media server and the iOS library (`swarm-mobile`) use it.
//!
//! Two entry points, matching the protocol doc's "initiator I / responder
//! R": [`initiate_connection`] sends the `Offer` and ends up dialing QUIC;
//! [`respond_to_punch_offer`] reacts to an already-received `Offer`, sends
//! the `Answer`, and ends up accepting. Both gather the same candidates,
//! punch, and require mutual `Punched` confirmation before touching QUIC at
//! all — mirrors the protocol doc's "neither side switches to the punched
//! path while the other is still waiting."
//!
//! **One attempt at a time.** Both functions borrow the caller's signaling
//! inbound receiver exclusively for the duration of one attempt. A caller
//! that also watches presence, or connects to several peers, gives each
//! attempt a channel of its own and forwards messages into it, as
//! `swarm-mobile` does.
//!
//! When the server's router forwards its port, the `Answer` also carries a
//! `forwarded` candidate. The initiator dials that one directly *while* it
//! punches: the responder only punches for about four seconds, so punching
//! afterwards would come too late.

use rand::RngCore;
use std::future::Future;
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use swarm_core::signal::{Candidate, CandidateKind, SignalMessage, SignalPayload, PUNCH_MAGIC};
use swarm_p2p::endpoint::P2pError;
use swarm_p2p::identity::DeviceIdentity;
use swarm_p2p::pin::AllowedPeers;
use swarm_stun_client::{SignalingClient, SignalingError};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
const CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10);
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const FORWARDED_DIAL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a ready punched path waits for the forwarded one, which is the
/// better of the two when both work.
const FORWARDED_HEAD_START: Duration = Duration::from_secs(1);
/// A real answer lists two or three. The initiator sends to every one of them
/// repeatedly, so a longer list would only be useful for aiming traffic.
const MAX_ANSWER_CANDIDATES: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum PunchConnectError {
    #[error("socket error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not learn our reflexive address: {0}")]
    Reflector(#[from] swarm_p2p::reflector::ReflectorError),
    #[error("could not send a signal message: {0}")]
    Signaling(#[from] SignalingError),
    #[error("timed out waiting for the peer's answer")]
    AnswerTimeout,
    #[error("timed out waiting for mutual punch confirmation")]
    ConfirmationTimeout,
    #[error("timed out waiting for the peer's QUIC connection")]
    AcceptTimeout,
    #[error("signaling connection closed mid-attempt")]
    SignalingClosed,
    #[error("peer reported a signaling error ({code}): {message}")]
    PeerError { code: String, message: String },
    #[error("peer's answer certificate fingerprint didn't match the pinned roster entry (expected {expected}, got {actual})")]
    FingerprintMismatch { expected: String, actual: String },
    #[error("no usable candidates to punch toward")]
    NoCandidates,
    #[error("hole punch failed: {0}")]
    Punch(#[from] swarm_p2p::punch::PunchError),
    #[error("quic connection failed: {0}")]
    Quic(#[from] P2pError),
    #[error("{0} (both devices are behind the same router)")]
    SameNetwork(Box<PunchConnectError>),
}

impl PunchConnectError {
    /// Whether the peer's network, or ours, kept the packets out. False when
    /// the attempt ended for another reason, or when the peer is at home, where
    /// its network is the user's own.
    pub fn blocked_by_network(&self) -> bool {
        matches!(
            self,
            Self::Punch(swarm_p2p::punch::PunchError::NoResponse(..))
                | Self::ConfirmationTimeout
                | Self::AcceptTimeout
        )
    }
}

/// An `Offer` already pulled off the caller's own signal receiver —
/// extracting it from the general inbound stream (alongside presence
/// updates etc.) is the caller's job, this module only takes over once
/// something has decided an incoming message is an offer worth acting on.
pub struct ReceivedOffer {
    pub from: String,
    pub punch_id: String,
    pub candidates: Vec<Candidate>,
    pub cert_fingerprint: String,
}

/// How an initiated connection reached the peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitiatedRoute {
    /// Directly, to a port the peer's router forwards.
    Forwarded,
    Punched,
}

/// Why [`initiate_connection`] failed.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct InitiateError {
    #[source]
    pub error: PunchConnectError,
    /// False when no reflector told us our public address, which usually
    /// means this network blocks UDP.
    pub reflector_answered: bool,
}

fn random_punch_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn gather_candidates(
    socket: &UdpSocket,
    reflexive: Option<SocketAddr>,
) -> Result<Vec<Candidate>, PunchConnectError> {
    let mut candidates = Vec::new();
    // `socket.local_addr()` would report the wildcard bind address
    // (0.0.0.0) we bound to, not a real routable interface — useless, in
    // fact actively wrong, as something to hand to a peer. Only the port
    // comes from the socket; the address comes from the same route-table
    // probe `local_addr::detect_local_addr` already uses for `peer_addr`.
    let port = socket.local_addr()?.port();
    let local = swarm_p2p::local_addr::detect_local_addr(port);
    candidates.push(Candidate {
        kind: CandidateKind::Lan,
        ip: local.ip().to_string(),
        port: local.port(),
    });
    if let Some(reflexive) = reflexive {
        candidates.push(Candidate {
            kind: CandidateKind::Reflexive,
            ip: reflexive.ip().to_string(),
            port: reflexive.port(),
        });
    }
    Ok(candidates)
}

/// The address the internet sees, as announced in `candidates`.
fn reflexive_ip(candidates: &[Candidate]) -> Option<IpAddr> {
    candidates
        .iter()
        .find(|c| c.kind == CandidateKind::Reflexive)
        .and_then(|c| c.ip.parse().ok())
}

/// LAN candidates first, matching the protocol doc's punch ordering.
fn candidate_addrs(candidates: &[Candidate]) -> Vec<SocketAddr> {
    let mut sorted: Vec<&Candidate> = candidates.iter().collect();
    sorted.sort_by_key(|c| match c.kind {
        CandidateKind::Lan => 0,
        CandidateKind::Forwarded => 1,
        CandidateKind::Reflexive => 2,
    });
    sorted.iter().filter_map(|c| candidate_addr(c)).collect()
}

fn candidate_addr(candidate: &Candidate) -> Option<SocketAddr> {
    format!("{}:{}", candidate.ip, candidate.port).parse().ok()
}

/// Waits for a `Signal` from `from_device` whose payload `matches` accepts,
/// ignoring anything else (presence, signals from other peers, non-matching
/// payloads) that arrives in the meantime — this attempt only cares about
/// its own negotiation. An `Error` frame from the server is treated as
/// fatal immediately rather than ignored, since it means the peer (or the
/// server on the peer's behalf) rejected something about this attempt.
async fn await_signal_payload<T>(
    rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    from_device: &str,
    timeout: Duration,
    on_timeout: PunchConnectError,
    mut matches: impl FnMut(&SignalPayload) -> Option<T>,
) -> Result<T, PunchConnectError> {
    let wait = async {
        loop {
            match rx.recv().await.ok_or(PunchConnectError::SignalingClosed)? {
                SignalMessage::Signal { from, payload, .. }
                    if from.as_deref() == Some(from_device) =>
                {
                    if let Some(value) = matches(&payload) {
                        return Ok(value);
                    }
                }
                SignalMessage::Error { code, message } => {
                    return Err(PunchConnectError::PeerError { code, message })
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .unwrap_or(Err(on_timeout))
}

/// [`initiate_connection`] with one reflector, for a caller that does not
/// care which route won.
pub async fn initiate_punch_connection(
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    reflector_addr: SocketAddr,
    peer_device_id: &str,
    identity: &DeviceIdentity,
    expected_fingerprint: &str,
) -> Result<quinn::Connection, PunchConnectError> {
    initiate_connection(
        signaling,
        signal_rx,
        &[reflector_addr],
        peer_device_id,
        identity,
        expected_fingerprint,
    )
    .await
    .map(|(connection, _)| connection)
    .map_err(|failure| failure.error)
}

/// The "I" (initiator) role: offers, waits for an answer pinned to
/// `expected_fingerprint`, dials the answer's `forwarded` candidate if it has
/// one, punches to the answered candidates at the same time, confirms
/// mutually, and dials QUIC over the punched socket.
pub async fn initiate_connection(
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    reflectors: &[SocketAddr],
    peer_device_id: &str,
    identity: &DeviceIdentity,
    expected_fingerprint: &str,
) -> Result<(quinn::Connection, InitiatedRoute), InitiateError> {
    initiate_with_translation(
        signaling,
        signal_rx,
        reflectors,
        peer_device_id,
        identity,
        expected_fingerprint,
        None,
    )
    .await
}

/// The mobile initiator can have only a DNS64 route to the IPv4 reflector.
/// Keep the observed address on the wire and translate public destinations
/// locally, using the network's discovered /96 prefix.
pub async fn initiate_with_translation(
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    reflectors: &[SocketAddr],
    peer_device_id: &str,
    identity: &DeviceIdentity,
    expected_fingerprint: &str,
    nat64: Option<[u8; 12]>,
) -> Result<(quinn::Connection, InitiatedRoute), InitiateError> {
    let mut reflector_answered = false;
    let attempt = async {
        let bind = if nat64.is_some() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(bind).await?;
        let observed = swarm_p2p::reflector::reflexive_addrs(&socket, reflectors, 1).await;
        let reflexive = observed.into_iter().flatten().next();
        reflector_answered = reflexive.is_some();
        let mut candidates = gather_candidates(&socket, reflexive)?;
        if nat64.is_some() {
            candidates.retain(|c| c.kind == CandidateKind::Reflexive);
        }
        let punch_id = random_punch_id();

        signaling.send_signal(
            peer_device_id,
            SignalPayload::Offer {
                punch_id: punch_id.clone(),
                candidates,
                cert_fingerprint: identity.fingerprint.clone(),
            },
        )?;
        let (mut answered, answer_fingerprint) = await_signal_payload(
            signal_rx,
            peer_device_id,
            ANSWER_TIMEOUT,
            PunchConnectError::AnswerTimeout,
            |payload| match payload {
                SignalPayload::Answer {
                    punch_id: answered_id,
                    candidates,
                    cert_fingerprint,
                } if *answered_id == punch_id => {
                    Some((candidates.clone(), cert_fingerprint.clone()))
                }
                _ => None,
            },
        )
        .await?;
        if answer_fingerprint != expected_fingerprint {
            return Err(PunchConnectError::FingerprintMismatch {
                expected: expected_fingerprint.to_string(),
                actual: answer_fingerprint,
            });
        }
        answered.truncate(MAX_ANSWER_CANDIDATES);
        if let Some(prefix) = nat64 {
            translate_candidates(&mut answered, prefix);
        }
        let (forwarded, punchable): (Vec<_>, Vec<_>) = answered
            .into_iter()
            .partition(|c| c.kind == CandidateKind::Forwarded);
        let forwarded = dial_forwarded(&forwarded, identity, expected_fingerprint);
        let punched = punch_and_confirm(
            &socket,
            &punchable,
            signaling,
            signal_rx,
            peer_device_id,
            &punch_id,
        );
        let confirmed_addr = match prefer_forwarded(forwarded, punched).await? {
            Path::Forwarded(connection) => return Ok((connection, InitiatedRoute::Forwarded)),
            Path::Punched(address) => address,
        };
        let dial = swarm_p2p::endpoint::connect_on_socket(
            socket.into_std()?,
            confirmed_addr,
            identity,
            expected_fingerprint,
        );
        let connection = bounded_dial(DIAL_TIMEOUT, dial).await?;
        Ok((connection, InitiatedRoute::Punched))
    };
    let result = attempt.await;
    result.map_err(|error| InitiateError {
        error,
        reflector_answered,
    })
}

fn translate_candidates(answered: &mut Vec<Candidate>, prefix: [u8; 12]) {
    answered.retain_mut(|candidate| {
        let Ok(ip) = candidate.ip.parse::<std::net::Ipv4Addr>() else {
            return false;
        };
        if candidate.kind == CandidateKind::Lan || !swarm_p2p::local_addr::is_public_ipv4(ip) {
            return false;
        }
        let mut bytes = [0; 16];
        bytes[..12].copy_from_slice(&prefix);
        bytes[12..].copy_from_slice(&ip.octets());
        candidate.ip = format!("[{}]", std::net::Ipv6Addr::from(bytes));
        true
    });
}

#[test]
fn nat64_preserves_public_ports_and_excludes_lan_destinations() {
    let mut candidates = [
        (CandidateKind::Lan, "192.168.1.8"),
        (CandidateKind::Reflexive, "10.0.0.1"),
        (CandidateKind::Forwarded, "203.0.113.12"),
        (CandidateKind::Reflexive, "203.0.113.13"),
    ]
    .map(|(kind, ip)| Candidate {
        kind,
        ip: ip.to_owned(),
        port: 8543,
    })
    .to_vec();
    translate_candidates(&mut candidates, [0, 100, 255, 155, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        candidate_addrs(&candidates),
        vec![
            "[64:ff9b::cb00:710c]:8543".parse::<SocketAddr>().unwrap(),
            "[64:ff9b::cb00:710d]:8543".parse::<SocketAddr>().unwrap(),
        ]
    );
}

enum Path {
    Forwarded(quinn::Connection),
    Punched(SocketAddr),
}

/// Runs both at once, so that a forwarded port that turns out to be closed has
/// not used up the few seconds the peer spends punching. A wrong certificate
/// behind the forwarded port ends the attempt.
async fn prefer_forwarded(
    forwarded: impl Future<Output = Result<Option<quinn::Connection>, P2pError>>,
    punched: impl Future<Output = Result<SocketAddr, PunchConnectError>>,
) -> Result<Path, PunchConnectError> {
    tokio::pin!(forwarded, punched);
    let head_start = tokio::time::Instant::now() + FORWARDED_HEAD_START;
    let mut forwarded_is_pending = true;
    let punched = loop {
        tokio::select! {
            biased;
            dialed = &mut forwarded, if forwarded_is_pending => {
                if let Some(connection) = usable(dialed)? {
                    return Ok(Path::Forwarded(connection));
                }
                forwarded_is_pending = false;
            }
            punched = &mut punched => break punched,
        }
    };
    if forwarded_is_pending {
        let dialed = match &punched {
            Ok(_) => tokio::time::timeout_at(head_start, forwarded)
                .await
                .unwrap_or(Ok(None)),
            Err(_) => forwarded.await,
        };
        if let Some(connection) = usable(dialed)? {
            return Ok(Path::Forwarded(connection));
        }
    }
    punched.map(Path::Punched)
}

/// A forwarded dial that failed for a network reason leaves the punch to
/// decide; one that met the wrong certificate does not.
fn usable(
    dialed: Result<Option<quinn::Connection>, P2pError>,
) -> Result<Option<quinn::Connection>, PunchConnectError> {
    match dialed {
        Err(error @ P2pError::FingerprintMismatch) => Err(error.into()),
        dialed => Ok(dialed.unwrap_or(None)),
    }
}

async fn dial_forwarded(
    forwarded: &[Candidate],
    identity: &DeviceIdentity,
    expected_fingerprint: &str,
) -> Result<Option<quinn::Connection>, P2pError> {
    let Some(address) = forwarded.iter().find_map(candidate_addr) else {
        return Ok(None);
    };
    let dial = swarm_p2p::endpoint::connect(address, identity, expected_fingerprint);
    bounded_dial(FORWARDED_DIAL_TIMEOUT, dial).await.map(Some)
}

async fn bounded_dial(
    limit: Duration,
    dial: impl Future<Output = Result<quinn::Connection, P2pError>>,
) -> Result<quinn::Connection, P2pError> {
    tokio::time::timeout(limit, dial)
        .await
        .unwrap_or(Err(quinn::ConnectionError::TimedOut.into()))
}

async fn punch_and_confirm(
    socket: &UdpSocket,
    candidates: &[Candidate],
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    peer_device_id: &str,
    punch_id: &str,
) -> Result<SocketAddr, PunchConnectError> {
    // `punch` gives up on the first address it cannot send to. A phone often
    // has one (iOS refuses LAN addresses until the user allows them), so leave
    // those out rather than lose the others with them.
    let mut targets = Vec::new();
    for address in candidate_addrs(candidates) {
        if socket.send_to(PUNCH_MAGIC, address).await.is_ok() {
            targets.push(address);
        }
    }
    if targets.is_empty() {
        return Err(PunchConnectError::NoCandidates);
    }
    let confirmed_addr = swarm_p2p::punch::punch(socket, &targets).await?;
    signaling.send_signal(
        peer_device_id,
        SignalPayload::Punched {
            punch_id: punch_id.to_string(),
            ok: true,
        },
    )?;
    await_signal_payload(
        signal_rx,
        peer_device_id,
        CONFIRMATION_TIMEOUT,
        PunchConnectError::ConfirmationTimeout,
        |payload| match payload {
            SignalPayload::Punched {
                punch_id: confirmed_id,
                ok: true,
            } if confirmed_id == punch_id => Some(()),
            _ => None,
        },
    )
    .await?;
    Ok(confirmed_addr)
}

/// The "R" (responder) role: answers an already-received `offer`, punches
/// to its candidates, confirms mutually, and accepts the initiator's QUIC
/// dial over the punched socket. `allowed` gates who the resulting QUIC
/// accept trusts — same roster-membership check `listen`/`accept_loop` use
/// for every other inbound peer connection, not something this function
/// weakens or bypasses. `forwarded` is the port open on this server's router,
/// if any; the peer may connect through that instead, which the caller has to
/// watch for on its main listener.
pub async fn respond_to_punch_offer(
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    reflector_addr: SocketAddr,
    offer: ReceivedOffer,
    identity: &DeviceIdentity,
    allowed: AllowedPeers,
    forwarded: Option<SocketAddrV4>,
) -> Result<quinn::Connection, PunchConnectError> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let reflexive = swarm_p2p::reflector::reflexive_addr(&socket, reflector_addr)
        .await
        .ok();
    let mut candidates = gather_candidates(&socket, reflexive)?;
    let public_ip = reflexive.map(|address| address.ip());
    // Not when the internet sees us elsewhere now: that port is on a network
    // this computer has left.
    let current = |ip| public_ip.is_none_or(|public_ip| public_ip == ip);
    if let Some(forwarded) = forwarded.filter(|f| current(IpAddr::V4(*f.ip()))) {
        candidates.push(Candidate {
            kind: CandidateKind::Forwarded,
            ip: forwarded.ip().to_string(),
            port: forwarded.port(),
        });
    }
    let same_network = public_ip.is_some() && public_ip == reflexive_ip(&offer.candidates);

    signaling.send_signal(
        &offer.from,
        SignalPayload::Answer {
            punch_id: offer.punch_id.clone(),
            candidates,
            cert_fingerprint: identity.fingerprint.clone(),
        },
    )?;

    accept_punched(signaling, signal_rx, socket, offer, identity, allowed)
        .await
        .map_err(|error| match error.blocked_by_network() && same_network {
            true => PunchConnectError::SameNetwork(Box::new(error)),
            false => error,
        })
}

async fn accept_punched(
    signaling: &SignalingClient,
    signal_rx: &mut mpsc::UnboundedReceiver<SignalMessage>,
    socket: UdpSocket,
    offer: ReceivedOffer,
    identity: &DeviceIdentity,
    allowed: AllowedPeers,
) -> Result<quinn::Connection, PunchConnectError> {
    let targets = candidate_addrs(&offer.candidates);
    if targets.is_empty() {
        return Err(PunchConnectError::NoCandidates);
    }
    swarm_p2p::punch::punch(&socket, &targets).await?;
    signaling.send_signal(
        &offer.from,
        SignalPayload::Punched {
            punch_id: offer.punch_id.clone(),
            ok: true,
        },
    )?;

    let expected_punch_id = offer.punch_id.clone();
    await_signal_payload(
        signal_rx,
        &offer.from,
        CONFIRMATION_TIMEOUT,
        PunchConnectError::ConfirmationTimeout,
        |payload| match payload {
            SignalPayload::Punched { punch_id, ok: true } if *punch_id == expected_punch_id => {
                Some(())
            }
            _ => None,
        },
    )
    .await?;

    let endpoint = swarm_p2p::endpoint::listen_on_socket(socket.into_std()?, identity, allowed)?;
    let incoming = tokio::time::timeout(ACCEPT_TIMEOUT, endpoint.accept())
        .await
        .map_err(|_| PunchConnectError::AcceptTimeout)?
        .ok_or(PunchConnectError::AcceptTimeout)?;
    let connection = incoming.await.map_err(P2pError::from)?;
    Ok(connection)
}

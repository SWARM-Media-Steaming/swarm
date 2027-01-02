//! Opens one port on the home router, so a device away from home can reach
//! this computer without hole punching. Tries PCP (RFC 6887), then NAT-PMP
//! (RFC 6886), then UPnP IGD.
//!
//! What this module guarantees, whatever the router answers:
//!
//! - **One port each.** A [`PortMapper`] is built for a single internal port:
//!   the QUIC one over UDP, or the HTTPS one for Roku over TCP. No function
//!   takes a protocol, so nothing else can be opened by mistake.
//! - **Limited lease.** A router that only makes permanent mappings, whether it
//!   says so or not, counts as one that does not support this: a crash would
//!   leave the port open forever.
//! - **Other people's mappings are left alone.** PCP mappings are tied to a
//!   nonce and NAT-PMP mappings to our own internal port, so the router keeps
//!   them apart. UPnP does not, so the entry is looked up before every change,
//!   and an entry that is not ours means "taken". One without an end was made by
//!   hand, whatever its name, because we only ask for limited ones.
//! - **Nothing is left behind.** What may be open is recorded *before* asking
//!   for it, and forgotten only when the router confirmed it is gone or its
//!   lease has run out. So `close` works after a half-finished `open` was
//!   dropped, and can be repeated after the router refused or failed.
//! - **Nothing hangs.** Every request has a deadline of
//!   [`Router::call_timeout`].
//! - **An answer cannot do harm.** Every one has a size limit, and one to the
//!   UPnP search counts only if it leads to the router itself (see `upnp`).
//!
//! PCP and NAT-PMP are written out here because the messages are a few fixed
//! bytes and the available crates only talk to port 5351, which a test cannot
//! use for a fake router. UPnP calls (XML and SOAP) come from `igd-next`.

mod upnp;

use crate::local_addr::detect_local_ipv4;
use igd_next::aio::{Gateway, Provider};
use igd_next::{AddPortError, PortMappingProtocol};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::ops::Range;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};
use upnp::{find_gateway, xml_text, Guarded};

/// Where a router listens for PCP and NAT-PMP.
const MAPPING_SERVER_PORT: u16 = 5351;
/// Where UPnP devices listen for discovery.
const UPNP_DISCOVERY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
/// The name the mapping gets in the router's own admin page.
const DESCRIPTION: &str = "SWARM Server";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
/// How many other external ports to try when UPnP says the wanted one is taken.
const ALTERNATIVE_PORTS: usize = 4;

/// The router to talk to, and this computer's address behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Router {
    /// This computer's own address on the home network.
    pub client: Ipv4Addr,
    /// Where the router answers PCP and NAT-PMP.
    pub mapping_server: Option<SocketAddrV4>,
    /// Where to send UPnP discovery.
    pub discovery: SocketAddrV4,
    /// The only addresses UPnP may use, which are the router's own. Any device
    /// on the home network can answer discovery.
    pub trusted: Vec<IpAddr>,
    /// The longest a single request may take.
    pub call_timeout: Duration,
}

impl Router {
    /// Finds the default router of the network this computer serves on. Reads
    /// the system's network configuration and sends nothing. Blocks, so call it
    /// off the async threads.
    pub fn detect() -> Option<Self> {
        let IpAddr::V4(client) = detect_local_ipv4() else {
            return None;
        };
        if client.is_loopback() || client.is_unspecified() {
            return None;
        }
        // The gateway of the interface that owns `client`, not the system-wide
        // default one, which belongs to the tunnel while a VPN is on.
        let gateway = netdev::get_interfaces()
            .into_iter()
            .find(|interface| interface.ipv4.iter().any(|net| net.addr() == client))
            .and_then(|interface| interface.gateway)
            .and_then(|gateway| gateway.ipv4.into_iter().find(|ip| !ip.is_unspecified()));
        Some(Self {
            client,
            mapping_server: gateway.map(|ip| SocketAddrV4::new(ip, MAPPING_SERVER_PORT)),
            discovery: UPNP_DISCOVERY,
            trusted: gateway.into_iter().map(IpAddr::V4).collect(),
            call_timeout: CALL_TIMEOUT,
        })
    }

    async fn bounded<T>(&self, call: impl Future<Output = T>) -> Result<T, MapError> {
        timeout(self.call_timeout, call)
            .await
            .map_err(|_| MapError::NoAnswer)
    }
}

/// A port that is open on the router right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenPort {
    /// The address the router says it has on the internet side. Not checked
    /// here: it can be a private one behind a second router.
    pub external: SocketAddrV4,
    /// How long the router keeps the port open without a renewal.
    pub lease: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MapError {
    #[error("no router answered")]
    NoAnswer,
    #[error("the router refused to open the port")]
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Method {
    Pcp,
    NatPmp,
    Upnp,
}

/// How to reach the router with one of the methods.
#[derive(Clone)]
enum Via {
    Pcp(SocketAddrV4),
    NatPmp(SocketAddrV4),
    Upnp(Box<Gateway<Guarded>>),
}

impl Via {
    async fn find(method: Method, router: &Router) -> Result<Self, MapError> {
        let mapping_server = router.mapping_server.ok_or(MapError::NoAnswer);
        match method {
            Method::Pcp => mapping_server.map(Self::Pcp),
            Method::NatPmp => mapping_server.map(Self::NatPmp),
            Method::Upnp => Ok(Self::Upnp(Box::new(find_gateway(router).await?))),
        }
    }

    fn method(&self) -> Method {
        match self {
            Self::Pcp(_) => Method::Pcp,
            Self::NatPmp(_) => Method::NatPmp,
            Self::Upnp(_) => Method::Upnp,
        }
    }
}

/// A mapping that may be open on a router because of us.
struct Held {
    router: Router,
    external_port: u16,
    via: Via,
    /// When the router has dropped it by itself. This clock may stand still
    /// while the computer sleeps, which only means trying to close it longer.
    until: Instant,
    /// Whether the router was seen to have it, with an end.
    confirmed: bool,
}

/// The TCP port SWARM Server listens on for a Roku away from home.
pub const ROKU_HTTPS_PORT: u16 = 8548;

/// Keeps one port of this computer open on the router.
pub struct PortMapper {
    protocol: PortMappingProtocol,
    internal_port: u16,
    nonce: [u8; 12],
    /// The last one is in use. The others could not be closed yet.
    held: Vec<Held>,
}

impl PortMapper {
    /// `nonce` identifies our PCP mapping to the router. Keep it the same across
    /// restarts, so a mapping left behind by a crash is renewed instead of
    /// blocking the port.
    pub fn new(internal_port: u16, nonce: [u8; 12]) -> Self {
        Self {
            protocol: PortMappingProtocol::UDP,
            internal_port,
            nonce,
            held: Vec::new(),
        }
    }

    /// The only way to a TCP port: the HTTPS listener for a Roku away from
    /// home. Like the UDP one it is fixed here, for the life of the mapper.
    pub fn roku_https(internal_port: u16, nonce: [u8; 12]) -> Self {
        Self {
            protocol: PortMappingProtocol::TCP,
            ..Self::new(internal_port, nonce)
        }
    }

    fn pcp_protocol(&self) -> u8 {
        match self.protocol {
            PortMappingProtocol::UDP => 17,
            PortMappingProtocol::TCP => 6,
        }
    }

    fn pmp_opcode(&self) -> u8 {
        match self.protocol {
            PortMappingProtocol::UDP => 1,
            PortMappingProtocol::TCP => 2,
        }
    }

    /// Opens the port, or renews it when it is open already. The router may
    /// grant another external port than `preferred`; the returned one is real.
    pub async fn open(
        &mut self,
        router: &Router,
        preferred: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let mut preferred = preferred;
        let current = self.held.last().filter(|held| held.router == *router);
        if let Some((via, port)) = current.map(|held| (held.via.clone(), held.external_port)) {
            preferred = port;
            // Leftovers go first: closing one with NAT-PMP closes everything
            // that leads to our port, which the renewal then opens again.
            self.close_some(0..self.held.len() - 1).await;
            if let Ok(port) = self.attempt(via, router, preferred, lease).await {
                return Ok(port);
            }
        }
        // Moved to another network, or the renewal failed. Whatever is still
        // open must not outlive this attempt when another method takes over.
        self.close().await;
        let mut outcome = MapError::NoAnswer;
        for method in [Method::Pcp, Method::NatPmp, Method::Upnp] {
            let answer = match Via::find(method, router).await {
                Ok(via) => self.attempt(via, router, preferred, lease).await,
                Err(error) => Err(error),
            };
            match answer {
                Ok(port) => return Ok(port),
                Err(MapError::Refused) => outcome = MapError::Refused,
                Err(MapError::NoAnswer) => {}
            }
            // The answer may have been lost after the router opened the port.
            self.close().await;
        }
        Err(outcome)
    }

    /// Closes the port again. Leaves a mapping alone that is no longer ours.
    /// False when the router did not do it, so it should be tried again.
    pub async fn close(&mut self) -> bool {
        self.close_some(0..self.held.len()).await;
        self.held.is_empty()
    }

    /// Newest first, because the older ones have failed to close before.
    async fn close_some(&mut self, which: Range<usize>) {
        for index in which.rev() {
            let held = &self.held[index];
            // Without a single answer, the router most likely has no PCP.
            let unheard = held.via.method() == Method::Pcp && !held.confirmed;
            if held.until <= Instant::now() || self.closes(held).await || unheard {
                self.held.remove(index);
            }
        }
    }

    /// Asks the router to close `held`. True once nothing of ours is there.
    async fn closes(&self, held: &Held) -> bool {
        let router = &held.router;
        let answer = match &held.via {
            Via::Pcp(server) => {
                let request = pcp_map_request(
                    self.pcp_protocol(),
                    router.client,
                    &self.nonce,
                    self.internal_port,
                    0,
                    Duration::ZERO,
                );
                exchange(router, *server, &request, |reply| {
                    parse_pcp_map(self.pcp_protocol(), reply, &self.nonce, self.internal_port)
                })
                .await
            }
            Via::NatPmp(server) => {
                let request =
                    nat_pmp_map_request(self.pmp_opcode(), self.internal_port, 0, Duration::ZERO);
                exchange(router, *server, &request, |reply| {
                    parse_nat_pmp_map(self.pmp_opcode(), reply, self.internal_port)
                })
                .await
            }
            Via::Upnp(gateway) => {
                let port = held.external_port;
                return match self.upnp_entry(router, gateway, port).await {
                    Entry::Free | Entry::Taken => true,
                    Entry::Unclear => false,
                    Entry::Ours { .. } => {
                        let remove = gateway.remove_port(self.protocol, port);
                        matches!(router.bounded(remove).await, Ok(Ok(())))
                    }
                };
            }
        };
        answer.is_ok_and(|port| port.lease.is_zero())
    }

    async fn attempt(
        &mut self,
        via: Via,
        router: &Router,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        match via {
            Via::Pcp(server) => self.open_pcp(router, server, external_port, lease).await,
            Via::NatPmp(server) => {
                self.open_nat_pmp(router, server, external_port, lease)
                    .await
            }
            Via::Upnp(gateway) => self.open_upnp(router, gateway, external_port, lease).await,
        }
    }

    async fn open_pcp(
        &mut self,
        router: &Router,
        server: SocketAddrV4,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let was_open = self.expect(router, external_port, Via::Pcp(server), lease);
        let request = pcp_map_request(
            self.pcp_protocol(),
            router.client,
            &self.nonce,
            self.internal_port,
            external_port,
            lease,
        );
        let answer = exchange(router, server, &request, |reply| {
            parse_pcp_map(self.pcp_protocol(), reply, &self.nonce, self.internal_port)
        })
        .await
        .and_then(granted);
        self.settle(was_open, answer)
    }

    async fn open_nat_pmp(
        &mut self,
        router: &Router,
        server: SocketAddrV4,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let external_ip = exchange(router, server, &[0, 0], parse_nat_pmp_address).await?;
        let was_open = self.expect(router, external_port, Via::NatPmp(server), lease);
        let request =
            nat_pmp_map_request(self.pmp_opcode(), self.internal_port, external_port, lease);
        let answer = exchange(router, server, &request, |reply| {
            parse_nat_pmp_map(self.pmp_opcode(), reply, self.internal_port)
        })
        .await
        .and_then(granted)
        .map(|port| OpenPort {
            external: SocketAddrV4::new(external_ip, port.external.port()),
            ..port
        });
        self.settle(was_open, answer)
    }

    /// Records that a mapping may be open from now on, as the newest one.
    /// Returns whether it may have been open already.
    fn expect(&mut self, router: &Router, external_port: u16, via: Via, lease: Duration) -> bool {
        let method = via.method();
        let known = self.held.iter().position(|held| {
            held.router == *router
                && held.via.method() == method
                // The others have one mapping for our internal port.
                && (method != Method::Upnp || held.external_port == external_port)
        });
        let known = known.map(|index| self.held.remove(index));
        self.held.push(Held {
            router: router.clone(),
            external_port,
            via,
            until: Instant::now() + lease,
            confirmed: known.as_ref().is_some_and(|held| held.confirmed),
        });
        known.is_some()
    }

    /// Records what a PCP or NAT-PMP router did with the newest mapping.
    /// Refusing to renew one does not close it.
    fn settle(
        &mut self,
        was_open: bool,
        answer: Result<OpenPort, MapError>,
    ) -> Result<OpenPort, MapError> {
        match (answer, self.held.last_mut()) {
            (Ok(port), Some(held)) => {
                held.external_port = port.external.port();
                held.until = Instant::now() + port.lease;
                held.confirmed = true;
            }
            (Err(MapError::Refused), _) if !was_open => {
                self.held.pop();
            }
            _ => {}
        }
        answer
    }

    /// Sets whether the router was seen to have the newest mapping, with an end.
    fn confirm(&mut self, confirmed: bool) {
        if let Some(held) = self.held.last_mut() {
            held.confirmed = confirmed;
        }
    }

    async fn open_upnp(
        &mut self,
        router: &Router,
        gateway: Box<Gateway<Guarded>>,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let IpAddr::V4(external_ip) = router
            .bounded(gateway.get_external_ip())
            .await?
            .map_err(|_| MapError::Refused)?
        else {
            return Err(MapError::Refused);
        };
        let internal = SocketAddr::from((router.client, self.internal_port));
        let lease_secs = lease.as_secs() as u32;
        for port in self.candidate_ports(external_port) {
            let entry = self.upnp_entry(router, &gateway, port).await;
            let was_open = match entry {
                Entry::Free => false,
                Entry::Ours { .. } => true,
                Entry::Taken => continue,
                // It may be our own, so do not open another one next to it.
                Entry::Unclear => return Err(MapError::NoAnswer),
            };
            self.expect(router, port, Via::Upnp(gateway.clone()), lease);
            self.confirm(entry == Entry::Ours { limited: true });
            let add = || gateway.add_port(self.protocol, port, internal, lease_secs, DESCRIPTION);
            let mut added = router.bounded(add()).await?;
            if was_open && matches!(added, Err(AddPortError::PortInUse)) {
                // Some routers refuse to renew an entry in place.
                let _ = router
                    .bounded(gateway.remove_port(self.protocol, port))
                    .await?;
                added = router.bounded(add()).await?;
            }
            match added {
                Ok(()) => {
                    let entry = self.upnp_entry(router, &gateway, port).await;
                    if entry == (Entry::Ours { limited: false }) {
                        // It ignored the lease. The caller closes the port.
                        return Err(MapError::Refused);
                    }
                    self.confirm(entry == Entry::Ours { limited: true });
                    return Ok(OpenPort {
                        external: SocketAddrV4::new(external_ip, port),
                        lease,
                    });
                }
                Err(AddPortError::RequestError(_)) => return Err(MapError::NoAnswer),
                Err(error) => {
                    if !was_open {
                        self.held.pop();
                    }
                    if !matches!(error, AddPortError::PortInUse) {
                        return Err(MapError::Refused);
                    }
                }
            }
        }
        Err(MapError::Refused)
    }

    /// The wanted port, then a few high ones. They come from the nonce, so a
    /// restart lands on the same ones again.
    fn candidate_ports(&self, wanted: u16) -> impl Iterator<Item = u16> {
        let mut ports = vec![wanted];
        ports.extend(
            self.nonce
                .as_chunks::<2>()
                .0
                .iter()
                .take(ALTERNATIVE_PORTS)
                .map(|pair| 20_000 + u16::from_be_bytes(*pair) % 40_000),
        );
        ports.into_iter()
    }

    /// Who has `port` on the router now.
    async fn upnp_entry(&self, router: &Router, gateway: &Gateway<Guarded>, port: u16) -> Entry {
        let service = &gateway.service_type;
        let action = format!("\"{service}#GetSpecificPortMappingEntry\"");
        let protocol = match self.protocol {
            PortMappingProtocol::UDP => "UDP",
            PortMappingProtocol::TCP => "TCP",
        };
        let body = format!(
            "<?xml version=\"1.0\"?>\
             <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
             <u:GetSpecificPortMappingEntry xmlns:u=\"{service}\">\
             <NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort>\
             <NewProtocol>{protocol}</NewProtocol></u:GetSpecificPortMappingEntry>\
             </s:Body></s:Envelope>"
        );
        let url = gateway.to_string();
        let Ok(Ok(reply)) = router
            .bounded(Guarded::send_async(&url, &action, &body))
            .await
        else {
            return Entry::Unclear;
        };
        // 714 is "no such entry"; some routers answer 713 instead.
        if let Some(code) = xml_text(&reply, "errorCode") {
            return match code {
                "713" | "714" => Entry::Free,
                _ => Entry::Unclear,
            };
        }
        let points_at_us = xml_text(&reply, "NewInternalClient")
            == Some(router.client.to_string().as_str())
            && xml_text(&reply, "NewInternalPort") == Some(self.internal_port.to_string().as_str());
        let held = self.held.iter().find(|held| {
            held.via.method() == Method::Upnp
                && held.router == *router
                && held.external_port == port
        });
        let named_by_us = xml_text(&reply, "NewPortMappingDescription") == Some(DESCRIPTION);
        let limited = xml_text(&reply, "NewLeaseDuration")
            .and_then(|secs| secs.parse::<u32>().ok())
            .is_some_and(|secs| secs > 0);
        // Without an end it is only ours if the router just made it so. Once
        // ours was seen to have one, somebody has put this in its place.
        let may_be_endless = held.is_some_and(|held| !held.confirmed);
        if points_at_us && (held.is_some() || named_by_us) && (limited || may_be_endless) {
            Entry::Ours { limited }
        } else {
            Entry::Taken
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Entry {
    Free,
    Ours {
        /// Whether the router ends it by itself.
        limited: bool,
    },
    Taken,
    /// The router did not say.
    Unclear,
}

/// Sends `request` and waits for the answer `parse` recognizes, repeating it a
/// few times because UDP may lose either one. `parse` returns `None` for a
/// packet that is not the answer.
async fn exchange<T>(
    router: &Router,
    server: SocketAddrV4,
    request: &[u8],
    parse: impl Fn(&[u8]) -> Option<Result<T, MapError>>,
) -> Result<T, MapError> {
    let exchange = async {
        let socket = UdpSocket::bind((router.client, 0)).await.ok()?;
        socket.connect(server).await.ok()?;
        let mut wait = router.call_timeout / 8;
        let mut buf = [0u8; 1100];
        loop {
            socket.send(request).await.ok()?;
            let resend_at = Instant::now() + wait;
            // An error means nothing listens there: no point in asking again.
            while let Ok(received) = tokio::time::timeout_at(resend_at, socket.recv(&mut buf)).await
            {
                if let Some(answer) = parse(&buf[..received.ok()?]) {
                    return Some(answer);
                }
            }
            wait *= 2;
        }
    };
    router
        .bounded(exchange)
        .await?
        .unwrap_or(Err(MapError::NoAnswer))
}

const PCP_VERSION: u8 = 2;
const PCP_MAP: u8 = 1;
/// Set in the opcode of every answer.
const ANSWER: u8 = 0x80;

fn pcp_map_request(
    protocol: u8,
    client: Ipv4Addr,
    nonce: &[u8; 12],
    internal_port: u16,
    external_port: u16,
    lease: Duration,
) -> [u8; 60] {
    let mut packet = [0u8; 60];
    packet[0] = PCP_VERSION;
    packet[1] = PCP_MAP;
    packet[4..8].copy_from_slice(&(lease.as_secs() as u32).to_be_bytes());
    packet[8..24].copy_from_slice(&client.to_ipv6_mapped().octets());
    packet[24..36].copy_from_slice(nonce);
    packet[36] = protocol;
    packet[40..42].copy_from_slice(&internal_port.to_be_bytes());
    packet[42..44].copy_from_slice(&external_port.to_be_bytes());
    packet[44..60].copy_from_slice(&Ipv4Addr::UNSPECIFIED.to_ipv6_mapped().octets());
    packet
}

fn parse_pcp_map(
    protocol: u8,
    reply: &[u8],
    nonce: &[u8; 12],
    internal_port: u16,
) -> Option<Result<OpenPort, MapError>> {
    // A router that only knows NAT-PMP answers in that format, with version 0.
    if reply.len() >= 4 && reply[0] == 0 && reply[1] & ANSWER != 0 {
        return Some(Err(MapError::Refused));
    }
    if reply.len() < 24 || reply[0] != PCP_VERSION || reply[1] != PCP_MAP | ANSWER {
        return None;
    }
    if reply[3] != 0 {
        return Some(Err(MapError::Refused));
    }
    if reply.len() < 60
        || reply[24..36] != nonce[..]
        || reply[36] != protocol
        || be16(reply, 40) != internal_port
    {
        return None;
    }
    let external_ip: [u8; 16] = reply[44..60].try_into().ok()?;
    let external_ip = std::net::Ipv6Addr::from(external_ip).to_ipv4_mapped();
    let lease = Duration::from_secs(be32(reply, 4).into());
    // The answer to a removal need not carry an address.
    let external_ip = external_ip.or(lease.is_zero().then_some(Ipv4Addr::UNSPECIFIED));
    Some(external_ip.ok_or(MapError::Refused).map(|ip| OpenPort {
        external: SocketAddrV4::new(ip, be16(reply, 42)),
        lease,
    }))
}

fn nat_pmp_map_request(
    opcode: u8,
    internal_port: u16,
    external_port: u16,
    lease: Duration,
) -> [u8; 12] {
    let mut packet = [0u8; 12];
    packet[1] = opcode;
    packet[4..6].copy_from_slice(&internal_port.to_be_bytes());
    packet[6..8].copy_from_slice(&external_port.to_be_bytes());
    packet[8..12].copy_from_slice(&(lease.as_secs() as u32).to_be_bytes());
    packet
}

fn parse_nat_pmp_address(reply: &[u8]) -> Option<Result<Ipv4Addr, MapError>> {
    if reply.len() < 8 || reply[0] != 0 || reply[1] != ANSWER {
        return None;
    }
    if be16(reply, 2) != 0 {
        return Some(Err(MapError::Refused));
    }
    let ip: [u8; 4] = reply.get(8..12)?.try_into().ok()?;
    Some(Ok(ip.into()))
}

/// The answer does not say the external address, so that is left unspecified.
fn parse_nat_pmp_map(
    opcode: u8,
    reply: &[u8],
    internal_port: u16,
) -> Option<Result<OpenPort, MapError>> {
    if reply.len() < 8 || reply[0] != 0 || reply[1] != ANSWER | opcode {
        return None;
    }
    if be16(reply, 2) != 0 {
        return Some(Err(MapError::Refused));
    }
    if reply.len() < 16 || be16(reply, 8) != internal_port {
        return None;
    }
    Some(Ok(OpenPort {
        external: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, be16(reply, 10)),
        lease: Duration::from_secs(be32(reply, 12).into()),
    }))
}

/// A grant without a port or a lifetime is the answer to a removal.
fn granted(port: OpenPort) -> Result<OpenPort, MapError> {
    if port.external.port() == 0 || port.lease.is_zero() {
        return Err(MapError::Refused);
    }
    Ok(port)
}

fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

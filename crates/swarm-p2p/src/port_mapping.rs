//! Opens one port on the home router, so a device away from home can reach
//! this computer without hole punching. Tries PCP (RFC 6887), then NAT-PMP
//! (RFC 6886), then UPnP IGD.
//!
//! What this module guarantees, whatever the router answers:
//!
//! - **UDP only, one port.** [`PortMapper`] is built for a single internal port
//!   and no function takes a protocol, so nothing else can be opened by mistake.
//! - **Limited lease.** A router that only offers permanent mappings counts as
//!   one that does not support this: a crash would leave the port open forever.
//! - **Other people's mappings are left alone.** PCP mappings are tied to a
//!   nonce and NAT-PMP mappings to our own internal port, so the router keeps
//!   them apart. UPnP does not, so the entry is looked up before every change,
//!   and an entry that is not ours means "taken".
//! - **Nothing hangs.** Every request has a deadline of
//!   [`Router::call_timeout`].
//!
//! [`PortMapper::open`] and [`PortMapper::close`] record what may be open
//! *before* asking for it, so dropping a half-finished `open` and calling
//! `close` still removes the mapping.
//!
//! PCP and NAT-PMP are written out here because the messages are a few fixed
//! bytes and the available crates only talk to port 5351, which a test cannot
//! use for a fake router. UPnP (SSDP, XML and SOAP) comes from `igd-next`.

use crate::local_addr::detect_local_ipv4;
use igd_next::aio::{tokio::Tokio, Gateway, Provider};
use igd_next::{AddPortError, GatewayIpVersion, PortMappingProtocol, SearchOptions};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};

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
    /// Addresses UPnP may use besides the one that answered discovery. Only a
    /// router simulated on loopback needs this.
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
            trusted: Vec::new(),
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

/// What may be open on a router because of us.
struct Held {
    router: Router,
    external_port: u16,
    via: Via,
}

enum Via {
    Pcp(SocketAddrV4),
    NatPmp(SocketAddrV4),
    Upnp(Box<Gateway<Tokio>>),
}

impl Held {
    fn method(&self) -> Method {
        match self.via {
            Via::Pcp(_) => Method::Pcp,
            Via::NatPmp(_) => Method::NatPmp,
            Via::Upnp(_) => Method::Upnp,
        }
    }
}

/// Keeps one UDP port of this computer open on the router.
pub struct PortMapper {
    internal_port: u16,
    nonce: [u8; 12],
    held: Option<Held>,
}

impl PortMapper {
    /// `nonce` identifies our PCP mapping to the router. Keep it the same across
    /// restarts, so a mapping left behind by a crash is renewed instead of
    /// blocking the port.
    pub fn new(internal_port: u16, nonce: [u8; 12]) -> Self {
        Self {
            internal_port,
            nonce,
            held: None,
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
        if let Some(held) = &self.held {
            if held.router == *router {
                preferred = held.external_port;
                if let Ok(port) = self.attempt(held.method(), router, preferred, lease).await {
                    return Ok(port);
                }
            }
            // Moved to another network, or the renewal failed. Whatever is still
            // open must not outlive this attempt when another method takes over.
            self.close().await;
        }
        let mut outcome = MapError::NoAnswer;
        for method in [Method::Pcp, Method::NatPmp, Method::Upnp] {
            match self.attempt(method, router, preferred, lease).await {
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
    pub async fn close(&mut self) {
        let Some(held) = &self.held else { return };
        match &held.via {
            Via::Pcp(server) => {
                let request = pcp_map_request(
                    held.router.client,
                    &self.nonce,
                    self.internal_port,
                    0,
                    Duration::ZERO,
                );
                let _ = exchange(&held.router, *server, &request, |reply| {
                    parse_pcp_map(reply, &self.nonce, self.internal_port)
                })
                .await;
            }
            Via::NatPmp(server) => {
                let request = nat_pmp_map_request(self.internal_port, 0, Duration::ZERO);
                let _ = exchange(&held.router, *server, &request, |reply| {
                    parse_nat_pmp_map(reply, self.internal_port)
                })
                .await;
            }
            Via::Upnp(gateway) => {
                let entry = self
                    .upnp_entry(&held.router, gateway, held.external_port)
                    .await;
                if entry == Entry::Ours {
                    let _ = held
                        .router
                        .bounded(gateway.remove_port(PortMappingProtocol::UDP, held.external_port))
                        .await;
                }
            }
        }
        self.held = None;
    }

    async fn attempt(
        &mut self,
        method: Method,
        router: &Router,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        match (method, router.mapping_server) {
            (Method::Pcp, Some(server)) => {
                self.open_pcp(router, server, external_port, lease).await
            }
            (Method::NatPmp, Some(server)) => {
                self.open_nat_pmp(router, server, external_port, lease)
                    .await
            }
            (Method::Upnp, _) => self.open_upnp(router, external_port, lease).await,
            (_, None) => Err(MapError::NoAnswer),
        }
    }

    async fn open_pcp(
        &mut self,
        router: &Router,
        server: SocketAddrV4,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        self.held = Some(Held {
            router: router.clone(),
            external_port,
            via: Via::Pcp(server),
        });
        let request = pcp_map_request(
            router.client,
            &self.nonce,
            self.internal_port,
            external_port,
            lease,
        );
        let answer = exchange(router, server, &request, |reply| {
            parse_pcp_map(reply, &self.nonce, self.internal_port)
        })
        .await;
        self.settle(answer)
    }

    async fn open_nat_pmp(
        &mut self,
        router: &Router,
        server: SocketAddrV4,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let external_ip = exchange(router, server, &[0, 0], parse_nat_pmp_address).await?;
        self.held = Some(Held {
            router: router.clone(),
            external_port,
            via: Via::NatPmp(server),
        });
        let request = nat_pmp_map_request(self.internal_port, external_port, lease);
        let answer = exchange(router, server, &request, |reply| {
            parse_nat_pmp_map(reply, self.internal_port)
        })
        .await
        .map(|(port, lease)| OpenPort {
            external: SocketAddrV4::new(external_ip, port),
            lease,
        });
        self.settle(answer)
    }

    /// Records the port the router really opened, or that it opened none.
    fn settle(&mut self, answer: Result<OpenPort, MapError>) -> Result<OpenPort, MapError> {
        match answer {
            Ok(port) => {
                if let Some(held) = &mut self.held {
                    held.external_port = port.external.port();
                }
            }
            Err(MapError::Refused) => self.held = None,
            Err(MapError::NoAnswer) => {}
        }
        answer
    }

    async fn open_upnp(
        &mut self,
        router: &Router,
        external_port: u16,
        lease: Duration,
    ) -> Result<OpenPort, MapError> {
        let gateway = match &self.held {
            Some(Held {
                via: Via::Upnp(gateway),
                ..
            }) => gateway.clone(),
            _ => Box::new(find_upnp_gateway(router).await?),
        };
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
            if entry == Entry::Taken {
                continue;
            }
            self.held = Some(Held {
                router: router.clone(),
                external_port: port,
                via: Via::Upnp(gateway.clone()),
            });
            let add = || {
                gateway.add_port(
                    PortMappingProtocol::UDP,
                    port,
                    internal,
                    lease_secs,
                    DESCRIPTION,
                )
            };
            let mut added = router.bounded(add()).await?;
            if entry == Entry::Ours && matches!(added, Err(AddPortError::PortInUse)) {
                // Some routers refuse to renew an entry in place.
                let _ = router
                    .bounded(gateway.remove_port(PortMappingProtocol::UDP, port))
                    .await?;
                added = router.bounded(add()).await?;
            }
            match added {
                Ok(()) => {
                    return Ok(OpenPort {
                        external: SocketAddrV4::new(external_ip, port),
                        lease,
                    })
                }
                Err(AddPortError::PortInUse) => self.held = None,
                Err(AddPortError::RequestError(_)) => return Err(MapError::NoAnswer),
                Err(_) => {
                    self.held = None;
                    return Err(MapError::Refused);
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

    /// Who has `port` on the router now. Anything unclear counts as taken.
    async fn upnp_entry(&self, router: &Router, gateway: &Gateway<Tokio>, port: u16) -> Entry {
        let service = &gateway.service_type;
        let safe = |c: char| c.is_ascii_alphanumeric() || ":-_.".contains(c);
        if !service.chars().all(safe) {
            return Entry::Taken;
        }
        let action = format!("\"{service}#GetSpecificPortMappingEntry\"");
        let body = format!(
            "<?xml version=\"1.0\"?>\
             <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
             <u:GetSpecificPortMappingEntry xmlns:u=\"{service}\">\
             <NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort>\
             <NewProtocol>UDP</NewProtocol></u:GetSpecificPortMappingEntry>\
             </s:Body></s:Envelope>"
        );
        let url = gateway.to_string();
        let Ok(Ok(reply)) = router
            .bounded(Tokio::send_async(&url, &action, &body))
            .await
        else {
            return Entry::Taken;
        };
        // 714 is "no such entry"; some routers answer 713 instead.
        if let Some(code) = xml_text(&reply, "errorCode") {
            return match code {
                "713" | "714" => Entry::Free,
                _ => Entry::Taken,
            };
        }
        let points_at_us = xml_text(&reply, "NewInternalClient")
            == Some(router.client.to_string().as_str())
            && xml_text(&reply, "NewInternalPort") == Some(self.internal_port.to_string().as_str());
        let we_opened_it = self
            .held
            .as_ref()
            .is_some_and(|held| held.method() == Method::Upnp && held.external_port == port);
        let named_by_us = xml_text(&reply, "NewPortMappingDescription") == Some(DESCRIPTION);
        if points_at_us && (we_opened_it || named_by_us) {
            Entry::Ours
        } else {
            Entry::Taken
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Entry {
    Free,
    Ours,
    Taken,
}

async fn find_upnp_gateway(router: &Router) -> Result<Gateway<Tokio>, MapError> {
    let mut options = SearchOptions::default();
    options.bind_addr = SocketAddr::from((router.client, 0));
    options.broadcast_address = SocketAddr::V4(router.discovery);
    options.timeout = Some(router.call_timeout);
    options.single_search_timeout = Some(router.call_timeout);
    options.gateway_ip_version = GatewayIpVersion::V4;
    options.allowed_gateway_ips = router.trusted.clone();
    igd_next::aio::tokio::search_gateway(options)
        .await
        .map_err(|_| MapError::NoAnswer)
}

/// The text of the first `<name>` element, for the flat answers UPnP gives.
fn xml_text<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{name}"))?;
    let (attributes, rest) = rest.split_once('>')?;
    if attributes.ends_with('/') {
        return Some("");
    }
    rest.split_once("</").map(|(text, _)| text.trim())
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
const UDP: u8 = 17;
/// Set in the opcode of every answer.
const ANSWER: u8 = 0x80;

fn pcp_map_request(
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
    packet[36] = UDP;
    packet[40..42].copy_from_slice(&internal_port.to_be_bytes());
    packet[42..44].copy_from_slice(&external_port.to_be_bytes());
    packet[44..60].copy_from_slice(&Ipv4Addr::UNSPECIFIED.to_ipv6_mapped().octets());
    packet
}

fn parse_pcp_map(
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
        || reply[36] != UDP
        || be16(reply, 40) != internal_port
    {
        return None;
    }
    let external_ip: [u8; 16] = reply[44..60].try_into().ok()?;
    let external_ip = std::net::Ipv6Addr::from(external_ip).to_ipv4_mapped();
    Some(match external_ip {
        Some(ip) => granted(ip, be16(reply, 42), be32(reply, 4)),
        None => Err(MapError::Refused),
    })
}

fn nat_pmp_map_request(internal_port: u16, external_port: u16, lease: Duration) -> [u8; 12] {
    let mut packet = [0u8; 12];
    packet[1] = 1; // map UDP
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

fn parse_nat_pmp_map(
    reply: &[u8],
    internal_port: u16,
) -> Option<Result<(u16, Duration), MapError>> {
    if reply.len() < 8 || reply[0] != 0 || reply[1] != ANSWER | 1 {
        return None;
    }
    if be16(reply, 2) != 0 {
        return Some(Err(MapError::Refused));
    }
    if reply.len() < 16 || be16(reply, 8) != internal_port {
        return None;
    }
    Some(
        granted(Ipv4Addr::UNSPECIFIED, be16(reply, 10), be32(reply, 12))
            .map(|port| (port.external.port(), port.lease)),
    )
}

/// A grant without a port or a lifetime is the answer to a removal.
fn granted(ip: Ipv4Addr, port: u16, lease_secs: u32) -> Result<OpenPort, MapError> {
    if port == 0 || lease_secs == 0 {
        return Err(MapError::Refused);
    }
    Ok(OpenPort {
        external: SocketAddrV4::new(ip, port),
        lease: Duration::from_secs(lease_secs.into()),
    })
}

fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

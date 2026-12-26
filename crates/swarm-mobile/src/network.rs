//! What this device's network allows, and where the SWARM service is.

use crate::error::Failure;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;
use url::{Host, Url};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REFLECTOR_PORTS: usize = 8;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkCheck {
    pub service_url: String,
    /// As reported when signaling connects.
    pub reflector_ports: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkStatus {
    Ok,
    UdpBlocked,
    /// Every destination sees a different public port, so hole punching will
    /// often fail. A warning: other routes still work.
    SymmetricNat,
}

/// The SWARM service's address, checked before a token goes there.
#[derive(Debug, Clone)]
pub struct ServiceUrl {
    url: Url,
    host: String,
}

impl ServiceUrl {
    pub fn parse(value: &str) -> Result<Self, Failure> {
        let url = Url::parse(value).map_err(|_| Failure::invalid("invalid service URL"))?;
        let host = match url.host() {
            Some(Host::Ipv6(ip)) => ip.to_string(),
            Some(host) => host.to_string(),
            None => return Err(Failure::invalid("invalid service URL")),
        };
        let extras = !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some();
        if extras {
            return Err(Failure::invalid("the service URL must be a plain address"));
        }
        match url.scheme() {
            "https" => {}
            "http" if is_local(&url) => {}
            _ => return Err(Failure::invalid("the service URL must use https")),
        }
        Ok(Self { url, host })
    }

    pub fn as_str(&self) -> &str {
        self.url.as_str()
    }

    /// Prefer IPv4. On an IPv6-only network use the DNS64 address and
    /// discover the translation prefix separately (RFC 7050).
    pub async fn reflectors(&self, ports: &[u16]) -> Result<Vec<SocketAddr>, Failure> {
        let lookup = tokio::net::lookup_host((self.host.as_str(), 0));
        let found = tokio::time::timeout(LOOKUP_TIMEOUT, lookup).await;
        let addresses = found
            .ok()
            .and_then(Result::ok)
            .ok_or(Failure::SERVICE_UNREACHABLE)?;
        let addresses: Vec<_> = addresses.collect();
        let Some(address) = addresses
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| addresses.first())
        else {
            return Ok(Vec::new());
        };
        let mut ports = ports.to_vec();
        ports.sort_unstable();
        ports.dedup();
        ports.truncate(MAX_REFLECTOR_PORTS);
        Ok(ports
            .iter()
            .map(|port| SocketAddr::new(address.ip(), *port))
            .collect())
    }
}

/// Plain `http` would show the device's token to anyone on the way, so it is
/// only for a service on this device or this network, as in Apple's own rule
/// (`NSAllowsLocalNetworking`).
fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".local"),
        None => false,
    }
}

pub(crate) async fn translation(reflectors: &[SocketAddr]) -> Option<[u8; 12]> {
    if !reflectors.first()?.is_ipv6() {
        return None;
    }
    let lookup = tokio::net::lookup_host(("ipv4only.arpa", 0));
    let addresses = tokio::time::timeout(LOOKUP_TIMEOUT, lookup)
        .await
        .ok()?
        .ok()?;
    addresses
        .filter_map(|addr| match addr.ip() {
            IpAddr::V6(ip)
                if !ip.is_loopback() && !ip.is_multicast() && !ip.is_unicast_link_local() =>
            {
                let bytes = ip.octets();
                matches!(bytes[12..], [192, 0, 0, 170 | 171])
                    .then(|| bytes[..12].try_into().unwrap())
            }
            _ => None,
        })
        .next()
}

pub async fn check(
    service: &ServiceUrl,
    reflector_ports: &[u16],
) -> Result<NetworkStatus, Failure> {
    if reflector_ports.is_empty() {
        return Err(Failure::invalid("no reflector ports to check"));
    }
    let reflectors = service.reflectors(reflector_ports).await?;
    let bind = if reflectors.first().is_some_and(SocketAddr::is_ipv6) {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = UdpSocket::bind(bind)
        .await
        .map_err(|_| Failure::invalid("could not open a UDP socket"))?;
    let observed =
        swarm_p2p::reflector::reflexive_addrs(&socket, &reflectors, reflectors.len()).await;
    let mut observed = observed.into_iter().flatten();
    Ok(match observed.next() {
        None => NetworkStatus::UdpBlocked,
        Some(first) if observed.any(|other| other != first) => NetworkStatus::SymmetricNat,
        Some(_) => NetworkStatus::Ok,
    })
}

/// Whether any interface could carry traffic off this device. iOS always has
/// link-local addresses on interfaces that are not connected to anything, so
/// those do not count. Nor does a VPN's address without a network under it.
pub fn has_usable_network() -> bool {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    interfaces.iter().any(|interface| {
        !swarm_p2p::local_addr::is_tunnel_interface(&interface.name)
            && match interface.ip() {
                IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_link_local(),
                IpAddr::V6(ip) => !ip.is_loopback() && !ip.is_unicast_link_local(),
            }
    })
}

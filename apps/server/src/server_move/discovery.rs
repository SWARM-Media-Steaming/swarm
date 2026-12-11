//! Finding the other computer on the local network.

use crate::lan::SERVICE_TYPE as SERVER_SERVICE;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const SERVICE: &str = "_swarm-transfer._tcp.local.";

/// A computer waiting to receive a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Receiver {
    pub name: String,
    /// Ready to pass to [`super::parse_address`].
    pub address: String,
}

/// Announces this computer until dropped.
pub(super) struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

pub(super) fn advertise(name: &str, address: SocketAddr) -> Option<Advertisement> {
    if address.ip().is_loopback() {
        return None;
    }
    let start = || -> Result<Advertisement, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let id = format!("{:08x}", rand::random::<u32>());
        let info = ServiceInfo::new(
            SERVICE,
            &format!("SWARM {id}"),
            &format!("swarm-transfer-{id}.local."),
            swarm_p2p::local_addr::detect_local_ipv4().to_string(),
            address.port(),
            &[("name", name)][..],
        )?;
        let fullname = info.get_fullname().to_string();
        daemon.register(info)?;
        Ok(Advertisement { daemon, fullname })
    };
    start()
        .inspect_err(|error| tracing::warn!(%error, "could not announce this computer; its address can still be typed"))
        .ok()
}

/// Computers on this network that are showing a code right now.
pub async fn find_receivers(wait: Duration) -> Vec<Receiver> {
    let mut found = BTreeMap::new();
    browse(SERVICE, wait, |name, address, port| {
        let name = name("name").unwrap_or_else(|| address.to_string());
        found.insert(format!("{address}:{port}"), name);
        false
    })
    .await;
    found
        .into_iter()
        .map(|(address, name)| Receiver { name, address })
        .collect()
}

/// Whether the server `fingerprint` is running on this network: at
/// `address`, or anywhere else it is announcing itself.
pub async fn server_is_running(address: SocketAddr, fingerprint: &str, wait: Duration) -> bool {
    let at_address = async {
        let answer = tokio::time::timeout(wait, ask(address)).await;
        matches!(answer, Ok(Some(running)) if running.fingerprint == fingerprint)
    };
    let (at_address, announced) =
        tokio::join!(at_address, announced(address, fingerprint, wait, true));
    at_address || !announced.is_empty()
}

/// The latest [claim](super::journal::Twin::claimed_at_ms) among computers
/// running the server `fingerprint`, which may well include this one.
pub async fn latest_claim(address: SocketAddr, fingerprint: &str, wait: Duration) -> Option<i64> {
    let mut places = announced(address, fingerprint, wait, false).await;
    places.insert(address);
    let answers = places
        .into_iter()
        .map(|place| tokio::time::timeout(wait, ask(place)));
    futures_util::future::join_all(answers)
        .await
        .into_iter()
        .filter_map(|answer| answer.ok()?)
        .filter(|running| running.fingerprint == fingerprint)
        .map(|running| running.claimed_at_ms)
        .max()
}

/// Where the server `fingerprint` announces that it answers questions.
async fn announced(
    peer: SocketAddr,
    fingerprint: &str,
    wait: Duration,
    one_is_enough: bool,
) -> BTreeSet<SocketAddr> {
    let mut places = BTreeSet::new();
    // A test's two computers are one, and announce nothing.
    if !peer.ip().is_loopback() {
        browse(SERVER_SERVICE, wait, |property, ip, _| {
            if property("fingerprint").is_some_and(|found| found == fingerprint) {
                let port = property("pair_port").and_then(|port| port.parse().ok());
                places.insert(SocketAddr::new(ip, port.unwrap_or(peer.port())));
            }
            one_is_enough && !places.is_empty()
        })
        .await;
    }
    places
}

struct Running {
    fingerprint: String,
    claimed_at_ms: i64,
}

/// What the server at `address` says it is, if one is running there.
async fn ask(address: SocketAddr) -> Option<Running> {
    let mut stream = TcpStream::connect(address).await.ok()?;
    stream.write_all(b"{\"action\":\"info\"}\n").await.ok()?;
    let mut line = String::new();
    BufReader::new(stream.take(16 * 1024))
        .read_line(&mut line)
        .await
        .ok()?;
    let info: serde_json::Value = serde_json::from_str(&line).ok()?;
    Some(Running {
        fingerprint: info["server_fingerprint"].as_str()?.to_string(),
        claimed_at_ms: info["claimed_at_ms"].as_i64().unwrap_or(0),
    })
}

/// `each` gets a property lookup, the IPv4 address and the port of every
/// announcement, and returns `true` to stop looking.
async fn browse(
    service: &str,
    wait: Duration,
    mut each: impl FnMut(&dyn Fn(&str) -> Option<String>, IpAddr, u16) -> bool,
) {
    let Ok(daemon) = ServiceDaemon::new() else {
        return;
    };
    let Ok(events) = daemon.browse(service) else {
        return;
    };
    let deadline = tokio::time::Instant::now() + wait;
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, events.recv_async()).await {
        let ServiceEvent::ServiceResolved(info) = event else {
            continue;
        };
        let property = |key: &str| info.get_property_val_str(key).map(str::to_string);
        let stop = info
            .get_addresses_v4()
            .into_iter()
            .map(IpAddr::V4)
            .filter(|ip| crate::lan::is_lan_address(*ip))
            .any(|ip| each(&property, ip, info.get_port()));
        if stop {
            break;
        }
    }
    let _ = daemon.shutdown();
}

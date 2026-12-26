//! The existing LAN activation protocol, one bounded JSON line per socket.
use crate::error::Failure;
use serde::Deserialize;
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Info,
    Begin {
        name: String,
        fingerprint: String,
    },
    Poll {
        activation_id: String,
        poll_token: String,
    },
}

pub(crate) async fn exchange(address: &str, request: Request) -> Result<Value, Failure> {
    let address: SocketAddr = address
        .parse()
        .map_err(|_| Failure::invalid("invalid local address"))?;
    let local = match address.ip() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    if !local || address.port() == 0 {
        return Err(Failure::invalid("pairing needs a local address"));
    }
    let body = match request {
        Request::Info => serde_json::json!({"action":"info"}),
        Request::Begin { name, fingerprint } => serde_json::json!({
            "action":"begin", "name":name, "fingerprint":fingerprint
        }),
        Request::Poll {
            activation_id,
            poll_token,
        } => serde_json::json!({
            "action":"poll", "activation_id":activation_id, "poll_token":poll_token
        }),
    };
    let line = format!("{body}\n");
    if line.len() > 4096 {
        return Err(Failure::invalid("pairing request too long"));
    }
    let read = async {
        let mut socket = TcpStream::connect(address).await?;
        socket.write_all(line.as_bytes()).await?;
        let mut reply = Vec::new();
        BufReader::new(socket)
            .take(65537)
            .read_until(b'\n', &mut reply)
            .await?;
        Ok::<_, std::io::Error>(reply)
    };
    let reply = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| Failure::SERVER_OFFLINE)?
        .map_err(|_| Failure::SERVER_OFFLINE)?;
    if reply.len() > 65536 {
        return Err(Failure::invalid("pairing reply too long"));
    }
    serde_json::from_slice(&reply).map_err(|_| Failure::invalid("invalid pairing reply"))
}

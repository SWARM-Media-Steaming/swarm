//! Throughput benchmark server for the TV transport (issue #642).
//!
//! Serves zero bytes over the production peer transport (`listen`, the same
//! TLS, fingerprint allow-list and QUIC settings the media server uses), and
//! over plain TCP as the network baseline. No media is read and no disk is
//! touched, so the client's numbers are the transport's.
//!
//! ```text
//! cargo run --release -p swarm-p2p --example throughput_server -- \
//!     --bind 0.0.0.0:4600 --allow <client certificate fingerprint>
//! ```
//!
//! * `GET /bytes/<n>` over QUIC answers `n` bytes in 64 KiB writes, like the
//!   media server's body loop.
//! * TCP on the same port: send `<n>\n`, receive `n` bytes.
//! * `--delay-ms <rtt>` puts a UDP relay in front of the QUIC endpoint that
//!   adds that round-trip time, to show window-limited throughput without a
//!   real slow link. The relay serves one client at a time.
//!
//! Binds loopback unless told otherwise. A development tool: the TCP baseline
//! has no authentication, so run it on your own network and only while
//! measuring.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use swarm_core::peer::PeerResponseHeader;
use swarm_p2p::endpoint::{listen, read_request, write_response_header};
use swarm_p2p::identity::{fingerprint_der, DeviceIdentity};
use swarm_p2p::pin::AllowedPeers;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};

const MAX_BODY_BYTES: u64 = 512 * 1024 * 1024;
static CHUNK: [u8; 64 * 1024] = [0; 64 * 1024];

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut bind: SocketAddr = "127.0.0.1:0".parse()?;
    let mut allow = Vec::new();
    let mut delay_ms = 0u64;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--bind" => bind = value.parse()?,
            "--allow" => allow.push(value.to_ascii_lowercase()),
            "--delay-ms" => delay_ms = value.parse()?,
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }

    if delay_ms > 0 && !bind.ip().is_loopback() {
        return Err("--delay-ms only works on a loopback --bind".into());
    }

    // Held in memory only: the key has to live as long as this process.
    let generated = rcgen::generate_simple_self_signed(vec!["swarm-device".to_string()])?;
    let identity = DeviceIdentity {
        fingerprint: fingerprint_der(generated.cert.der()),
        cert_der: generated.cert.der().to_vec(),
        key_der: generated.key_pair.serialize_der(),
    };
    let allowed = AllowedPeers::new();
    allowed.replace(allow);

    let endpoint_bind = if delay_ms > 0 {
        "127.0.0.1:0".parse()?
    } else {
        bind
    };
    let endpoint = listen(endpoint_bind, &identity, allowed)?;
    let mut quic_addr = endpoint.local_addr()?;
    if delay_ms > 0 {
        quic_addr = spawn_delay_relay(bind, quic_addr, Duration::from_millis(delay_ms) / 2).await?;
    }
    let tcp = TcpListener::bind(SocketAddr::new(bind.ip(), quic_addr.port())).await?;
    println!("addr={quic_addr} fingerprint={}", identity.fingerprint);

    tokio::spawn(serve_tcp(tcp));
    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(async move {
            let connection = match incoming.await {
                Ok(connection) => connection,
                Err(error) => return eprintln!("handshake refused: {error}"),
            };
            while let Ok((send, recv)) = connection.accept_bi().await {
                tokio::spawn(async move {
                    // A client closing a body early is part of the benchmark.
                    let _ = serve_stream(send, recv).await;
                });
            }
            let stats = connection.stats();
            eprintln!(
                "connection closed: sent_packets={} lost_packets={} rtt_ms={} cwnd={}",
                stats.path.sent_packets,
                stats.path.lost_packets,
                stats.path.rtt.as_millis(),
                stats.path.cwnd,
            );
        });
    }
    Ok(())
}

async fn serve_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) -> Result<(), Failure> {
    let request = read_request(&mut recv).await?;
    let len = request
        .path
        .strip_prefix("/bytes/")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|len| *len <= MAX_BODY_BYTES);
    let header = PeerResponseHeader {
        status: if len.is_some() { 200 } else { 404 },
        len: len.unwrap_or(0),
        content_type: None,
        content_range: None,
        etag: None,
    };
    // Like the media server, give up as soon as the client drops the
    // response: a blocked write is not always told.
    let stopped = send.stopped();
    let send_response = async {
        write_response_header(&mut send, &header).await?;
        let mut left = header.len;
        while left > 0 {
            let take = left.min(CHUNK.len() as u64) as usize;
            send.write_all(&CHUNK[..take]).await?;
            left -= take as u64;
        }
        Ok::<(), Failure>(())
    };
    tokio::select! {
        biased;
        sent = send_response => sent?,
        _ = stopped => return Ok(()),
    }
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}

async fn serve_tcp(listener: TcpListener) {
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(async move {
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            if (&mut socket).take(32).read_line(&mut line).await.is_err() {
                return;
            }
            let Ok(mut left) = line.trim().parse::<u64>() else {
                return;
            };
            left = left.min(MAX_BODY_BYTES);
            while left > 0 {
                let take = left.min(CHUNK.len() as u64) as usize;
                if socket.write_all(&CHUNK[..take]).await.is_err() {
                    return;
                }
                left -= take as u64;
            }
            let _ = socket.shutdown().await;
        });
    }
}

/// Forwards datagrams between the latest client and `server`, holding each one
/// for `one_way` while keeping their order.
async fn spawn_delay_relay(
    bind: SocketAddr,
    server: SocketAddr,
    one_way: Duration,
) -> Result<SocketAddr, Failure> {
    let front = Arc::new(UdpSocket::bind(bind).await?);
    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    back.connect(server).await?;
    let address = front.local_addr()?;
    let client = Arc::new(std::sync::Mutex::new(None::<SocketAddr>));

    let to_server = delayed_queue(Arc::clone(&back), None, one_way);
    let to_client = delayed_queue(Arc::clone(&front), Some(Arc::clone(&client)), one_way);
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 65_535];
        while let Ok((len, from)) = front.recv_from(&mut buffer).await {
            *client.lock().unwrap() = Some(from);
            let _ = to_server.send((tokio::time::Instant::now(), buffer[..len].to_vec()));
        }
    });
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 65_535];
        while let Ok(len) = back.recv(&mut buffer).await {
            let _ = to_client.send((tokio::time::Instant::now(), buffer[..len].to_vec()));
        }
    });
    Ok(address)
}

type Datagram = (tokio::time::Instant, Vec<u8>);

/// `peer` is `None` for a connected socket.
fn delayed_queue(
    socket: Arc<UdpSocket>,
    peer: Option<Arc<std::sync::Mutex<Option<SocketAddr>>>>,
    delay: Duration,
) -> tokio::sync::mpsc::UnboundedSender<Datagram> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Datagram>();
    tokio::spawn(async move {
        while let Some((arrived, datagram)) = receiver.recv().await {
            tokio::time::sleep_until(arrived + delay).await;
            let _ = match &peer {
                None => socket.send(&datagram).await,
                Some(peer) => {
                    let to = *peer.lock().unwrap();
                    match to {
                        Some(to) => socket.send_to(&datagram, to).await,
                        None => continue,
                    }
                }
            };
        }
    });
    sender
}

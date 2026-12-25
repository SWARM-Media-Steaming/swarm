//! A media server small enough for a client's end-to-end test (issue #709).
//!
//! It uses the production peer transport (`listen`: the same TLS, fingerprint
//! allow-list and QUIC settings as the media server) and serves one made-up
//! movie from memory. A Kotlin test starts it, connects with pinned
//! certificates, loads the catalog and reads a range of the movie.
//!
//! ```text
//! cargo build -p swarm-p2p --example test_peer
//! target/debug/examples/test_peer --allow <client certificate fingerprint>
//! ```
//!
//! Prints `addr=<ip:port> fingerprint=<sha256>` when ready. Always binds
//! loopback, reads no files and stops when its standard input closes.

use swarm_core::peer::{ByteRange, ContentRange, PeerRequest, PeerResponseHeader};
use swarm_p2p::endpoint::{listen, read_request, write_response_header};
use swarm_p2p::identity::{fingerprint_der, DeviceIdentity};
use swarm_p2p::pin::AllowedPeers;
use tokio::io::AsyncReadExt;

const ENTRY_KEY: &str = "0123456789abcdef01234567";
const MEDIA_LEN: u64 = 300_000;

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut allow = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--allow" => allow.push(value.to_ascii_lowercase()),
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }

    let generated = rcgen::generate_simple_self_signed(vec!["swarm-device".to_string()])?;
    let identity = DeviceIdentity {
        fingerprint: fingerprint_der(generated.cert.der()),
        cert_der: generated.cert.der().to_vec(),
        key_der: generated.key_pair.serialize_der(),
    };
    let allowed = AllowedPeers::new();
    allowed.replace(allow);
    let endpoint = listen("127.0.0.1:0".parse()?, &identity, allowed)?;
    println!(
        "addr={} fingerprint={}",
        endpoint.local_addr()?,
        identity.fingerprint
    );

    // Nothing outlives the test that started this, even one that was killed.
    tokio::spawn(async {
        let mut rest = Vec::new();
        let _ = tokio::io::stdin().read_to_end(&mut rest).await;
        std::process::exit(0);
    });

    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(async move {
            let connection = match incoming.await {
                Ok(connection) => connection,
                Err(error) => return eprintln!("handshake refused: {error}"),
            };
            while let Ok((send, recv)) = connection.accept_bi().await {
                tokio::spawn(async move {
                    if let Err(error) = serve_stream(send, recv).await {
                        eprintln!("request failed: {error}");
                    }
                });
            }
        });
    }
    Ok(())
}

async fn serve_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) -> Result<(), Failure> {
    let request = read_request(&mut recv).await?;
    let (header, body) = respond(&request);
    write_response_header(&mut send, &header).await?;
    send.write_all(&body).await?;
    send.finish()?;
    let _ = send.stopped().await;
    Ok(())
}

fn respond(request: &PeerRequest) -> (PeerResponseHeader, Vec<u8>) {
    let path = request.path.split('?').next().unwrap_or_default();
    match path {
        "/catalog/thumbprint" => json(serde_json::json!({ "thumbprint": "v1", "entry_count": 1 })),
        "/catalog/manifest" => json(serde_json::json!({
            "thumbprint": "v1",
            "entries": [{
                "entry_key": ENTRY_KEY,
                "fingerprint": "sample-fp-v1:test",
                "kind": "movie",
                "title": "Test Pattern",
                "size": MEDIA_LEN,
                "duration_secs": 60.0,
            }],
        })),
        _ if path == format!("/media/{ENTRY_KEY}") => media(request.range),
        _ => (header(404, 0), Vec::new()),
    }
}

/// Byte `i` of the movie is `i % 251`, so a test can check any range of it.
fn media(range: Option<ByteRange>) -> (PeerResponseHeader, Vec<u8>) {
    let (start, end) = match range {
        None => (0, MEDIA_LEN - 1),
        Some(ByteRange::FromTo { start, end }) => {
            (start, end.unwrap_or(MEDIA_LEN - 1).min(MEDIA_LEN - 1))
        }
        Some(ByteRange::Suffix { last }) => (MEDIA_LEN.saturating_sub(last), MEDIA_LEN - 1),
    };
    if start > end {
        return (header(416, 0), Vec::new());
    }
    let body: Vec<u8> = (start..=end).map(|index| (index % 251) as u8).collect();
    let mut response = header(if range.is_some() { 206 } else { 200 }, body.len() as u64);
    response.content_type = Some("video/mp4".into());
    response.content_range = range.map(|_| ContentRange {
        start,
        end,
        total: MEDIA_LEN,
    });
    (response, body)
}

fn json(value: serde_json::Value) -> (PeerResponseHeader, Vec<u8>) {
    let body = value.to_string().into_bytes();
    let mut response = header(200, body.len() as u64);
    response.content_type = Some("application/json".into());
    (response, body)
}

fn header(status: u16, len: u64) -> PeerResponseHeader {
    PeerResponseHeader {
        status,
        len,
        content_type: None,
        content_range: None,
        etag: None,
    }
}

//! Issue #642: "Seeking and early stream closing still work without starving
//! the connection."
//!
//! The TV now lets the server send 2 MiB ahead on every response. Five such
//! responses are more than quinn's default 10 MB send window, which 250 KB
//! windows never filled. While that window is full a write reports "blocked"
//! without saying the TV stopped the stream, and a stream that has also used
//! its own 2 MiB is never woken again. A body loop that only awaits its writes
//! then never lets the stream go: each one keeps a request slot and up to
//! 2 MiB of the TV's connection window until the connection dies.
//!
//! The real media server serves the file here. The client uses the TV's
//! windows over a 100 ms round trip and drops each response, as a seek does.

use quinn::crypto::rustls::QuicClientConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use swarm_core::peer::{MediaKind, PeerRequest};
use swarm_media::serve::{accept_loop, MediaService};
use swarm_media::store::{EntryRecord, Library};
use swarm_p2p::endpoint::{listen, send_request, ALPN};
use swarm_p2p::identity::ensure_identity;
use swarm_p2p::pin::{AllowedPeers, PinnedServerVerifier};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::unbounded_channel;
use tokio::time::Instant;

/// `STREAM_RECEIVE_WINDOW_BYTES` and `CONNECTION_RECEIVE_WINDOW_BYTES` in the TV app.
const TV_STREAM_WINDOW: u32 = 2 * 1024 * 1024;
const TV_CONNECTION_WINDOW: u32 = 64 * 1024 * 1024;
const SEGMENT_BYTES: u64 = 2_500_000;
const ENTRY_KEY: &str = "0123456789abcdef01234567";
/// More than 10 MB of windows open at once: five or more responses.
const PARALLEL: u64 = 8;
const DROPS_EACH: u64 = 30;
/// Long enough for a response to use up its window before it is dropped.
const HOLD: Duration = Duration::from_millis(60);
const ONE_WAY_DELAY: Duration = Duration::from_millis(50);

fn request() -> PeerRequest {
    PeerRequest {
        path: format!("/media/{ENTRY_KEY}"),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    }
}

fn entry() -> EntryRecord {
    EntryRecord {
        entry_key: ENTRY_KEY.into(),
        relative_path: "segment.mkv".into(),
        kind: MediaKind::Movie,
        title: "Segment".into(),
        size: SEGMENT_BYTES,
        modified_time: 0,
        fingerprint: "fingerprint".into(),
        artist: None,
        album: None,
        track_number: None,
        show_title: None,
        season: None,
        episode: None,
        year: None,
        duration_secs: None,
        video: None,
        audio: None,
        scraped_title: None,
        episode_title: None,
        genres: vec![],
        artwork_version: 0,
        cast: vec![],
        overview: None,
        rating: None,
        community_rating: None,
        community_rating_votes: None,
        parent_entry_key: None,
        extra_type: None,
        extra_title: None,
        extra_relative_path: None,
        extra_category_path: None,
        added_at_ms: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_lets_go_of_every_response_the_tv_drops() {
    let root = tempfile::tempdir().unwrap();
    let media_root = root.path().join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    std::fs::write(
        media_root.join("segment.mkv"),
        vec![0u8; SEGMENT_BYTES as usize],
    )
    .unwrap();
    let library = Library::open(root.path().join("library.sqlite").to_str().unwrap())
        .await
        .unwrap();
    library.upsert(&entry()).await.unwrap();
    let service = Arc::new(MediaService::new(Arc::new(library), media_root));

    let server = ensure_identity(&root.path().join("server")).unwrap();
    let tv = ensure_identity(&root.path().join("tv")).unwrap();
    let allowed = AllowedPeers::new();
    allowed.insert(&tv.fingerprint);
    let endpoint = listen("127.0.0.1:0".parse().unwrap(), &server, allowed).unwrap();
    let address = delayed(endpoint.local_addr().unwrap()).await;
    tokio::spawn(accept_loop(endpoint, service));

    let mut tls = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(PinnedServerVerifier::new(&server.fingerprint))
        .with_client_auth_cert(
            vec![CertificateDer::from(tv.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(tv.key_der.clone())),
        )
        .unwrap();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut transport = quinn::TransportConfig::default();
    transport.stream_receive_window(TV_STREAM_WINDOW.into());
    transport.receive_window(TV_CONNECTION_WINDOW.into());
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
    config.transport_config(Arc::new(transport));
    let mut client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    client.set_default_client_config(config);
    let connection = client
        .connect(address, "swarm-peer")
        .unwrap()
        .await
        .unwrap();

    let viewers: Vec<_> = (0..PARALLEL)
        .map(|_| {
            let connection = connection.clone();
            tokio::spawn(async move {
                let mut dropped = 0;
                for _ in 0..DROPS_EACH {
                    let answer = tokio::time::timeout(
                        Duration::from_secs(10),
                        send_request(&connection, &request()),
                    )
                    .await;
                    let Ok(answer) = answer else { break };
                    let (header, mut body) = answer.unwrap();
                    assert_eq!((header.status, header.len), (200, SEGMENT_BYTES));
                    tokio::time::sleep(HOLD).await;
                    body.stop(0u32.into()).unwrap();
                    dropped += 1;
                }
                dropped
            })
        })
        .collect();
    let mut dropped = 0u64;
    for viewer in viewers {
        dropped += viewer.await.unwrap();
    }

    // A lost reset is sent again, so the count may exceed the drops.
    let released = || connection.stats().frame_rx.reset_stream;
    let waited = std::time::Instant::now();
    while released() < dropped && waited.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        dropped,
        PARALLEL * DROPS_EACH,
        "the server stopped answering"
    );
    assert!(
        released() >= dropped,
        "the server let go of only {} of {dropped} dropped responses; the rest \
         hold their request slot and window until the connection ends",
        released()
    );
}

/// A relay that adds [`ONE_WAY_DELAY`] each way between one client and `server`.
async fn delayed(server: SocketAddr) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    back.connect(server).await.unwrap();
    let address = front.local_addr().unwrap();
    let client = Arc::new(OnceLock::new());

    let (up, mut up_queue) = unbounded_channel::<(Instant, Vec<u8>)>();
    let (down, mut down_queue) = unbounded_channel::<(Instant, Vec<u8>)>();
    let (socket, sender) = (Arc::clone(&front), Arc::clone(&client));
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 65_535];
        while let Ok((len, from)) = socket.recv_from(&mut buffer).await {
            let _ = sender.set(from);
            let _ = up.send((Instant::now() + ONE_WAY_DELAY, buffer[..len].to_vec()));
        }
    });
    let socket = Arc::clone(&back);
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 65_535];
        while let Ok(len) = socket.recv(&mut buffer).await {
            let _ = down.send((Instant::now() + ONE_WAY_DELAY, buffer[..len].to_vec()));
        }
    });
    tokio::spawn(async move {
        while let Some((due, datagram)) = up_queue.recv().await {
            tokio::time::sleep_until(due).await;
            let _ = back.send(&datagram).await;
        }
    });
    tokio::spawn(async move {
        while let Some((due, datagram)) = down_queue.recv().await {
            tokio::time::sleep_until(due).await;
            let _ = front.send_to(&datagram, *client.get().unwrap()).await;
        }
    });
    address
}

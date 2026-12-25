//! Issue #711: "Connections on it use the same pinned certificates and approved
//! device list as every other connection. Unknown devices are refused as they
//! are today."
//!
//! The port opened on the router leads straight to the server's QUIC listener,
//! so a device the owner removed can now dial it from anywhere, at any time. It
//! still holds whatever the server gave it while it was approved, including the
//! TLS session tickets that let a client reconnect without showing its
//! certificate again. None of that may get it back in.

use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use swarm_core::peer::PeerRequest;
use swarm_media::roots::MediaRoot;
use swarm_p2p::identity::{ensure_identity, DeviceIdentity};
use swarm_p2p::pin::PinnedServerVerifier;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

/// Never given a router, so nothing here can reach a real one.
async fn start_server(base: &std::path::Path) -> Arc<ServerCore> {
    let media = base.join("media");
    std::fs::create_dir_all(&media).unwrap();
    ServerCore::start(ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".into(),
            path: media,
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    })
    .await
    .unwrap()
}

/// A client that keeps what the server gave it from one connection to the next,
/// as any ordinary TLS client does.
fn device(identity: &DeviceIdentity, server: &str) -> quinn::Endpoint {
    let chain = vec![CertificateDer::from(identity.cert_der.clone())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone()));
    let mut tls = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(PinnedServerVerifier::new(server))
        .with_client_auth_cert(chain, key)
        .unwrap();
    tls.alpn_protocols = vec![swarm_p2p::endpoint::ALPN.to_vec()];
    let quic = QuicClientConfig::try_from(tls).unwrap();
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(quic)));
    endpoint
}

/// Dials the server and asks for the library. `None` if it was refused.
async fn ask(device: &quinn::Endpoint, server: &ServerCore) -> Option<(u16, quinn::Connection)> {
    let request = PeerRequest {
        path: "/catalog/thumbprint".into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    };
    let dial = async {
        let connecting = device.connect(server.listen_addr, "swarm-peer").unwrap();
        let connection = connecting.await.ok()?;
        // The client side can finish first; a refusal then ends the request.
        let (header, _body) = swarm_p2p::endpoint::send_request(&connection, &request)
            .await
            .ok()?;
        Some((header.status, connection))
    };
    tokio::time::timeout(Duration::from_secs(10), dial)
        .await
        .expect("the server neither answered nor refused")
}

#[tokio::test]
async fn a_removed_device_cannot_come_back_with_an_old_session() {
    let base = tempfile::tempdir().unwrap();
    let server = start_server(base.path()).await;
    let tv = ensure_identity(&base.path().join("tv")).unwrap();
    let kept = device(&tv, &server.identity.fingerprint);

    server.allowed.insert(&tv.fingerprint);
    let (status, first) = ask(&kept, &server).await.expect("approved, so let in");
    assert_eq!(status, 200);

    server.remove_my_device(&tv.fingerprint).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), first.closed())
        .await
        .expect("the removed device is disconnected");
    assert!(!server.allowed.contains(&tv.fingerprint));

    // Without anything kept from before, it is refused.
    let fresh = device(&tv, &server.identity.fingerprint);
    assert!(ask(&fresh, &server).await.is_none(), "let in from scratch");

    // More often than the server hands out tickets at a time.
    let mut answers = Vec::new();
    for _ in 0..4 {
        if let Some((status, connection)) = ask(&kept, &server).await {
            tokio::time::sleep(Duration::from_millis(500)).await;
            answers.push((status, connection.close_reason()));
        }
    }
    assert!(
        answers.is_empty(),
        "a removed device was let back in and served {} of 4 times (status, closed by the server): {answers:?}",
        answers.len()
    );
}

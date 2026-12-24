//! Issue #677: "The demo server must accept a joined Roku over HTTP without a
//! code, and stop accepting it when its membership ends."
//!
//! Fire TV's QUIC connection is closed as soon as its approval is withdrawn,
//! downloads included. This checks the HTTPS path does the same: a response
//! that is still being sent must not outlive the membership.

use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use swarm_media::roots::MediaRoot;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

/// Takes minutes at the demo's upload limit, so it cannot simply finish.
const FILE_BYTES: u64 = 256 * 1024 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn a_download_in_progress_ends_with_the_membership() {
    let base = tempfile::tempdir().unwrap();
    let media = base.path().join("media");
    std::fs::create_dir_all(media.join("movies")).unwrap();
    std::fs::File::create(media.join("movies/a.mp4")).unwrap().set_len(FILE_BYTES).unwrap();
    let config = ServerConfig {
        media_roots: vec![MediaRoot { label: "local".into(), path: media, asset_type: Default::default() }],
        scan_options: Default::default(),
        data_dir: base.path().join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    };
    let core = ServerCore::start_with_demo_mode(config, true, true).await.unwrap();
    core.wait_for_scan().await.unwrap();
    let film = core.library.list().await.unwrap().remove(0).entry_key;
    let backend = core
        .start_demo_https_backend("127.0.0.1:0".parse().unwrap(), "https://demo.example")
        .await
        .unwrap();

    // What a roster sync does for a joined Roku.
    let secret = "5".repeat(64);
    let member = hex::encode(Sha256::digest(secret.as_bytes()));
    core.allowed.replace_remote([(member, Instant::now() + Duration::from_secs(3600))]);

    let url = format!("http://{backend}/media/{film}");
    let http = reqwest::Client::new();
    let mut download = http.get(&url).bearer_auth(&secret).send().await.unwrap();
    assert_eq!(download.status(), 200);
    download.chunk().await.unwrap().expect("a first chunk");

    // The next sync no longer lists it. `resync` tells open connections.
    core.allowed.replace_remote([]);
    core.resync().await.unwrap();
    assert_eq!(http.get(&url).bearer_auth(&secret).send().await.unwrap().status(), 401);

    let mut received = 0;
    let rest = async {
        while let Ok(Some(chunk)) = download.chunk().await {
            received += chunk.len();
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(15), rest).await.is_ok();
    assert!(ended, "the film was still being sent 15 s after the membership ended ({received} more bytes)");
}

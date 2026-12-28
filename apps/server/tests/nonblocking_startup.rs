//! A real user hit this: their library was ~11,000 files on a network
//! share, and `ServerCore::start()` used to await the entire initial scan
//! inline before returning. Since every Tauri command builds/reuses this
//! same core through a `OnceCell`, the very first command after launch —
//! and therefore *every* command from *every* tab, since they all await the
//! same in-flight future — blocked on the whole scan. The app was
//! unresponsive (every tab stuck on "Loading…") for as long as the scan
//! took, which for a large network-mounted library is many minutes.
//!
//! Proves `start()` no longer does this: it returns before the scan has run,
//! and a command that doesn't itself touch scanning (like
//! `status()`) stays responsive even while the initial scan is still
//! running in the background.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use swarm_media::roots::MediaRoot;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

fn config(data_dir: std::path::PathBuf, media_root: std::path::PathBuf) -> ServerConfig {
    ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".to_string(),
            path: media_root,
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir,
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    }
}

/// `start()` must hand back the core with the initial scan still to do, whatever
/// the library size. This asserts that order directly: comparing `start()`
/// durations failed on shared CI runners, where disk noise alone separates two
/// identical starts by most of a second.
#[tokio::test]
async fn start_returns_before_the_initial_scan() {
    let base =
        std::env::temp_dir().join(format!("swarm-nonblocking-startup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let media_root = base.join("media");
    for i in 0..1000 {
        let path = media_root.join(format!("movies/Movie {i}/Movie.{i}.mkv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
    }

    let core = ServerCore::start(config(base.join("data"), media_root))
        .await
        .unwrap();
    assert!(
        core.initial_scan_pending(),
        "start() waited for the initial scan instead of leaving it in the background"
    );

    // The background scan does still genuinely happen and finish correctly
    // — this isn't "the scan silently never runs", just "it doesn't block
    // startup".
    let report = core.wait_for_scan().await.unwrap();
    assert_eq!(report.added, 1000);
    assert_eq!(core.library.entry_count().await.unwrap(), 1000);

    let _ = std::fs::remove_dir_all(&base);
}

/// The real symptom: every OTHER command (not just start() itself) was
/// blocked by one in-flight scan. `status()` never touches scan_lock, so it
/// must stay responsive whether or not a scan happens to still be running —
/// wrapped in a timeout so a regression fails fast instead of hanging.
#[tokio::test]
async fn other_commands_stay_responsive_during_the_initial_scan() {
    let base =
        std::env::temp_dir().join(format!("swarm-nonblocking-commands-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    for i in 0..1000 {
        let path = media_root.join(format!("movies/Movie {i}/Movie.{i}.mkv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![7u8; 4096]).unwrap();
    }

    let core = ServerCore::start(config(base.join("data"), media_root))
        .await
        .unwrap();

    // Deliberately not waiting for the scan here — status() must respond
    // regardless of whether it's still in flight. The timeout only has to
    // distinguish "responds" from "hangs on scan_lock", so a CI-safe 2s is
    // plenty — a real regression blocks until the whole 1000-file scan ends.
    let status = tokio::time::timeout(Duration::from_secs(2), core.status())
        .await
        .expect("status() must not block on an in-progress scan")
        .unwrap();
    // Whichever state we happened to catch it in, it must be a real,
    // internally-consistent snapshot, not a hang.
    assert!(status.entry_count <= 1000);

    let report = core.wait_for_scan().await.unwrap();
    assert_eq!(report.added, 1000);

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn immediate_manual_rescan_reuses_the_in_flight_startup_scan() {
    let base = std::env::temp_dir().join(format!(
        "swarm-reuse-startup-scan-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let media_root = base.join("media");
    std::fs::create_dir_all(&media_root).unwrap();
    for i in 0..1000 {
        let path = media_root.join(format!("movies/Movie {i}/Movie.{i}.mkv"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7u8; 4096]).unwrap();
    }

    let core = ServerCore::start(config(base.join("data"), media_root))
        .await
        .unwrap();
    assert!(core.initial_scan_pending());

    let joined = core
        .rescan_cancellable(None, Arc::new(AtomicBool::new(false)))
        .await
        .unwrap();
    assert_eq!(joined.added, 1000);
    assert_eq!(joined.unchanged, 0);

    // Once startup is complete, a later explicit scan remains a real scan.
    let subsequent = core
        .rescan_cancellable(None, Arc::new(AtomicBool::new(false)))
        .await
        .unwrap();
    assert_eq!(subsequent.added, 0);
    assert_eq!(subsequent.unchanged, 1000);

    let _ = std::fs::remove_dir_all(&base);
}

//! Adhoc artwork refresh (issue #530): a TV "Report a problem → Artwork"
//! report re-scrapes the reported asset for missing metadata/artwork in the
//! background, while every other category stays triage-only and a missing
//! scrape key disables the refresh without failing the report.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use swarm_core::peer::{ClientErrorReport, PeerRequest};
use swarm_media::scan::scan_root;
use swarm_media::scrape::ScrapeConfig;
use swarm_media::serve::MediaService;
use swarm_media::store::{ArtworkRefreshEnqueue, Library};

fn report_request(report: ClientErrorReport) -> PeerRequest {
    PeerRequest {
        path: "/errors/report".into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: Some(report),
        like: None,
    }
}

fn artwork_report(entry_key: &str) -> ClientErrorReport {
    ClientErrorReport {
        device_id: "fire-tv-1".into(),
        device_name: "Living Room Fire TV".into(),
        entry_key: Some(entry_key.into()),
        asset_title: Some("Heat".into()),
        kind: Some("movie".into()),
        message: "User reported a Artwork problem from the Fire TV.".into(),
        context: None,
        occurred_at_ms: 1_700_000_000_000,
    }
}

fn playback_report(entry_key: &str) -> ClientErrorReport {
    ClientErrorReport {
        message: "User reported a Playback Video problem from the Fire TV.".into(),
        ..artwork_report(entry_key)
    }
}

fn fixture_root(tag: &str) -> std::path::PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "swarm-adhoc-{tag}-{}-{}-{}",
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("movies/Heat (1995)")).unwrap();
    std::fs::write(
        root.join("movies/Heat (1995)/Heat.1995.mkv"),
        vec![0u8; 10],
    )
    .unwrap();
    root
}

async fn scanned_service(tag: &str) -> (MediaService, Arc<Library>, String, std::path::PathBuf) {
    let root = fixture_root(tag);
    let library = Arc::new(
        Library::open(root.join("library.sqlite").to_str().unwrap())
            .await
            .unwrap(),
    );
    scan_root(&library, &root).await.unwrap();
    let entry_key = library.list().await.unwrap().pop().unwrap().entry_key;
    let service = MediaService::new(library.clone(), root.clone());
    (service, library, entry_key, root)
}

/// Minimal TMDb stand-in: search + details + the two image sizes the
/// details payload points at. IntroDB has no route (404), which the
/// scraper tolerates — same shape as the bulk-scrape mock tests.
async fn spawn_mock_tmdb() -> String {
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    let router = Router::new()
        .route(
            "/search/movie",
            get(|| async { Json(json!({"results": [{"id": 1}]})) }),
        )
        .route(
            "/movie/1",
            get(|| async {
                Json(json!({
                    "title": "Heat",
                    "genres": [{"name": "Crime"}],
                    "overview": "A complete test record.",
                    "poster_path": "/poster.jpg",
                    "backdrop_path": "/backdrop.jpg",
                    "credits": {"cast": [{"name": "Al Pacino", "character": "Vincent Hanna"}]},
                    "release_dates": {"results": [{"iso_3166_1": "US", "release_dates": [{"certification": "R"}]}]},
                    "vote_average": 8.3,
                    "vote_count": 100
                }))
            }),
        )
        .route("/w342/poster.jpg", get(|| async { [1u8, 2, 3] }))
        .route("/w1280/backdrop.jpg", get(|| async { [4u8, 5, 6] }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

fn mock_config(base: &str) -> ScrapeConfig {
    ScrapeConfig {
        tmdb_api_key: Some("key".into()),
        tmdb_api_base: Some(base.into()),
        tmdb_image_base: Some(base.into()),
        introdb_api_base: Some(base.into()),
        ..Default::default()
    }
}

/// Full end-to-end proof against a mock TMDb. Needs a loopback listener,
/// so it runs on CI/dev machines rather than in a network-sandboxed shell.
#[tokio::test]
async fn artwork_report_triggers_background_rescrape_of_reported_asset() {
    let (service, library, entry_key, root) = scanned_service("trigger").await;
    let base = spawn_mock_tmdb().await;
    service.set_adhoc_scrape_config(Some(mock_config(&base)));

    let before = library.get(&entry_key).await.unwrap().unwrap();
    assert_eq!(before.scraped_title, None);
    let thumbprint_before = library.thumbprint().await.unwrap();

    let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
    assert_eq!(resolved.header.status, 204);
    // The report itself is persisted for triage regardless of refresh outcome.
    assert_eq!(library.client_error_count().await.unwrap(), 1);

    // The refresh runs on the queue worker. Wait for the title to leave the
    // queue, which happens only after the whole refresh (metadata *and*
    // artwork) is done. Polling for the title alone raced the artwork save.
    let mut finished = false;
    for _ in 0..200 {
        if library.artwork_refresh_queue_len().await.unwrap() == 0 {
            finished = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(finished, "adhoc refresh never finished");
    let updated = library.get(&entry_key).await.unwrap().unwrap();
    assert!(updated.scraped_title.is_some(), "adhoc refresh never populated scraped metadata");
    assert_eq!(updated.scraped_title.as_deref(), Some("Heat"));
    assert!(
        updated.artwork_version > before.artwork_version,
        "artwork save must bump the version TVs key their art URLs on"
    );
    assert_ne!(
        library.thumbprint().await.unwrap(),
        thumbprint_before,
        "catalog thumbprint must change so /catalog/changes wakes TVs"
    );
    std::fs::remove_dir_all(&root).ok();
}

/// Scrape config that never needs a socket: nothing should be fetched with
/// it, so the unreachable base only matters if a refresh wrongly fires —
/// and even then the attempt fails closed with the entry untouched.
fn unreachable_config() -> ScrapeConfig {
    ScrapeConfig {
        tmdb_api_key: Some("key".into()),
        tmdb_api_base: Some("http://127.0.0.1:1".into()),
        tmdb_image_base: Some("http://127.0.0.1:1".into()),
        introdb_api_base: Some("http://127.0.0.1:1".into()),
        ..Default::default()
    }
}

/// Waits (up to 5 s) for the queue worker to have started `count` refreshes.
async fn wait_for_refreshes(service: &MediaService, library: &Library, count: u64) {
    let started = std::time::Instant::now();
    for _ in 0..100 {
        if service.adhoc_refresh_spawn_count() >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!(
        "expected {count} adhoc refreshes, saw {} after {:?} with {} still queued",
        service.adhoc_refresh_spawn_count(),
        started.elapsed(),
        library.artwork_refresh_queue_len().await.unwrap(),
    );
}

#[tokio::test]
async fn artwork_report_spawns_refresh_when_key_configured() {
    let (service, library, entry_key, root) = scanned_service("spawn").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
    assert_eq!(resolved.header.status, 204);
    // Queued by /errors/report and picked up by the background worker.
    wait_for_refreshes(&service, &library, 1).await;

    // The unreachable provider fails the background attempt closed: the
    // report is kept and the entry is left exactly as it was.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(library.client_error_count().await.unwrap(), 1);
    let row = library.get(&entry_key).await.unwrap().unwrap();
    assert_eq!(row.scraped_title, None);
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test]
async fn non_artwork_report_does_not_trigger_rescrape() {
    let (service, library, entry_key, root) = scanned_service("other-category").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    let resolved = service.resolve(&report_request(playback_report(&entry_key))).await;
    assert_eq!(resolved.header.status, 204);
    assert_eq!(library.client_error_count().await.unwrap(), 1);

    // No refresh is even spawned for other categories: nothing to wait for.
    assert_eq!(service.adhoc_refresh_spawn_count(), 0);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let row = library.get(&entry_key).await.unwrap().unwrap();
    assert_eq!(row.scraped_title, None);
    std::fs::remove_dir_all(&root).ok();
}

#[tokio::test]
async fn artwork_report_without_scrape_key_is_triage_only() {
    let (service, library, entry_key, root) = scanned_service("no-key").await;

    let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
    assert_eq!(resolved.header.status, 204);
    assert_eq!(library.client_error_count().await.unwrap(), 1);

    assert_eq!(service.adhoc_refresh_spawn_count(), 0);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let row = library.get(&entry_key).await.unwrap().unwrap();
    assert_eq!(row.scraped_title, None);
    std::fs::remove_dir_all(&root).ok();
}

/// Abuse guard (issue #531): replaying the same artwork report — a stuck
/// retry loop or a hostile client hammering `/errors/report` — must not
/// stack provider scrapes. Every repeat is still persisted for triage; the
/// title is refreshed once, and a repeat after that waits out the per-title
/// cooldown in the queue (at most one waiting row) rather than running again.
#[tokio::test]
async fn repeat_artwork_report_for_same_entry_spawns_once() {
    let (service, library, entry_key, root) = scanned_service("repeat").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    for _ in 0..5 {
        let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
        assert_eq!(resolved.header.status, 204);
    }
    assert_eq!(library.client_error_count().await.unwrap(), 5);
    wait_for_refreshes(&service, &library, 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(service.adhoc_refresh_spawn_count(), 1);
    assert!(library.artwork_refresh_queue_len().await.unwrap() <= 1);
    std::fs::remove_dir_all(&root).ok();
}

async fn scanned_two_movie_service(
    tag: &str,
) -> (MediaService, Arc<Library>, Vec<String>, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "swarm-adhoc-{tag}-{}-{}",
        std::process::id(),
        nanos
    ));
    let _ = std::fs::remove_dir_all(&root);
    for (title, file) in [
        ("Heat (1995)", "Heat.1995.mkv"),
        ("Aliens (1986)", "Aliens.1986.mkv"),
    ] {
        std::fs::create_dir_all(root.join(format!("movies/{title}"))).unwrap();
        std::fs::write(root.join(format!("movies/{title}/{file}")), vec![0u8; 10]).unwrap();
    }
    let library = Arc::new(
        Library::open(root.join("library.sqlite").to_str().unwrap())
            .await
            .unwrap(),
    );
    scan_root(&library, &root).await.unwrap();
    let mut keys: Vec<String> = library
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.entry_key)
        .collect();
    keys.sort();
    assert_eq!(keys.len(), 2);
    let service = MediaService::new(library.clone(), root.clone());
    (service, library, keys, root)
}

/// Reports for different titles a moment apart are all refreshed, one at a
/// time. The old global 60-second throttle dropped the second one (Dec 2026:
/// Spider-Man refreshed, The Rock 55 s later silently didn't).
#[tokio::test]
async fn rapid_reports_for_different_entries_are_all_refreshed() {
    let (service, library, keys, root) = scanned_two_movie_service("burst").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    for key in &keys {
        let resolved = service.resolve(&report_request(artwork_report(key))).await;
        assert_eq!(resolved.header.status, 204);
    }
    assert_eq!(library.client_error_count().await.unwrap(), 2);
    wait_for_refreshes(&service, &library, 2).await;
    for _ in 0..100 {
        if library.artwork_refresh_queue_len().await.unwrap() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(library.artwork_refresh_queue_len().await.unwrap(), 0);
    std::fs::remove_dir_all(&root).ok();
}

/// The queue lives in SQLite, so a title queued before a restart is refreshed
/// once the server comes back and loads its scrape key.
#[tokio::test]
async fn queued_refresh_survives_a_restart() {
    let (_old_service, library, entry_key, root) = scanned_service("restart").await;
    let queued = library
        .enqueue_artwork_refresh(&entry_key, 1_000, 60_000, 100)
        .await
        .unwrap();
    assert_eq!(queued, ArtworkRefreshEnqueue::Queued { run_after_ms: 1_000 });

    let restarted = MediaService::new(library.clone(), root.clone());
    restarted.set_adhoc_scrape_config(Some(unreachable_config()));
    wait_for_refreshes(&restarted, &library, 1).await;
    for _ in 0..100 {
        if library.artwork_refresh_queue_len().await.unwrap() == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(library.artwork_refresh_queue_len().await.unwrap(), 0);
    std::fs::remove_dir_all(&root).ok();
}

/// A title refreshed recently waits for its cooldown instead of being dropped;
/// a title already waiting is not added twice; unknown keys and a full queue
/// are refused.
#[tokio::test]
async fn queue_applies_cooldown_dedupe_and_limits() {
    let (_service, library, keys, root) = scanned_two_movie_service("queue-rules").await;
    let (first, second) = (&keys[0], &keys[1]);
    let cooldown = 30 * 60 * 1000;

    library.finish_artwork_refresh(first, 10_000).await.unwrap();
    assert_eq!(
        library.enqueue_artwork_refresh(first, 20_000, cooldown, 100).await.unwrap(),
        ArtworkRefreshEnqueue::Queued { run_after_ms: 10_000 + cooldown },
    );
    assert_eq!(library.next_due_artwork_refresh(20_000).await.unwrap(), None);
    assert_eq!(
        library.next_due_artwork_refresh(10_000 + cooldown).await.unwrap().as_deref(),
        Some(first.as_str()),
    );
    assert_eq!(
        library.enqueue_artwork_refresh(first, 21_000, cooldown, 100).await.unwrap(),
        ArtworkRefreshEnqueue::AlreadyQueued,
    );
    assert_eq!(
        library.enqueue_artwork_refresh("not-a-real-entry", 21_000, cooldown, 100).await.unwrap(),
        ArtworkRefreshEnqueue::UnknownEntry,
    );
    assert_eq!(
        library.enqueue_artwork_refresh(second, 21_000, cooldown, 1).await.unwrap(),
        ArtworkRefreshEnqueue::QueueFull,
    );
    assert_eq!(library.artwork_refresh_queue_len().await.unwrap(), 1);
    std::fs::remove_dir_all(&root).ok();
}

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
use swarm_media::store::Library;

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

    // The refresh runs on a spawned task: poll until TMDb data lands.
    let mut updated = None;
    for _ in 0..200 {
        let row = library.get(&entry_key).await.unwrap().unwrap();
        if row.scraped_title.is_some() {
            updated = Some(row);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let updated = updated.expect("adhoc refresh never populated scraped metadata");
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

#[tokio::test]
async fn artwork_report_spawns_refresh_when_key_configured() {
    let (service, library, entry_key, root) = scanned_service("spawn").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
    assert_eq!(resolved.header.status, 204);
    // Spawned synchronously inside /errors/report handling — no wait needed.
    assert_eq!(service.adhoc_refresh_spawn_count(), 1);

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
/// stack provider scrapes. Every repeat is still persisted for triage, but
/// only the first spawns a refresh.
#[tokio::test]
async fn repeat_artwork_report_for_same_entry_spawns_once() {
    let (service, library, entry_key, root) = scanned_service("repeat").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    for _ in 0..5 {
        let resolved = service.resolve(&report_request(artwork_report(&entry_key))).await;
        assert_eq!(resolved.header.status, 204);
    }
    assert_eq!(library.client_error_count().await.unwrap(), 5);
    assert_eq!(service.adhoc_refresh_spawn_count(), 1);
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

/// Abuse guard (issue #531): a burst of artwork reports across *different*
/// assets must not spawn back-to-back show-wide scrapes either — the global
/// throttle holds the burst to one refresh while every report is kept.
#[tokio::test]
async fn rapid_reports_for_different_entries_spawn_once() {
    let (service, library, keys, root) = scanned_two_movie_service("burst").await;
    service.set_adhoc_scrape_config(Some(unreachable_config()));

    for key in &keys {
        let resolved = service.resolve(&report_request(artwork_report(key))).await;
        assert_eq!(resolved.header.status, 204);
    }
    assert_eq!(library.client_error_count().await.unwrap(), 2);
    assert_eq!(service.adhoc_refresh_spawn_count(), 1);
    std::fs::remove_dir_all(&root).ok();
}

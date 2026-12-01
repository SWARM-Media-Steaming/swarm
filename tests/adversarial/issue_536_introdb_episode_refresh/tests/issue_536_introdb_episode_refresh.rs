//! Issue #536, server: "Only scrape missing data" refreshes stale TheIntroDB
//! results for *episodes*.
//!
//! Acceptance: "After \"Only scrape missing data\", episodes previously cached
//! empty and older than the refresh window are re-queried; other metadata is
//! unchanged."
//!
//! The delivery's own runner test covers a movie. This drives a TV episode
//! through the public scan + `run_bulk_scrape(force = false)` API against a
//! local TMDb/TheIntroDB mock. After the first scrape the mock's TMDb data
//! changes, so any metadata rewrite during a TheIntroDB-only refresh would
//! show up as a changed record.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use swarm_core::peer::SkipSegmentKind;
use swarm_media::roots::{RootResolver, SharedRootResolver};
use swarm_media::scan::scan_root;
use swarm_media::scrape::runner::{run_bulk_scrape, ScrapeConfig};
use swarm_media::store::{ArtworkKind, EntryRecord, Library, INTRODB_REFRESH_WINDOW_MS};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SHOW_ID: u64 = 2734;
const CREDITS_START_MS: u64 = 2_430_000;

#[derive(Default)]
struct Mock {
    tmdb_changed: AtomicBool,
    introdb_has_credits: AtomicBool,
    introdb_hits: AtomicUsize,
    bad_introdb_queries: Mutex<Vec<String>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn start_mock(mock: Arc<Mock>) -> String {
    let details = mock.clone();
    let season = mock.clone();
    let introdb = mock.clone();
    let router = Router::new()
        .route(
            "/search/tv",
            get(|| async { Json(json!({"results": [{"id": SHOW_ID, "name": "Law & Order: Special Victims Unit"}]})) }),
        )
        .route(
            "/tv/2734",
            get(move || {
                let changed = details.tmdb_changed.load(Ordering::SeqCst);
                async move {
                    if changed {
                        Json(json!({
                            "name": "A Different Show",
                            "genres": [{"name": "Comedy"}],
                            "overview": "Rewritten show overview.",
                            "poster_path": "/other.jpg",
                            "backdrop_path": "/other-backdrop.jpg",
                            "credits": {"cast": [{"name": "Somebody Else", "character": "Nobody"}]},
                            "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-Y"}]},
                            "vote_average": 1.0,
                            "vote_count": 1
                        }))
                    } else {
                        Json(json!({
                            "name": "Law & Order: Special Victims Unit",
                            "genres": [{"name": "Crime"}, {"name": "Drama"}],
                            "overview": "Show overview.",
                            "poster_path": "/svu.jpg",
                            "backdrop_path": "/svu-backdrop.jpg",
                            "credits": {"cast": [{"name": "Mariska Hargitay", "character": "Olivia Benson"}]},
                            "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-14"}]},
                            "vote_average": 7.9,
                            "vote_count": 3000
                        }))
                    }
                }
            }),
        )
        .route(
            "/tv/2734/season/1",
            get(move || {
                let changed = season.tmdb_changed.load(Ordering::SeqCst);
                async move {
                    let (name, overview, still) = if changed {
                        ("Rewritten Episode", "Rewritten episode overview.", "/other-still.jpg")
                    } else {
                        ("Payback", "Episode overview.", "/s01e01.jpg")
                    };
                    Json(json!({
                        "poster_path": if changed { "/other-season.jpg" } else { "/svu-s1.jpg" },
                        "episodes": [{"episode_number": 1, "name": name, "overview": overview, "still_path": still}]
                    }))
                }
            }),
        )
        .route(
            "/media",
            get(move |Query(query): Query<HashMap<String, String>>| {
                let mock = introdb.clone();
                async move {
                    mock.introdb_hits.fetch_add(1, Ordering::SeqCst);
                    let expected = [("tmdb_id", "2734"), ("season", "1"), ("episode", "1")];
                    for (key, value) in expected {
                        if query.get(key).map(String::as_str) != Some(value) {
                            mock.bad_introdb_queries.lock().unwrap().push(format!("{query:?}"));
                        }
                    }
                    if mock.introdb_has_credits.load(Ordering::SeqCst) {
                        (
                            StatusCode::OK,
                            Json(json!({"credits": [{"start_ms": CREDITS_START_MS, "end_ms": null}]})),
                        )
                            .into_response()
                    } else {
                        (StatusCode::NOT_FOUND, Json(json!({"error": "not found"}))).into_response()
                    }
                }
            }),
        )
        .route("/img/w342/svu.jpg", get(|| async { [1u8, 1, 1] }))
        .route("/img/w1280/svu-backdrop.jpg", get(|| async { [2u8, 2, 2] }))
        .route("/img/w342/svu-s1.jpg", get(|| async { [3u8, 3, 3] }))
        .route("/img/w780/s01e01.jpg", get(|| async { [4u8, 4, 4] }))
        .route("/img/w342/other.jpg", get(|| async { [9u8, 9, 9] }))
        .route("/img/w1280/other-backdrop.jpg", get(|| async { [9u8, 9, 9] }))
        .route("/img/w342/other-season.jpg", get(|| async { [9u8, 9, 9] }))
        .route("/img/w780/other-still.jpg", get(|| async { [9u8, 9, 9] }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    library: Library,
    config: ScrapeConfig,
    mock: Arc<Mock>,
}

impl Fixture {
    async fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!("adv-536-introdb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("media");
        let season_dir = root.join("Shows/Law & Order Special Victims Unit/Season 1");
        std::fs::create_dir_all(&season_dir).unwrap();
        std::fs::write(season_dir.join("Law.and.Order.SVU.S01E01.mkv"), vec![0u8; 10]).unwrap();
        let library = Library::open(base.join("library.sqlite").to_str().unwrap()).await.unwrap();
        scan_root(&library, &root).await.unwrap();
        let mock = Arc::new(Mock::default());
        let url = start_mock(mock.clone()).await;
        let config = ScrapeConfig {
            tmdb_api_key: Some("key".into()),
            tmdb_api_base: Some(url.clone()),
            tmdb_image_base: Some(format!("{url}/img")),
            introdb_api_base: Some(url),
            ..Default::default()
        };
        Self { base, root, library, config, mock }
    }

    async fn missing_only_scrape(&self) {
        let resolver = SharedRootResolver::new(RootResolver::single(self.root.clone()));
        run_bulk_scrape(&self.library, &resolver, &self.config, &AtomicBool::new(false), None, false)
            .await
            .unwrap();
    }

    async fn entry(&self) -> EntryRecord {
        let entries = self.library.list().await.unwrap();
        assert_eq!(entries.len(), 1, "fixture has exactly one episode");
        entries.into_iter().next().unwrap()
    }

    async fn artwork(&self, key: &str) -> Vec<Option<String>> {
        let mut paths = Vec::new();
        for kind in [ArtworkKind::Poster, ArtworkKind::SeasonPoster, ArtworkKind::Backdrop] {
            paths.push(self.library.artwork(key, kind).await.unwrap().map(|(path, _)| path));
        }
        paths
    }

    fn introdb_hits(&self) -> usize {
        self.mock.introdb_hits.load(Ordering::SeqCst)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

async fn assert_credits_cached(fx: &Fixture, key: &str) {
    let segments = fx.library.introdb_segments_for(key).await.unwrap().unwrap_or_default();
    assert!(
        segments
            .iter()
            .any(|s| s.kind == SkipSegmentKind::Credits && s.start_ms == Some(CREDITS_START_MS) && s.end_ms.is_none()),
        "the refreshed TheIntroDB credits marker must be cached, got {segments:?}"
    );
    let (_, catalog) = fx.library.catalog_snapshot().await.unwrap();
    assert!(
        catalog[0]
            .skip_segments
            .iter()
            .any(|s| s.kind == SkipSegmentKind::Credits && s.start_ms == Some(CREDITS_START_MS)),
        "the catalog must publish the refreshed credits marker"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_empty_episode_lookup_is_requeried_and_other_metadata_is_unchanged() {
    let fx = Fixture::new("stale").await;

    // First scrape: TheIntroDB has nothing for this episode yet.
    fx.missing_only_scrape().await;
    let before = fx.entry().await;
    let key = before.entry_key.clone();
    let artwork_before = fx.artwork(&key).await;
    assert_eq!(before.scraped_title.as_deref(), Some("Law & Order: Special Victims Unit"));
    assert_eq!(before.episode_title.as_deref(), Some("Payback"));
    assert!(artwork_before.iter().all(Option::is_some), "episode artwork is complete: {artwork_before:?}");
    assert_eq!(fx.introdb_hits(), 1);
    assert_eq!(fx.library.introdb_segments_for(&key).await.unwrap(), Some(Vec::new()));
    assert!(
        fx.library.incomplete_scrape().await.unwrap().is_empty(),
        "metadata is complete and the empty lookup is fresh"
    );

    // From here on TMDb would return different metadata, and TheIntroDB now
    // has a credits marker for the episode.
    fx.mock.tmdb_changed.store(true, Ordering::SeqCst);
    fx.mock.introdb_has_credits.store(true, Ordering::SeqCst);

    // Checked 29 days ago: still inside the ~30-day window, not re-queried.
    fx.library.set_introdb_checked_at_ms(&key, Some(now_ms() - 29 * DAY_MS)).await.unwrap();
    fx.missing_only_scrape().await;
    assert_eq!(fx.introdb_hits(), 1, "a lookup inside the refresh window is not repeated");
    assert_eq!(fx.entry().await, before);

    // Checked longer ago than the window: re-queried, metadata untouched.
    fx.library
        .set_introdb_checked_at_ms(&key, Some(now_ms() - INTRODB_REFRESH_WINDOW_MS - DAY_MS))
        .await
        .unwrap();
    assert!(
        fx.library.incomplete_scrape().await.unwrap().iter().any(|e| e.entry_key == key),
        "a stale empty lookup must be selected by incomplete_scrape()"
    );
    fx.missing_only_scrape().await;
    assert_eq!(fx.introdb_hits(), 2, "the stale empty episode lookup is re-queried");
    assert_eq!(fx.entry().await, before, "TheIntroDB refresh must not rewrite episode metadata");
    assert_eq!(fx.artwork(&key).await, artwork_before, "TheIntroDB refresh must not replace artwork");
    assert_credits_cached(&fx, &key).await;
    assert!(fx.mock.bad_introdb_queries.lock().unwrap().is_empty(), "TheIntroDB is queried for the show's TMDb id, S01E01");

    // Once credits are cached, the episode is no longer due.
    assert!(fx.library.incomplete_scrape().await.unwrap().is_empty());
    fx.missing_only_scrape().await;
    assert_eq!(fx.introdb_hits(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_episode_lookup_from_before_the_timestamp_column_is_requeried() {
    // "Looked up, empty result, never rechecked" rows predate the new
    // checked-at column, so their check time is unknown (NULL).
    let fx = Fixture::new("legacy").await;
    fx.missing_only_scrape().await;
    let before = fx.entry().await;
    let key = before.entry_key.clone();
    fx.library.set_introdb_segments(&key, SHOW_ID, &[]).await.unwrap();
    fx.library.set_introdb_checked_at_ms(&key, None).await.unwrap();
    let artwork_before = fx.artwork(&key).await;
    let hits = fx.introdb_hits();

    fx.mock.tmdb_changed.store(true, Ordering::SeqCst);
    fx.mock.introdb_has_credits.store(true, Ordering::SeqCst);
    fx.missing_only_scrape().await;
    assert_eq!(fx.introdb_hits(), hits + 1, "an empty lookup with no recorded check time is re-queried");
    assert_eq!(fx.entry().await, before);
    assert_eq!(fx.artwork(&key).await, artwork_before);
    assert_credits_cached(&fx, &key).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_looked_up_episode_with_a_tmdb_match_is_queried() {
    // "...and the 456 never-looked-up entries once they have a TMDb match."
    let fx = Fixture::new("never").await;
    fx.missing_only_scrape().await;
    let before = fx.entry().await;
    let key = before.entry_key.clone();
    fx.library.forget_introdb_lookup(&key).await.unwrap();
    assert_eq!(fx.library.introdb_segments_for(&key).await.unwrap(), None);
    let artwork_before = fx.artwork(&key).await;
    let hits = fx.introdb_hits();

    fx.mock.tmdb_changed.store(true, Ordering::SeqCst);
    fx.mock.introdb_has_credits.store(true, Ordering::SeqCst);
    fx.missing_only_scrape().await;
    assert_eq!(fx.introdb_hits(), hits + 1);
    assert_eq!(fx.entry().await, before);
    assert_eq!(fx.artwork(&key).await, artwork_before);
    assert_credits_cached(&fx, &key).await;
}

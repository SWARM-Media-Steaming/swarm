//! Scenario category: issue #598's dashboard simplification — the backend
//! half of the always-on artwork cache, the saved API key states the
//! Settings tab shows, and the "show the first-run tour once" flag.

use super::harness::{empty_media_root_dir, test_app};
use crate::{
    add_media_root, get_artwork_cache_snapshot, get_settings, mark_tour_seen,
    set_opensubtitles_api_key, set_tmdb_api_key, AppState,
};
use tauri::Manager;

#[tokio::test]
async fn artwork_is_cached_even_when_an_older_install_turned_the_cache_off() {
    let test_app = test_app();
    let app = test_app.handle();
    let root = empty_media_root_dir();
    add_media_root(
        app.clone(),
        app.state(),
        "Movies".to_string(),
        root.path().to_string_lossy().to_string(),
        Some("movies".to_string()),
    )
    .await
    .expect("add media root");

    // Simulate an install from before #598 that switched the cache off.
    let dir = crate::app_data_dir(&app).expect("data dir");
    let path = dir.join("settings.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("settings.json")).unwrap();
    json["artwork_disk_cache_enabled"] = serde_json::Value::Bool(false);
    std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();

    let core = app
        .state::<AppState>()
        .core(&app)
        .await
        .expect("core starts");
    core.wait_for_scan().await.expect("startup scan");
    let snapshot = get_artwork_cache_snapshot(app.clone(), app.state())
        .await
        .expect("artwork cache snapshot");
    assert!(snapshot.enabled, "artwork must always be cached");
}

#[tokio::test]
async fn saved_keys_report_connected_and_removing_or_blank_saves_clear_them() {
    let test_app = test_app();
    let app = test_app.handle();

    let initial = get_settings(app.clone()).await.unwrap();
    assert!(!initial.has_tmdb_key);
    assert!(!initial.has_opensubtitles_key);

    // A blank (or whitespace-only) box never counts as a saved key.
    set_tmdb_api_key(app.clone(), app.state(), "   ".to_string())
        .await
        .unwrap();
    set_opensubtitles_api_key(app.clone(), String::new())
        .await
        .unwrap();
    let blank = get_settings(app.clone()).await.unwrap();
    assert!(!blank.has_tmdb_key);
    assert!(!blank.has_opensubtitles_key);

    set_tmdb_api_key(app.clone(), app.state(), "tmdb-key".to_string())
        .await
        .unwrap();
    set_opensubtitles_api_key(app.clone(), "os-key".to_string())
        .await
        .unwrap();
    let saved = get_settings(app.clone()).await.unwrap();
    assert!(saved.has_tmdb_key);
    assert!(saved.has_opensubtitles_key);
    // The settings view only says whether a key exists; it never returns it.
    let view = serde_json::to_string(&saved).unwrap();
    assert!(!view.contains("tmdb-key") && !view.contains("os-key"));

    // "Remove key" saves an empty value.
    set_tmdb_api_key(app.clone(), app.state(), String::new())
        .await
        .unwrap();
    set_opensubtitles_api_key(app.clone(), String::new())
        .await
        .unwrap();
    let removed = get_settings(app.clone()).await.unwrap();
    assert!(!removed.has_tmdb_key);
    assert!(!removed.has_opensubtitles_key);
}

#[tokio::test]
async fn the_tour_is_marked_seen_once_and_stays_seen() {
    let test_app = test_app();
    let app = test_app.handle();

    assert!(!get_settings(app.clone()).await.unwrap().tour_seen);
    mark_tour_seen(app.clone()).await.expect("mark seen");
    assert!(get_settings(app.clone()).await.unwrap().tour_seen);
    // Idempotent: replaying the tour and closing it again changes nothing.
    mark_tour_seen(app.clone()).await.expect("mark seen again");
    assert!(get_settings(app.clone()).await.unwrap().tour_seen);
}

/// Hidden demo mode (`demo_mode` in the settings file): the dashboard status
/// reports it so the note shows, and a saved "Whisper subtitles on" setting
/// cannot start the background queue.
#[tokio::test]
async fn demo_mode_setting_shows_in_status_and_keeps_background_jobs_off() {
    let test_app = test_app();
    let app = test_app.handle();
    let root = empty_media_root_dir();
    add_media_root(
        app.clone(),
        app.state(),
        "Movies".to_string(),
        root.path().to_string_lossy().to_string(),
        Some("movies".to_string()),
    )
    .await
    .expect("add media root");

    let dir = crate::app_data_dir(&app).expect("data dir");
    let mut settings = crate::settings::load(&dir);
    settings.demo_mode = true;
    settings.local_transcription_enabled = true;
    settings.local_credits_detection_enabled = true;
    crate::settings::save(&dir, &settings).expect("save settings");

    let core = app.state::<AppState>().core(&app).await.expect("core starts");
    core.wait_for_scan().await.expect("startup scan");
    assert!(core.status().await.expect("status").demo_mode);
    assert!(!core.transcription_status().await.unwrap().enabled);
    assert_eq!(core.credits_detection_status().await.unwrap().phase, "disabled");
}

//! Issue #613 — "Background jobs off. In demo mode, don't start Whisper
//! subtitles, AI tools, waveform generation, transcoding, or TMDb/MusicBrainz
//! scraping, even if settings enable them ... The library scan stays on, so
//! new demo content still appears."

mod common;

use common::*;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[tokio::test]
async fn every_background_entry_point_refuses_in_demo_mode_but_the_scan_stays_on() {
    let fx = start("jobs", true).await;
    let core = &fx.core;

    // Settings say "on" (credits detection was even started enabled): still off,
    // however many times the setting is re-applied (account resume, settings save).
    for _ in 0..2 {
        core.set_local_transcription_enabled(true);
        core.set_local_credits_detection_enabled(true);
    }
    assert!(!core.transcription_status().await.unwrap().enabled);
    assert_eq!(core.credits_detection_status().await.unwrap().phase, "disabled");

    // Targeted subtitle generation, bulk scrape (plain and cancellable) refuse.
    assert!(core.generate_subtitles_for_entry(&fx.entry_key).await.is_err());
    assert!(core.run_scrape(Default::default(), None, false).await.is_err());
    assert!(core.run_scrape(Default::default(), None, true).await.is_err());
    assert!(core
        .run_scrape_cancellable(Default::default(), None, false, Arc::new(AtomicBool::new(false)))
        .await
        .is_err());
    assert!(!core.transcription_status().await.unwrap().enabled);

    // A provider key (TMDb) cannot arm the TV-artwork-report re-scrape either.
    core.set_adhoc_scrape_config(Some(swarm_media::scrape::ScrapeConfig {
        tmdb_api_key: Some("key".into()),
        ..Default::default()
    }));
    assert_eq!(core.media_service().adhoc_refresh_spawn_count(), 0);

    // The library scan, both full and per-root (what the automatic watch uses), still works.
    std::fs::create_dir_all(fx.base.join("media/movies")).unwrap();
    std::fs::write(fx.base.join("media/movies/fresh.mp4"), [7u8; 600]).unwrap();
    let report = core.rescan_roots_by_label(&["local".to_string()], false, None).await.unwrap();
    assert!(report.added >= 1, "new demo content must still appear: {report:?}");
    assert!(!core.transcription_status().await.unwrap().enabled, "a scan must not wake the subtitle queue");
}

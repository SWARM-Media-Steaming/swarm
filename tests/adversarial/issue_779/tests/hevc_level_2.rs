//! Issue #779: the server converts a video "even for a Roku that can play the
//! original"; it should only convert outside "a codec, level and size the
//! client listed".
//!
//! Levels are written as the library scan stores ffprobe's HEVC `level_idc`
//! (`level / 10 . level % 10`). x265 marks a 352x288 file `level_idc` 60, which
//! is HEVC level 2.0 and is stored as "6.0".
//!
//! Transcoding is off, so "must convert" shows up as `TranscodeError::Disabled`.

use swarm_core::capability::CapabilityProfile;
use swarm_core::peer::{MediaKind, PlaybackMode, PlaybackPreferences, VideoStreamInfo};
use swarm_media::store::EntryRecord;
use swarm_media::transcode::{TranscodeConfig, TranscodeManager};

fn entry(level: &str) -> EntryRecord {
    EntryRecord {
        entry_key: "0123456789abcdef01234567".into(),
        relative_path: "movies/small.mp4".into(),
        kind: MediaKind::Movie,
        title: "Small".into(),
        size: 1_000_000,
        modified_time: 0,
        fingerprint: "fp".into(),
        artist: None,
        album: None,
        track_number: None,
        show_title: None,
        season: None,
        episode: None,
        year: None,
        duration_secs: Some(60.0),
        video: Some(VideoStreamInfo {
            codec: "hevc".into(),
            width: 352,
            height: 288,
            level: Some(level.into()),
            bitrate: Some(500_000),
            bit_depth: Some(8),
            ..Default::default()
        }),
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

#[tokio::test]
async fn a_low_level_hevc_file_plays_unconverted_on_a_roku_with_a_higher_level() {
    let dir = tempfile::tempdir().unwrap();
    let manager = TranscodeManager::new(TranscodeConfig::disabled(dir.path().join("sessions")));
    let preferences = PlaybackPreferences {
        capabilities: CapabilityProfile {
            containers: vec!["mp4".into(), "hls".into()],
            video_codecs: vec!["h264:high@4.2".into(), "hevc:main@4.1".into()],
            audio_codecs: vec!["aac".into()],
            max_width: 1920,
            max_height: 1080,
            max_bitrate: 20_000_000,
            hdr: false,
        },
        start_position_secs: 0,
        prefer_direct: true,
        preview: false,
    };
    // (label, stored level). Level 3.0 is the control for the harness.
    let mut converted = Vec::new();
    for (label, stored) in [("HEVC level 3.0", "9.0"), ("HEVC level 2.0", "6.0")] {
        let plan = manager
            .plan(&entry(stored), &dir.path().join("small.mp4"), &preferences, true, None)
            .await;
        match plan {
            Ok(plan) if plan.mode == PlaybackMode::Direct => manager.release(&plan.session_id),
            other => converted.push(format!("{label} (stored \"{stored}\"): {other:?}")),
        }
    }
    assert!(converted.is_empty(), "converted although within level 4.1: {converted:#?}");
}

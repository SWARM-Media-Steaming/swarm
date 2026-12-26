//! Issue #779: "HDR and Dolby Vision sources are still converted for a client
//! that did not list HDR."
//!
//! Before #779 the Roku listed only H.264, so every HEVC file was converted.
//! Now it lists HEVC, and Dolby Vision profile 5 is recognised only when a file
//! is probed. This covers a file that was already in the library when the
//! server was updated: it has not changed on disk.
//!
//! Only ffprobe is simulated. The server entry points are real: library scan
//! (as at server start) and playback planning. Transcoding is off, so
//! "must convert" shows up as `TranscodeError::Disabled`.
//!
//! One test per binary: `SWARM_FFPROBE_PATH` is process wide.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use swarm_core::capability::CapabilityProfile;
use swarm_core::peer::PlaybackPreferences;
use swarm_media::scan::scan_root;
use swarm_media::store::{EntryRecord, Library};
use swarm_media::transcode::{TranscodeConfig, TranscodeError, TranscodeManager};

/// ffprobe's answer for a 4K Dolby Vision profile 5 MP4: 10-bit HEVC level
/// 5.1, no colour transfer, and the Dolby Vision configuration record.
const DOLBY_VISION_5: &str = r#"{"streams":[
 {"index":0,"codec_type":"video","codec_name":"hevc","profile":"Main 10","width":3840,"height":2160,
  "level":153,"pix_fmt":"yuv420p10le","bit_rate":"15000000",
  "side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":5,"dv_bl_signal_compatibility_id":0}]},
 {"index":1,"codec_type":"audio","codec_name":"aac","channels":2,"bit_rate":"192000","tags":{"language":"eng"}}
],"format":{"duration":"60.0","bit_rate":"15200000"}}"#;

/// What the Roku sends for a 4K HEVC 10-bit decoder on an SDR screen.
fn roku_4k_sdr() -> PlaybackPreferences {
    PlaybackPreferences {
        capabilities: CapabilityProfile {
            containers: vec!["mp4".into(), "hls".into()],
            video_codecs: vec!["h264:high@4.2".into(), "hevc:main10@5.1".into()],
            audio_codecs: vec!["aac".into(), "ac3".into(), "mp3".into()],
            max_width: 3840,
            max_height: 2160,
            max_bitrate: 60_000_000,
            hdr: false,
        },
        start_position_secs: 0,
        prefer_direct: true,
        preview: false,
    }
}

#[tokio::test]
async fn a_dolby_vision_file_already_in_the_library_is_still_converted_for_an_sdr_roku() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let film = media.join("movies/Film (2020)/Film (2020).mp4");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    std::fs::write(&film, vec![7u8; 100_000]).unwrap();

    let ffprobe = dir.path().join("ffprobe");
    std::fs::write(&ffprobe, format!("#!/bin/sh\ncat <<'EOF'\n{DOLBY_VISION_5}\nEOF\n")).unwrap();
    std::fs::set_permissions(&ffprobe, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("SWARM_FFPROBE_PATH", &ffprobe);

    let manager = TranscodeManager::new(TranscodeConfig::disabled(dir.path().join("sessions")));
    let converted = |entry: EntryRecord| {
        let manager = manager.clone();
        let film = film.clone();
        async move {
            let plan = manager.plan(&entry, &film, &roku_4k_sdr(), true, None).await;
            let outcome = format!("{plan:?}");
            (matches!(plan, Err(TranscodeError::Disabled)), outcome)
        }
    };

    // Control: the same file, first seen by the updated server.
    let fresh = Library::open(dir.path().join("fresh.sqlite").to_str().unwrap())
        .await
        .unwrap();
    scan_root(&fresh, &media).await.unwrap();
    let mut entry = fresh.list().await.unwrap().remove(0);
    let (ok, outcome) = converted(entry.clone()).await;
    assert!(ok, "newly scanned Dolby Vision file must be converted: {outcome}");

    // The record the previous release stored for this file: it ignored the
    // Dolby Vision record, so HDR was unknown.
    entry.video.as_mut().unwrap().hdr = None;
    let upgraded = Library::open(dir.path().join("upgraded.sqlite").to_str().unwrap())
        .await
        .unwrap();
    upgraded.upsert(&entry).await.unwrap();
    scan_root(&upgraded, &media).await.unwrap();
    let entry = upgraded.get(&entry.entry_key).await.unwrap().unwrap();

    let (ok, outcome) = converted(entry.clone()).await;
    assert!(
        ok,
        "a Dolby Vision file already in the library was sent unconverted to an SDR Roku \
         (stored hdr = {:?}): {outcome}",
        entry.video.as_ref().unwrap().hdr
    );
}

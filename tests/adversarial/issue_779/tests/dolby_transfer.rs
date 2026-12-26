//! #779: HDR and Dolby Vision sources are still converted for a client that did not list HDR.
//! The old scanner recorded Some(false) for an explicit non-PQ/non-HLG
//! transfer, even where the Dolby Vision configuration identified profile 5.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use swarm_core::capability::CapabilityProfile;
use swarm_core::peer::{PlaybackMode, PlaybackPreferences};
use swarm_media::scan::scan_root;
use swarm_media::store::Library;
use swarm_media::transcode::{TranscodeConfig, TranscodeError, TranscodeManager};

#[tokio::test]
async fn dolby_vision_metadata_overrides_a_missing_or_misleading_transfer_for_sdr_playback() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("movies");
    std::fs::create_dir(&media).unwrap();
    let film = media.join("Film (2020).mp4");
    std::fs::write(&film, vec![0; 100_000]).unwrap();
    let ffprobe = dir.path().join("ffprobe");
    std::env::set_var("SWARM_FFPROBE_PATH", &ffprobe);
    let manager = TranscodeManager::new(TranscodeConfig::disabled(dir.path().join("sessions")));
    let prefs = PlaybackPreferences {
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
    };

    let mut failures = Vec::new();
    for (label, metadata, legacy, convert) in [
        ("4K SDR control", r#""color_transfer":"bt709""#, false, false),
        ("HDR10 control", r#""color_transfer":"smpte2084""#, false, true),
        ("Dolby Vision 8.1 with HDR10 base layer", r#""side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":8,"dv_bl_signal_compatibility_id":1}]"#, false, true),
        ("legacy Dolby Vision 5 with BT.709 transfer", r#""color_transfer":"bt709","side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":5,"dv_bl_signal_compatibility_id":0}]"#, true, true),
    ] {
        let answer = format!(r#"{{"streams":[{{"codec_type":"video","codec_name":"hevc","profile":"Main 10","width":3840,"height":2160,"level":153,"pix_fmt":"yuv420p10le","bit_rate":"15000000",{metadata}}}],"format":{{"duration":"60.0"}}}}"#);
        std::fs::write(&ffprobe, format!("#!/bin/sh\ncat <<'EOF'\n{answer}\nEOF\n")).unwrap();
        std::fs::set_permissions(&ffprobe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let db = dir.path().join(format!("{label}.sqlite"));
        let library = Library::open(db.to_str().unwrap()).await.unwrap();
        scan_root(&library, &media).await.unwrap();
        let mut entry = library.list().await.unwrap().remove(0);
        if legacy {
            entry.video.as_mut().unwrap().hdr = Some(false);
            library.upsert(&entry).await.unwrap();
            scan_root(&library, &media).await.unwrap();
            entry = library.get(&entry.entry_key).await.unwrap().unwrap();
        }
        let plan = manager.plan(&entry, &film, &prefs, true, None).await;
        match plan {
            Err(TranscodeError::Disabled) if convert => (),
            Ok(plan) if !convert && plan.mode == PlaybackMode::Direct => manager.release(&plan.session_id),
            other => failures.push(format!("{label}: expected conversion={convert}, got {other:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

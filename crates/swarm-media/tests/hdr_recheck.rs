//! #779: a legacy HEVC transfer check can miss Dolby Vision even when it
//! explicitly reported SDR. Test the scan and the resulting playback plan.
//!
//! Its own test binary: `SWARM_FFPROBE_PATH` is process wide.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use swarm_media::core::capability::CapabilityProfile;
use swarm_media::core::peer::{PlaybackMode, PlaybackPreferences};
use swarm_media::scan::scan_root;
use swarm_media::store::Library;
use swarm_media::transcode::{TranscodeConfig, TranscodeError, TranscodeManager};

fn fake_ffprobe(path: &std::path::Path, side_data: &str) {
    let answer = format!(
        r#"{{"streams":[{{"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,"level":153,"pix_fmt":"yuv420p10le","bit_rate":"15000000"{side_data}}}],"format":{{"duration":"60.0"}}}}"#
    );
    std::fs::write(path, format!("#!/bin/sh\ncat <<'EOF'\n{answer}\nEOF\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn hevc_playback_on_an_sdr_screen_uses_the_dolby_vision_check() {
    let dir = std::env::temp_dir().join(format!("swarm-hdr-recheck-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let media = dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(media.join("film.mp4"), b"media").unwrap();
    let ffprobe = dir.join("ffprobe");
    std::env::set_var("SWARM_FFPROBE_PATH", &ffprobe);
    let manager = TranscodeManager::new(TranscodeConfig::disabled(dir.join("sessions")));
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

    for (label, side_data, legacy, convert) in [
        ("untagged SDR", "", Some(None), false),
        (
            "4K SDR",
            r#","color_transfer":"bt709""#,
            Some(Some(false)),
            false,
        ),
        ("HDR10", r#","color_transfer":"smpte2084""#, None, true),
        (
            "Dolby Vision 5",
            r#","side_data_list":[{"dv_profile":5}]"#,
            Some(None),
            true,
        ),
        (
            "Dolby Vision 5 with a legacy SDR transfer",
            r#","color_transfer":"bt709","side_data_list":[{"dv_profile":5}]"#,
            Some(Some(false)),
            true,
        ),
        (
            "Dolby Vision 8.1 with no transfer",
            r#","side_data_list":[{"dv_profile":8,"dv_bl_signal_compatibility_id":1}]"#,
            None,
            true,
        ),
    ] {
        let db = dir.join(format!("{label}.sqlite"));
        let library = Library::open(db.to_str().unwrap()).await.unwrap();
        fake_ffprobe(&ffprobe, side_data);
        scan_root(&library, &media).await.unwrap();
        if let Some(old_hdr) = legacy {
            let mut entry = library.list().await.unwrap().remove(0);
            entry.video.as_mut().unwrap().hdr = old_hdr;
            library.upsert(&entry).await.unwrap();
            scan_root(&library, &media).await.unwrap();
        }
        // A completed check must survive the next unchanged scan.
        fake_ffprobe(
            &ffprobe,
            if convert {
                ""
            } else {
                r#","color_transfer":"smpte2084""#
            },
        );
        scan_root(&library, &media).await.unwrap();
        let entry = library.list().await.unwrap().remove(0);
        let plan = manager
            .plan(&entry, &media.join("film.mp4"), &prefs, true, None)
            .await;
        match plan {
            Err(TranscodeError::Disabled) if convert => (),
            Ok(plan) if !convert && plan.mode == PlaybackMode::Direct => {
                manager.release(&plan.session_id)
            }
            other => panic!("{label}: expected conversion={convert}, got {other:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

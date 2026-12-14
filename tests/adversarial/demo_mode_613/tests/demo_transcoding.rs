//! Issue #613: “In demo mode, don't start Whisper subtitles, AI tools, waveform
//! generation, transcoding, or TMDb/MusicBrainz scraping, even if settings
//! enable them.”

#![cfg(unix)]

mod common;

use common::{entry, pair, start, unique_dir, Fixture};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use swarm_core::capability::CapabilityProfile;
use swarm_core::peer::{PeerRequest, PlaybackMode, PlaybackPlan, PlaybackPreferences};
use swarm_media::serve::Body;

fn install_encoder(dir: &Path) {
    let path = dir.join("ZzTempFfmpeg");
    // Record actual HLS encoding attempts, ignoring tool discovery and probes.
    // Exit immediately so the test does not need a real FFmpeg or video file.
    std::fs::write(
        &path,
        r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = -hls_segment_filename ]; then
        printf 'started\n' >> "${0%/*}/encoder-starts"
        break
    fi
done
exit 1
"#,
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    // This is the only test in this binary and the runtime has not started.
    std::env::set_var("SWARM_FFMPEG_PATH", &path);
    std::env::set_var("SWARM_FFPROBE_PATH", &path);
    std::env::set_var("SWARM_TRANSCODING_DISABLED", "0");
}

const HEVC_KEY: &str = "bbbb11112222333344445555";

async fn server(tag: &str, demo: bool) -> Fixture {
    let fixture = start(tag, demo).await;
    let movies = fixture.base.join("media/movies");
    std::fs::create_dir_all(&movies).unwrap();
    for file in ["a.mp4", "b.mp4"] {
        std::fs::write(movies.join(file), [7u8; 1_000]).unwrap();
    }
    let mut hevc = entry(HEVC_KEY, "movies/b.mp4", "Beta");
    hevc.video.as_mut().unwrap().codec = "hevc".into();
    fixture.core.library.upsert(&hevc).await.unwrap();
    fixture
}

#[test]
fn demo_mode_never_launches_an_encoder_for_playback() {
    let tools = unique_dir("encoder");
    install_encoder(&tools);
    let starts = tools.join("encoder-starts");
    let start_count = || std::fs::read_to_string(&starts).map_or(0, |log| log.lines().count());

    let observed = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let preferences = PlaybackPreferences {
                capabilities: CapabilityProfile::fire_tv_baseline(),
                start_position_secs: 0,
                prefer_direct: true,
                preview: false,
            };
            let request = |entry_key: &str| PeerRequest {
                path: format!("/play/{entry_key}"),
                playback: Some(preferences.clone()),
                range: None,
                if_none_match: None,
                error_report: None,
                like: None,
            };

            let normal = server("encode-normal", false).await;
            normal
                .core
                .media_service()
                .resolve_for_peer(&request(HEVC_KEY), true, "TV", "peer")
                .await;
            let normal_starts = start_count();

            let demo = server("encode-demo", true).await;
            let service = demo.core.media_service();
            let direct_result = service
                .resolve_for_peer(&request(&demo.entry_key), true, "TV", "peer")
                .await;
            let direct_plan = match direct_result.body {
                Body::Bytes(bytes) if direct_result.header.status == 200 => {
                    serde_json::from_slice::<PlaybackPlan>(&bytes).ok()
                }
                _ => None,
            };

            service
                .resolve_for_peer(&request(HEVC_KEY), true, "TV", "peer")
                .await;
            let after_peer = start_count();

            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let token = pair(&client, &demo.core, "HTTP TV").await;
            client
                .post(format!(
                    "http://{}/play/{HEVC_KEY}",
                    demo.core.http_media_addr
                ))
                .bearer_auth(token)
                .json(&preferences)
                .send()
                .await
                .unwrap();
            (normal_starts, direct_plan, after_peer, start_count())
        });

    std::fs::remove_dir_all(&tools).unwrap();
    let (normal_starts, direct_plan, after_peer, after_http) = observed;
    assert!(
        normal_starts > 0,
        "the normal control must reach the encoder"
    );
    assert_eq!(
        direct_plan.map(|plan| plan.mode),
        Some(PlaybackMode::Direct)
    );
    assert_eq!(
        (after_peer - normal_starts, after_http - after_peer),
        (0, 0),
        "an incompatible playback request started FFmpeg in demo mode (QUIC dispatch, HTTP)"
    );
}

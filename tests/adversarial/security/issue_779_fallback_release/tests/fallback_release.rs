//! Issue #779: "Fallback: a decoding error retries once with H.264 at the same
//! position, the first session is released, and a second failure shows the
//! normal error."
//!
//! The Roku tests answer the release themselves, so they cannot show that the
//! server let go of the failed session. Here the real Roku scripts
//! (`roku_driver.js`) talk to the real server over HTTP. The server may run one
//! conversion at a time, so a failed session that stayed would also use up the
//! only slot.
//!
//! Only ffmpeg is simulated: it records its arguments, writes the playlists the
//! server waits for and stays alive like a real conversion.
//!
//! One test per binary: the ffmpeg settings are process wide.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::{json, Value};
use swarm_core::peer::{MediaKind, VideoStreamInfo};
use swarm_media::store::EntryRecord;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A 4K 10-bit HDR HEVC film the capable Roku is sent unconverted.
fn film(entry_key: &str, relative_path: &str, size: u64) -> EntryRecord {
    EntryRecord {
        entry_key: entry_key.into(),
        relative_path: relative_path.into(),
        kind: MediaKind::Movie,
        title: "Film".into(),
        size,
        modified_time: 0,
        fingerprint: format!("fingerprint-{entry_key}"),
        artist: None,
        album: None,
        track_number: None,
        show_title: None,
        season: None,
        episode: None,
        year: None,
        duration_secs: Some(7200.0),
        video: Some(VideoStreamInfo {
            codec: "hevc".into(),
            width: 3840,
            height: 2160,
            level: Some("15.3".into()),
            bitrate: Some(15_000_000),
            bit_depth: Some(10),
            hdr: Some(true),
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

/// Pairs the way a Roku does.
async fn pair(base_url: &str, core: &ServerCore) -> String {
    let client = reqwest::Client::new();
    let post = |path: &str, body: Value| client.post(format!("{base_url}{path}")).json(&body).send();
    let begin: Value = post("/pair/begin", json!({ "name": "Living Room Roku" }))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    core.approve_http_media_pairing(begin["code"].as_str().unwrap()).await.unwrap();
    let poll: Value = post(
        "/pair/poll",
        json!({ "activation_id": begin["activation_id"], "poll_token": begin["poll_token"] }),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    poll["token"].as_str().expect("paired").to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_server_drops_the_failed_session_before_the_roku_retries_in_h264() {
    let dir = tempfile::tempdir().unwrap();
    let tools = dir.path().join("tools");
    let media = dir.path().join("media");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(&media).unwrap();
    let log = tools.join("conversions.log");
    script(&tools.join("ffprobe"), "exit 1");
    script(
        &tools.join("ffmpeg"),
        &format!(
            "case \" $* \" in *\" -master_pl_name \"*) ;; *) exit 0 ;; esac\n\
             echo \"$*\" >> '{}'\n\
             for rung in v*/; do echo '#EXTM3U' > \"${{rung}}index.m3u8\"; done\n\
             echo '#EXTM3U' > master.m3u8\n\
             exec sleep 120",
            log.display()
        ),
    );
    std::env::set_var("SWARM_FFMPEG_PATH", tools.join("ffmpeg"));
    std::env::set_var("SWARM_FFPROBE_PATH", tools.join("ffprobe"));
    std::env::set_var("SWARM_VIDEO_ENCODER", "software");
    std::env::set_var("SWARM_MAX_STREAMS", "1");

    let core = ServerCore::start(ServerConfig {
        media_roots: vec![swarm_media::roots::MediaRoot {
            label: "local".into(),
            path: media.clone(),
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: dir.path().join("data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    })
    .await
    .expect("media server core starts");
    core.wait_for_scan().await.unwrap();
    let base_url = format!("http://{}", core.http_media_addr);
    let token = pair(&base_url, &core).await;
    let sessions = core.media_service().transcode_manager();

    // An HLS stream starts at the resume position, so the player counts from
    // zero there. Both cases fail 690 seconds into the film.
    for (label, file, mode, player_secs, conversions) in [
        ("original file", "film.mp4", "direct", 690, 1),
        ("repackaged file", "film.mkv", "hls", 90, 2),
    ] {
        std::fs::write(media.join(file), vec![7u8; 100_000]).unwrap();
        let entry = film(&format!("{:024x}", player_secs), file, 100_000);
        core.library.upsert(&entry).await.unwrap();
        let _ = std::fs::remove_file(&log);
        let case = json!({
            "baseUrl": base_url,
            "token": token,
            "entry": {
                "entry_key": entry.entry_key, "fingerprint": entry.fingerprint, "kind": "movie",
                "title": "Film", "relative_path": file, "duration_secs": 7200, "skip_segments": [],
            },
            "mode": mode,
            "resumeSecs": 600,
            "playerSecs": player_secs,
            "absoluteSecs": 690,
        });
        let run = tokio::process::Command::new("node")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/roku_driver.js"))
            .arg(case.to_string())
            .output()
            .await
            .unwrap();
        let left = sessions.active_sessions();
        sessions.cancel_all_sessions();
        assert!(run.status.success(), "{label}: {}", String::from_utf8_lossy(&run.stderr));
        assert_eq!(left, 0, "{label}: sessions still held after the second failure");

        let started = std::fs::read_to_string(&log).unwrap();
        let started: Vec<&str> = started.lines().collect();
        assert_eq!(started.len(), conversions, "{label}: {started:#?}");
        let retry = started.last().unwrap();
        assert!(retry.contains("-ss 690"), "{label}: resumes where it failed: {retry}");
        assert!(retry.contains("libx264"), "{label}: converts to H.264: {retry}");
    }
}

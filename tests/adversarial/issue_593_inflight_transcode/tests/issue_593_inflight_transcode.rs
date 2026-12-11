//! Issue #593: "Signing out stops everything `ServerCore` serves: active
//! streams and transcodes, HTTP media, QUIC peers, LAN discovery, and the
//! remote link."
//!
//! The desktop app turns a sign-out (and a 401/403 recheck) into
//! `ServerCore::stop_serving` on the running core; that call ends every
//! transcode session that exists at that instant. A TV's playback request
//! that is still arriving at that instant has already passed the HTTP
//! surface's serving check (`require_serving` runs before the `/play`
//! handler reads its JSON body), so it goes on to plan the playback *after*
//! the sessions were ended and starts a brand-new ffmpeg transcode on a
//! signed-out server. The TV never even gets the plan (the response is cut),
//! but the transcode keeps running until the five-minute idle reaper.
//!
//! The race is made deterministic by holding the request body back across
//! the sign-out. Evidence is the transcode manager's session count and the
//! transcode's output files still growing seconds after the sign-out.

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use swarm_core::peer::{MediaKind, PlaybackMode, PlaybackPlan, VideoStreamInfo};
use swarm_media::store::EntryRecord;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    base: PathBuf,
    core: Option<Arc<ServerCore>>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(core) = self.core.take() {
            // Never leave an ffmpeg behind, whatever the outcome.
            core.media_service().transcode_manager().cancel_all_sessions();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

async fn start_core() -> Fixture {
    let n = FIXTURE.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "swarm-adv-593-inflight-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("media")).unwrap();
    std::fs::create_dir_all(base.join("data")).unwrap();
    let core = ServerCore::start(ServerConfig {
        media_roots: vec![swarm_media::roots::MediaRoot {
            label: "local".into(),
            path: base.join("media"),
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("data"),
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
    Fixture { base, core: Some(core) }
}

/// A real, long, small video the server can transcode, made with ffmpeg.
fn make_video(path: &Path, seconds: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let status = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=size=320x240:rate=24:duration={seconds}"))
        .args(["-c:v", "mpeg4", "-q:v", "10"])
        .arg(path)
        .status()
        .expect("ffmpeg is required for this test");
    assert!(status.success(), "ffmpeg could not make the test video");
}

/// An entry the Fire TV baseline cannot play directly (HEVC), so playing it
/// is an HLS transcode.
fn transcode_entry(entry_key: &str, relative_path: &str, size: u64) -> EntryRecord {
    EntryRecord {
        entry_key: entry_key.into(),
        relative_path: relative_path.into(),
        kind: MediaKind::Movie,
        title: "Needs Transcode".into(),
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
        duration_secs: Some(600.0),
        video: Some(VideoStreamInfo {
            codec: "hevc".into(),
            width: 320,
            height: 240,
            bitrate: Some(500_000),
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

/// Pairs an HTTP-only device (a Roku) the way the real client does.
async fn pair_http_device(client: &reqwest::Client, base_url: &str, core: &ServerCore) -> String {
    let begin: Value = client
        .post(format!("{base_url}/pair/begin"))
        .json(&json!({ "name": "Living Room Roku" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = begin["code"].as_str().expect("pairing code");
    core.approve_http_media_pairing(code).await.unwrap();
    let poll: Value = client
        .post(format!("{base_url}/pair/poll"))
        .json(&json!({
            "activation_id": begin["activation_id"],
            "poll_token": begin["poll_token"],
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(poll["status"], "approved", "{poll}");
    poll["token"].as_str().unwrap().to_string()
}

fn play_body() -> Value {
    json!({
        "capabilities": swarm_core::capability::CapabilityProfile::fire_tv_baseline(),
        "start_position_secs": 0,
        "prefer_direct": true,
        "preview": false,
    })
}

/// Sends `POST /play/{entry}` with most of the JSON body held back until
/// `between` has run, then returns whatever the server answered.
async fn play_with_slow_body(
    addr: SocketAddr,
    token: &str,
    entry_key: &str,
    between: impl Future<Output = ()>,
) -> Vec<u8> {
    let body = serde_json::to_vec(&play_body()).unwrap();
    let head = format!(
        "POST /play/{entry_key} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(&body[..8]).await.unwrap();
    between.await;
    let _ = socket.write_all(&body[8..]).await;
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(30), socket.read_to_end(&mut reply)).await;
    reply
}

fn files_under(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                files_under(&path)
            } else {
                1
            }
        })
        .sum()
}

/// "Signing out stops everything ServerCore serves: active streams and
/// transcodes". A TV's playback request that was still arriving when the
/// person signed out must not leave a transcode running after sign-out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_playback_request_in_flight_at_sign_out_leaves_no_transcode_running() {
    let fixture = start_core().await;
    let core = fixture.core.as_ref().unwrap();
    let relative_path = "movies/needs-transcode.mp4";
    let path = fixture.base.join("media").join(relative_path);
    make_video(&path, 600);
    let size = std::fs::metadata(&path).unwrap().len();
    let entry = transcode_entry("0123456789abcdef00000593", relative_path, size);
    core.library.upsert(&entry).await.unwrap();
    let base_url = format!("http://{}", core.http_media_addr);
    let client = reqwest::Client::new();
    let token = pair_http_device(&client, &base_url, core).await;
    let transcodes = Arc::clone(core.media_service().transcode_manager());

    // Control: while signed in, this request is an HLS transcode.
    let plan: PlaybackPlan = client
        .post(format!("{base_url}/play/{}", entry.entry_key))
        .bearer_auth(&token)
        .json(&play_body())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plan.mode, PlaybackMode::Hls, "the fixture must exercise a transcode");
    transcodes.cancel_all_sessions();
    assert_eq!(transcodes.active_sessions(), 0);

    // The TV's next request is part-way in when the person signs out.
    let reply = play_with_slow_body(core.http_media_addr, &token, &entry.entry_key, async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        core.stop_serving();
        assert_eq!(transcodes.active_sessions(), 0, "sign-out ended every session that existed");
    })
    .await;
    let reply = String::from_utf8_lossy(&reply).to_string();

    let sessions_dir = fixture.base.join("data").join("transcodes");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let output_early = files_under(&sessions_dir);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let output_late = files_under(&sessions_dir);
    let running = transcodes.active_sessions();
    transcodes.cancel_all_sessions();

    assert!(!core.is_serving(), "the server is signed out");
    assert_eq!(
        running,
        0,
        "{running} transcode session(s) still running after sign-out; transcode output files grew \
         from {output_early} to {output_late} between 2s and 5s after sign-out (reply to the TV: {:?})",
        reply.lines().next().unwrap_or("")
    );
}

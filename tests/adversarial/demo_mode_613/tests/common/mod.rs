//! Shared fixtures for the issue #613 demo-mode tests. Every call builds its
//! own temp dir and ephemeral ports, so tests run in parallel safely.
#![allow(dead_code)]

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Once};
use swarm_core::peer::{
    ClientErrorReport, LikeToggle, MediaKind, PeerRequest, VideoStreamInfo,
};
use swarm_media::roots::MediaRoot;
use swarm_media::store::EntryRecord;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

static CLEAN_ENV: Once = Once::new();

/// Makes sure an ambient `SWARM_DEMO_MODE` on the runner cannot flip a test
/// that expects normal mode. Runs once, before any server starts.
pub fn clean_env() {
    CLEAN_ENV.call_once(|| std::env::remove_var("SWARM_DEMO_MODE"));
}

pub struct Fixture {
    pub core: Arc<ServerCore>,
    pub base: PathBuf,
    pub entry_key: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

pub fn unique_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "swarm-adv613-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("media")).unwrap();
    base
}

pub fn config(base: &std::path::Path) -> ServerConfig {
    ServerConfig {
        media_roots: vec![MediaRoot {
            label: "local".into(),
            path: base.join("media"),
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: base.join("server-data"),
        bind: "127.0.0.1:0".parse().unwrap(),
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    }
}

pub fn entry(entry_key: &str, relative_path: &str, title: &str) -> EntryRecord {
    EntryRecord {
        entry_key: entry_key.into(),
        relative_path: relative_path.into(),
        kind: MediaKind::Movie,
        title: title.into(),
        size: 1_000,
        modified_time: 0,
        fingerprint: "fingerprint".into(),
        artist: None,
        album: None,
        track_number: None,
        show_title: None,
        season: None,
        episode: None,
        year: None,
        duration_secs: Some(10.0),
        video: Some(VideoStreamInfo {
            codec: "h264".into(),
            width: 640,
            height: 360,
            level: Some("4.1".into()),
            bitrate: Some(700_000),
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

/// Starts a server (demo mode as given) with two catalog entries.
pub async fn start(tag: &str, demo: bool) -> Fixture {
    clean_env();
    let base = unique_dir(tag);
    let core = ServerCore::start_with_demo_mode(config(&base), true, demo)
        .await
        .unwrap();
    core.wait_for_scan().await.unwrap();
    core.library
        .upsert(&entry("aaaa11112222333344445555", "movies/a.mp4", "Alpha"))
        .await
        .unwrap();
    core.library
        .upsert(&entry("bbbb11112222333344445555", "movies/b.mp4", "Beta"))
        .await
        .unwrap();
    Fixture {
        core,
        base,
        entry_key: "aaaa11112222333344445555".into(),
    }
}

pub fn like_request(device: &str, entry_key: &str, path: &str) -> PeerRequest {
    PeerRequest {
        path: path.into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: Some(LikeToggle {
            device_id: device.into(),
            device_name: format!("{device} name"),
            entry_key: entry_key.into(),
            liked: true,
        }),
    }
}

pub fn report_request(device: &str, entry_key: &str, kind: Option<&str>) -> PeerRequest {
    PeerRequest {
        path: "/errors/report".into(),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: Some(ClientErrorReport {
            device_id: device.into(),
            device_name: format!("{device} name"),
            entry_key: Some(entry_key.into()),
            asset_title: None,
            kind: kind.map(str::to_string),
            message: "playback failed".into(),
            context: None,
            occurred_at_ms: 1_700_000_000_000,
        }),
        like: None,
    }
}

/// Pairs an HTTP-only device and returns its bearer token.
pub async fn pair(client: &reqwest::Client, core: &ServerCore, name: &str) -> String {
    let base_url = format!("http://{}", core.http_media_addr);
    let begin: Value = client
        .post(format!("{base_url}/pair/begin"))
        .json(&json!({ "name": name }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = begin["code"].as_str().unwrap();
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
    poll["token"].as_str().unwrap().to_string()
}

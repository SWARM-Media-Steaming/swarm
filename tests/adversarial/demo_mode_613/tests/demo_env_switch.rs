//! Issue #613 — "Turning it on: demo mode is on when the environment variable
//! `SWARM_DEMO_MODE=1` is set ... It's off by default". This file is its own
//! test binary (own process) with a single test, because it edits the process
//! environment.

mod common;

use common::*;
use swarm_server::ServerCore;

async fn start_from_env(tag: &str) -> (std::sync::Arc<ServerCore>, std::path::PathBuf) {
    let base = unique_dir(tag);
    // The plain `start` has no explicit flag: only the environment can enable it.
    let core = ServerCore::start(config(&base)).await.unwrap();
    core.wait_for_scan().await.unwrap();
    core.library
        .upsert(&entry("aaaa11112222333344445555", "movies/a.mp4", "Alpha"))
        .await
        .unwrap();
    (core, base)
}

#[tokio::test]
async fn only_the_environment_variable_turns_demo_mode_on() {
    // Off by default and for "0"/empty.
    for value in [None, Some("0"), Some("")] {
        match value {
            Some(v) => std::env::set_var("SWARM_DEMO_MODE", v),
            None => std::env::remove_var("SWARM_DEMO_MODE"),
        }
        let (core, base) = start_from_env("off").await;
        assert!(!core.is_demo_mode(), "SWARM_DEMO_MODE={value:?} must leave demo mode off");
        assert!(!serde_json::to_value(core.status().await.unwrap()).unwrap()["demo_mode"]
            .as_bool()
            .unwrap());
        let like = core
            .media_service()
            .resolve_for_peer(
                &like_request("tv-a", "aaaa11112222333344445555", "/likes/toggle"),
                true,
                "TV",
                "cert-a",
            )
            .await;
        assert_eq!(like.header.status, 204, "normal behavior with {value:?}");
        drop(core);
        let _ = std::fs::remove_dir_all(base);
    }

    // On for "1": refusals, status flag (the dashboard note's source), background jobs off.
    std::env::set_var("SWARM_DEMO_MODE", "1");
    let (core, base) = start_from_env("on").await;
    assert!(core.is_demo_mode());
    let status = serde_json::to_value(core.status().await.unwrap()).unwrap();
    assert_eq!(status["demo_mode"], true, "get_status must expose demo_mode to the dashboard");
    let like = core
        .media_service()
        .resolve_for_peer(
            &like_request("tv-a", "aaaa11112222333344445555", "/likes/toggle"),
            true,
            "TV",
            "cert-a",
        )
        .await;
    assert_eq!(like.header.status, 403);
    core.set_local_transcription_enabled(true);
    core.set_local_credits_detection_enabled(true);
    assert!(!core.transcription_status().await.unwrap().enabled);
    assert_eq!(core.credits_detection_status().await.unwrap().phase, "disabled");
    drop(core);
    let _ = std::fs::remove_dir_all(base);
    std::env::remove_var("SWARM_DEMO_MODE");
}

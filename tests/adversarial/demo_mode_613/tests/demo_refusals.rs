//! Issue #613 — "Browse and play only." In demo mode anything a TV can change
//! on the server "must either be stored per device or be refused with a clear
//! error", "on both the QUIC and HTTP surfaces, and the library is unchanged".
//! With demo mode off, "behavior is unchanged".

mod common;

use common::*;
use serde_json::{json, Value};
use swarm_core::peer::{BuzzRequest, BuzzResponse};
use swarm_media::serve::Body;

fn buzz_request(req: &BuzzRequest) -> swarm_core::peer::PeerRequest {
    swarm_core::peer::PeerRequest {
        path: format!("/buzz?payload={}", hex::encode(serde_json::to_vec(req).unwrap())),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    }
}

/// The two TV-writable shared-state routes, over the QUIC peer dispatch
/// (`resolve_for_peer`, the call the QUIC stream handler makes): every
/// spelling of the route is refused, from any claimed or authenticated device
/// id, and nothing is stored.
#[tokio::test]
async fn peer_surface_refuses_writes_in_every_spelling_and_stores_nothing() {
    let fx = start("peer-refuse", true).await;
    let service = fx.core.media_service();

    let mut requests = vec![
        like_request("tv-a", &fx.entry_key, "/likes/toggle"),
        // A query string must not slip past the exact-path match.
        like_request("tv-a", &fx.entry_key, "/likes/toggle?x=1"),
        // Body id differs from the authenticated certificate identity.
        like_request("spoofed", &fx.entry_key, "/likes/toggle"),
        report_request("tv-a", &fx.entry_key, None),
        // A TV "Report a problem -> Artwork" would normally start a provider re-scrape.
        report_request("tv-a", &fx.entry_key, Some("artwork")),
    ];
    let mut query_report = report_request("tv-b", &fx.entry_key, None);
    query_report.path = "/errors/report?x=1".into();
    requests.push(query_report);

    for request in &requests {
        for owner in ["cert-a", "cert-b"] {
            let resolved = service
                .resolve_for_peer(request, true, "Reviewer TV", owner)
                .await;
            assert_eq!(
                resolved.header.status, 403,
                "{} as {owner} must be refused with 403 in demo mode",
                request.path
            );
            let Body::Bytes(bytes) = resolved.body else {
                panic!("a refusal must carry a JSON body explaining why");
            };
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"], "demo_mode");
            assert!(body["message"].as_str().unwrap().to_lowercase().contains("demo"));
        }
    }

    assert!(fx.core.library.like_counts().await.unwrap().is_empty(), "no like stored");
    assert!(fx.core.library.list_client_errors().await.unwrap().is_empty(), "no report stored");
    assert_eq!(
        fx.core.media_service().adhoc_refresh_spawn_count(),
        0,
        "an artwork report must not start a provider re-scrape on a demo server"
    );
}

/// The same refusal over the real HTTP wire, plus the browse/play routes keep
/// working and a bad route or body still changes nothing.
#[tokio::test]
async fn http_surface_refuses_writes_but_still_serves_the_catalog() {
    let fx = start("http-refuse", true).await;
    let client = reqwest::Client::new();
    let token = pair(&client, &fx.core, "Reviewer TV").await;
    let base_url = format!("http://{}", fx.core.http_media_addr);

    for path in ["/likes/toggle", "/likes/toggle?x=1"] {
        let response = client
            .post(format!("{base_url}{path}"))
            .bearer_auth(&token)
            .json(&json!({
                "device_id": "tv-http", "device_name": "TV", "entry_key": fx.entry_key, "liked": true,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "{path}");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["error"], "demo_mode");
    }
    for kind in [Value::Null, json!("artwork")] {
        let response = client
            .post(format!("{base_url}/errors/report"))
            .bearer_auth(&token)
            .json(&json!({
                "device_id": "tv-http", "device_name": "TV", "entry_key": fx.entry_key,
                "kind": kind, "message": "boom", "occurred_at_ms": 1_700_000_000_000i64,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "report kind {kind}");
    }
    // Near-miss spellings must not reach the store either (any non-2xx is fine).
    for path in ["/likes/toggle/", "//likes/toggle", "/LIKES/TOGGLE"] {
        let response = client
            .post(format!("{base_url}{path}"))
            .bearer_auth(&token)
            .json(&json!({
                "device_id": "tv-http", "device_name": "TV", "entry_key": fx.entry_key, "liked": true,
            }))
            .send()
            .await;
        if let Ok(response) = response {
            assert!(!response.status().is_success(), "{path} -> {}", response.status());
        }
    }

    // Browsing still works.
    for path in ["/catalog/thumbprint", "/catalog/manifest"] {
        let response = client
            .get(format!("{base_url}{path}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
    }

    assert!(fx.core.library.like_counts().await.unwrap().is_empty());
    assert!(fx.core.library.list_client_errors().await.unwrap().is_empty());
}

/// "With SWARM_DEMO_MODE unset, behavior is unchanged": the same two requests
/// are accepted and stored.
#[tokio::test]
async fn without_demo_mode_likes_and_reports_are_still_accepted_and_stored() {
    let fx = start("normal", false).await;
    assert!(!fx.core.is_demo_mode());
    let service = fx.core.media_service();

    let like = service
        .resolve_for_peer(&like_request("tv-a", &fx.entry_key, "/likes/toggle"), true, "TV", "cert-a")
        .await;
    assert_eq!(like.header.status, 204);
    let report = service
        .resolve_for_peer(&report_request("tv-a", &fx.entry_key, None), true, "TV", "cert-a")
        .await;
    assert_eq!(report.header.status, 204, "a normal server still records TV reports");

    assert!(!fx.core.library.like_counts().await.unwrap().is_empty());
    assert_eq!(fx.core.library.list_client_errors().await.unwrap().len(), 1);

    // And over HTTP.
    let client = reqwest::Client::new();
    let token = pair(&client, &fx.core, "Normal TV").await;
    let response = client
        .post(format!("http://{}/likes/toggle", fx.core.http_media_addr))
        .bearer_auth(&token)
        .json(&json!({
            "device_id": "tv-http", "device_name": "TV", "entry_key": fx.entry_key, "liked": true,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
}

/// "stored per device": Buzz discovery is the one other TV-writable state. In
/// demo mode it must keep working and stay keyed to the calling device, so one
/// reviewer's sessions and rejections never reach the next.
#[tokio::test]
async fn buzz_state_stays_per_device_in_demo_mode() {
    let fx = start("buzz", true).await;
    let service = fx.core.media_service();

    let start_a = service
        .resolve_for_peer(
            &buzz_request(&BuzzRequest {
                action: "start".into(),
                session_id: None,
                profile_id: None,
                value: Some("surprise_me".into()),
                media_id: None,
            }),
            true,
            "TV A",
            "cert-a",
        )
        .await;
    assert_eq!(start_a.header.status, 200, "browse-style discovery stays available");
    let Body::Bytes(bytes) = start_a.body else { panic!("json") };
    let screen: BuzzResponse = serde_json::from_slice(&bytes).unwrap();
    let picked = screen.media_id.clone().unwrap_or_else(|| fx.entry_key.clone());

    // Device B cannot drive device A's session.
    let steal = service
        .resolve_for_peer(
            &buzz_request(&BuzzRequest {
                action: "not_interested".into(),
                session_id: Some(screen.session_id.clone()),
                profile_id: None,
                value: Some("not_for_me".into()),
                media_id: Some(picked.clone()),
            }),
            true,
            "TV B",
            "cert-b",
        )
        .await;
    assert_eq!(steal.header.status, 404);

    // A's own rejection is recorded for A only.
    let reject = service
        .resolve_for_peer(
            &buzz_request(&BuzzRequest {
                action: "not_interested".into(),
                session_id: Some(screen.session_id.clone()),
                profile_id: None,
                value: Some("not_for_me".into()),
                media_id: Some(picked.clone()),
            }),
            true,
            "TV A",
            "cert-a",
        )
        .await;
    assert!(reject.header.status < 300, "own session stays usable: {}", reject.header.status);
    let a = fx.core.library.buzz_history("cert-a", None).await.unwrap();
    let b = fx.core.library.buzz_history("cert-b", None).await.unwrap();
    assert!(a.rejected.contains_key(&picked));
    assert!(b.rejected.is_empty(), "reviewer B must not inherit reviewer A's rejections");
}

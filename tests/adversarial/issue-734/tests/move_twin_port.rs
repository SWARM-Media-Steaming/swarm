//! Issue #734 changed which port a move records for "is the other computer
//! running this server?". The old computer records where to ask the *new*
//! one, so a busy TCP port on the old computer must not change that answer.

use axum::{routing::post, Json, Router};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use swarm_media::roots::MediaRoot;
use swarm_server::server_move::{
    discovery, journal, receive, send, Code, ReceiveOptions, SendOptions, Sent, Status, Switch,
    Tuning,
};
use swarm_server::{AccountToken, ServerConfig, ServerCore, TokenStoreMode};
use tokio::sync::{mpsc, watch};

async fn start(data: &Path, media: &Path, bind: SocketAddr) -> Arc<ServerCore> {
    let core = ServerCore::start(ServerConfig {
        media_roots: vec![MediaRoot {
            label: "Movies".into(),
            path: media.into(),
            asset_type: Default::default(),
        }],
        scan_options: Default::default(),
        data_dir: data.into(),
        bind,
        http_media_bind: "127.0.0.1:0".parse().unwrap(),
        http_media_tls_bind: None,
        allowed_fingerprints: vec![],
        token_store_mode: TokenStoreMode::FileOnly,
        managed_rendezvous_url: None,
    })
    .await
    .unwrap();
    core.wait_for_scan().await.unwrap();
    core
}

#[tokio::test(flavor = "multi_thread")]
async fn the_old_computer_still_finds_the_new_one_after_its_own_port_was_busy() {
    // The SWARM service, saying both computers use one account.
    let router = Router::new().route(
        "/api/v1/desktop-auth/move-proof",
        post(|| async { Json(serde_json::json!({ "status": "matched" })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let account = AccountToken {
        token: "token".into(),
        service_url,
    };

    let tmp = tempfile::tempdir().unwrap();
    let [old_data, new_data, media] = ["old", "new", "media"].map(|name| {
        let path = tmp.path().join(name);
        std::fs::create_dir(&path).unwrap();
        path
    });
    std::fs::write(media.join("Film.mp4"), "film").unwrap();
    std::fs::write(
        old_data.join("settings.json"),
        serde_json::json!({
            "media_roots": [{ "label": "Movies", "path": media, "asset_type": "movies" }]
        })
        .to_string(),
    )
    .unwrap();

    // The port every SWARM server uses is taken for TCP on the old computer.
    let taken = TcpListener::bind("0.0.0.0:0").unwrap();
    let standard = taken.local_addr().unwrap().port();
    let old = start(&old_data, &media, ([127, 0, 0, 1], standard).into()).await;

    let (_cancel_new, cancelled_new) = watch::channel(false);
    let (switch, choices) = mpsc::channel(1);
    let waiting = Status::default();
    let receiving = tokio::spawn({
        let (status, options) = (
            waiting.clone(),
            ReceiveOptions {
                data_dir: new_data.clone(),
                name: "New computer".into(),
                account: account.clone(),
                bind: "127.0.0.1:0".parse().unwrap(),
                own_core: Arc::new(|| None),
                tuning: Tuning::default(),
            },
        );
        async move { receive(options, &status, choices, cancelled_new).await }
    });
    let shown = tokio::time::timeout(
        Duration::from_secs(20),
        waiting.subscribe().wait_for(|s| s.code.is_some()),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();

    switch
        .send(Switch {
            root_map: [("Movies".to_string(), media.to_string_lossy().into_owned())].into(),
        })
        .await
        .unwrap();
    let (_cancel_old, cancelled_old) = watch::channel(false);
    let sent = send(
        SendOptions {
            core: Arc::clone(&old),
            data_dir: old_data.clone(),
            name: "Old computer".into(),
            account,
            target: shown.addresses[0].parse().unwrap(),
            code: Code::parse(shown.code.as_deref().unwrap()).unwrap(),
            tuning: Tuning::default(),
        },
        &Status::default(),
        cancelled_old,
    )
    .await
    .unwrap();
    assert_eq!(sent, Sent::Moved);
    receiving.await.unwrap().unwrap();

    // The new computer installs and runs on the standard port, which is free
    // there. IPv6 loopback stands in for its separate UDP port space.
    drop(taken);
    assert!(journal::finish_at_startup(&new_data).unwrap().success);
    let new = start(
        &new_data,
        &media,
        (std::net::Ipv6Addr::LOCALHOST, standard).into(),
    )
    .await;
    assert_eq!(new.identity.fingerprint, old.identity.fingerprint);

    // What the old computer asks before it lets this server start again.
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(old_data.join("move-out.json")).unwrap()).unwrap();
    let asked = SocketAddr::new(
        record["peer"]["address"].as_str().unwrap().parse().unwrap(),
        record["peer"]["info_port"].as_u64().unwrap() as u16,
    );
    assert!(
        discovery::server_is_running(asked, &old.identity.fingerprint, Duration::from_secs(3)).await,
        "the old computer asks {asked}, but the new one answers on port {standard}; \
         it would start a second copy of the server"
    );
}

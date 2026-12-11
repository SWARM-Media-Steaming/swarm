//! Issue #593: "Signing out stops everything `ServerCore` serves: active
//! streams and transcodes, HTTP media, QUIC peers, LAN discovery, and the
//! remote link."
//!
//! The desktop app turns a sign-out (and a 401/403 recheck) into
//! `ServerCore::stop_serving` on the running core, which retires the
//! signaling session that keeps this server online in its SWARM. The
//! connectivity supervisor then skips every pass while the core is stopped.
//!
//! A link attempt the supervisor had *already started* when the person
//! signed out is not stopped, though: when the SWARM service answers it, the
//! attempt goes on to open a brand-new signaling session, and nothing ever
//! closes it again. The signed-out server stays online in its swarm
//! (reachable for hole-punch offers) until the app restarts.
//!
//! The race is made deterministic with a local fake of the SWARM service
//! that holds the managed-swarm provisioning answer until after the sign-out.
//! Evidence is the fake's own count of open signaling sessions, plus the
//! core's link status. Afterwards, signing back in (resuming the core) must
//! bring the link back, which also proves the fake really accepts sessions.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use axum::{Json, Router};
use serde_json::json;
use swarm_core::signal::SignalMessage;
use swarm_server::{ServerConfig, ServerCore, TokenStoreMode};

static FIXTURE: AtomicU64 = AtomicU64::new(0);

/// A stand-in for the SWARM service: managed-swarm provisioning (held until
/// the test releases it) and the signaling WebSocket.
#[derive(Clone)]
struct FakeService {
    provisions: Arc<AtomicUsize>,
    release: tokio::sync::watch::Sender<bool>,
    open_sessions: Arc<AtomicUsize>,
    sessions_opened: Arc<AtomicUsize>,
}

async fn provision(State(fake): State<FakeService>) -> Response {
    fake.provisions.fetch_add(1, Ordering::SeqCst);
    let mut release = fake.release.subscribe();
    let _ = release.wait_for(|released| *released).await;
    Json(json!({
        "access_token": "fake-managed-access-token",
        "device_id": "fake-server-device",
        "swarm": { "id": "fake-swarm", "name": "Fake SWARM" },
        "lease_expires_at": "2099-01-01T00:00:00Z",
    }))
    .into_response()
}

async fn signaling(State(fake): State<FakeService>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| run_session(fake, socket))
}

fn text(message: &SignalMessage) -> Message {
    Message::Text(serde_json::to_string(message).unwrap().into())
}

async fn run_session(fake: FakeService, mut socket: WebSocket) {
    let Some(Ok(Message::Text(hello))) = socket.recv().await else { return };
    let Ok(SignalMessage::Hello { .. }) = serde_json::from_str::<SignalMessage>(&hello) else {
        return;
    };
    let ack = SignalMessage::HelloAck {
        session_id: format!("session-{}", fake.sessions_opened.load(Ordering::SeqCst)),
        observed_addr: "127.0.0.1:1".into(),
        reflector_ports: vec![9],
    };
    if socket.send(text(&ack)).await.is_err() {
        return;
    }
    fake.sessions_opened.fetch_add(1, Ordering::SeqCst);
    fake.open_sessions.fetch_add(1, Ordering::SeqCst);
    while let Some(Ok(frame)) = socket.recv().await {
        match frame {
            Message::Text(body) => {
                if let Ok(SignalMessage::Ping { seq }) = serde_json::from_str(&body) {
                    let _ = socket.send(text(&SignalMessage::Pong { seq })).await;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    fake.open_sessions.fetch_sub(1, Ordering::SeqCst);
}

async fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "code": "not_found", "message": "not found" })),
    )
        .into_response()
}

async fn start_fake_service() -> (String, FakeService) {
    let (release, _) = tokio::sync::watch::channel(false);
    let fake = FakeService {
        provisions: Arc::new(AtomicUsize::new(0)),
        release,
        open_sessions: Arc::new(AtomicUsize::new(0)),
        sessions_opened: Arc::new(AtomicUsize::new(0)),
    };
    let router = Router::new()
        .route("/api/v1/managed-swarms/provision", post(provision))
        .route("/api/v1/ws", any(signaling))
        .fallback(not_found)
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    (url, fake)
}

struct Fixture {
    base: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

async fn start_core(service_url: &str) -> (Fixture, Arc<ServerCore>) {
    let n = FIXTURE.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "swarm-adv-593-remote-link-{}-{n}",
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
        managed_rendezvous_url: Some(service_url.to_string()),
    })
    .await
    .expect("media server core starts");
    (Fixture { base }, core)
}

async fn wait_until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    condition()
}

/// "Signing out stops everything ServerCore serves: ... and the remote
/// link." A link attempt that was already in flight when the person signed
/// out must not leave the signed-out server online in its swarm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_attempt_in_flight_at_sign_out_leaves_no_signaling_session_open() {
    let (service_url, fake) = start_fake_service().await;
    // Startup's own inline attempt is held too: it gives up after the
    // startup wait and the connectivity supervisor takes over.
    let (_fixture, core) = start_core(&service_url).await;

    // The supervisor's attempt has reached the service and is waiting for
    // its answer when the person signs out.
    assert!(
        wait_until(Duration::from_secs(60), || fake.provisions.load(Ordering::SeqCst) >= 2).await,
        "the connectivity supervisor never retried the SWARM link (provision requests seen: {})",
        fake.provisions.load(Ordering::SeqCst)
    );
    assert_eq!(fake.open_sessions.load(Ordering::SeqCst), 0, "no link exists before the sign-out");
    core.stop_serving();
    assert!(!core.is_serving(), "the server is signed out");

    // The SWARM service answers the attempt that was already in flight; give
    // that attempt time to finish (it takes milliseconds against this fake).
    fake.release.send_replace(true);
    tokio::time::sleep(Duration::from_secs(4)).await;

    // Allow one more supervisor pass (15 s by default) to notice and close a
    // session the late answer opened; a signed-out server must not stay
    // online in its swarm beyond that.
    let link_down = wait_until(Duration::from_secs(20), || {
        fake.open_sessions.load(Ordering::SeqCst) == 0 && !core.swarm_link_status().signaling
    })
    .await;
    let open = fake.open_sessions.load(Ordering::SeqCst);
    let status = core.swarm_link_status();
    assert!(!core.is_serving(), "nothing resumed the server");
    assert!(
        link_down && open == 0,
        "{open} signaling session(s) to the SWARM service are still open 24s after sign-out \
         (opened {} in total), so the signed-out server is still online in its swarm (core link \
         status: state {:?}, signaling {})",
        fake.sessions_opened.load(Ordering::SeqCst),
        status.state,
        status.signaling
    );
    assert!(
        !status.signaling,
        "the core reports a live signaling session after sign-out (state {:?})",
        status.state
    );

    // Signing back in brings the remote link back without a restart (and
    // shows the fake service really accepts signaling sessions).
    core.resume_serving();
    assert!(
        wait_until(Duration::from_secs(30), || fake.open_sessions.load(Ordering::SeqCst) == 1).await,
        "signing back in did not bring the remote link back (open sessions: {}, link: {:?})",
        fake.open_sessions.load(Ordering::SeqCst),
        core.swarm_link_status().state
    );
    core.stop_serving();
}

//! Issue #593: the SWARM account requirement holds while the server runs.
//!
//! The shared harness never registers the account gate (the rest of this
//! suite stays ungated). These scenarios start a real `ServerCore` through the
//! harness, then register an `AccountState` against a local fake of the
//! account service whose `whoami` answer each test controls, and drive the
//! real commands (`get_account_status`, `account_sign_out`) and the real
//! recheck. Evidence is taken from the real listeners: an open QUIC
//! connection to the core and plain HTTP requests to its media port.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use swarm_server::ServerCore;
use tauri::test::MockRuntime;
use tauri::Manager;

use super::harness::{test_app_with_media_root, TestApp};
use crate::gui_account::{AccountPhase, AccountState};
use crate::{account_sign_out, get_account_status, recheck_account, AppState};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Answer {
    Ok,
    Unauthorized,
    Forbidden,
    ServerError,
    Hang,
}

/// A stand-in for the account service's desktop-auth endpoints.
struct FakeAccountService {
    url: String,
    answer: Arc<Mutex<Answer>>,
    task: tokio::task::JoinHandle<()>,
}

impl FakeAccountService {
    async fn start() -> Self {
        let answer = Arc::new(Mutex::new(Answer::Ok));
        let whoami_answer = Arc::clone(&answer);
        let router = Router::new()
            .route(
                "/api/v1/desktop-auth/whoami",
                get(move || {
                    let answer = *whoami_answer.lock().unwrap();
                    async move {
                        let error = |status: StatusCode, code: &str| {
                            (status, Json(serde_json::json!({ "code": code, "message": code })))
                        };
                        match answer {
                            Answer::Ok => (
                                StatusCode::OK,
                                Json(serde_json::json!({ "email": "owner@example.com", "is_admin": false })),
                            ),
                            Answer::Unauthorized => error(StatusCode::UNAUTHORIZED, "unauthorized"),
                            Answer::Forbidden => error(StatusCode::FORBIDDEN, "account_disabled"),
                            Answer::ServerError => error(StatusCode::BAD_GATEWAY, "upstream"),
                            Answer::Hang => {
                                tokio::time::sleep(Duration::from_secs(60)).await;
                                error(StatusCode::OK, "late")
                            }
                        }
                    }
                }),
            )
            .route(
                "/api/v1/desktop-auth/logout",
                post(|| async { Json(serde_json::json!({})) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self { url, answer, task }
    }

    fn answer(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }
}

impl Drop for FakeAccountService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Gated {
    test_app: TestApp,
    _root: tempfile::TempDir,
    account_dir: tempfile::TempDir,
    core: Arc<ServerCore>,
    service: FakeAccountService,
}

impl Gated {
    fn app(&self) -> tauri::AppHandle<MockRuntime> {
        self.test_app.handle()
    }

    fn token_path(&self) -> std::path::PathBuf {
        self.account_dir.path().join("account-token")
    }

    fn save_token(&self, token: &str) {
        swarm_stun_client::TokenStore::file_only(self.token_path())
            .save(token)
            .expect("save account token");
    }

    fn account(&self) -> Arc<AccountState> {
        Arc::clone(&self.app().state::<Arc<AccountState>>())
    }

    async fn phase(&self) -> AccountPhase {
        self.account().status().await.phase
    }
}

/// A running core, then a gate signed in through the real launch check.
async fn signed_in_server() -> Gated {
    let (test_app, root) = test_app_with_media_root().await;
    let app = test_app.handle();
    let core = app.state::<AppState>().core(&app).await.expect("core starts");
    let service = FakeAccountService::start().await;
    let account_dir = tempfile::tempdir().unwrap();
    let gated = Gated { test_app, _root: root, account_dir, core, service };
    gated.save_token("desktop-token");
    app.manage(Arc::new(
        AccountState::new(gated.account_dir.path().to_path_buf(), gated.service.url.clone())
            .with_verify_timeout(Duration::from_millis(800)),
    ));
    let status = get_account_status(app.clone(), Some(true)).await.unwrap();
    assert_eq!(status["phase"], "signed_in", "{status}");
    assert!(gated.core.is_serving());
    gated
}

async fn health_status(addr: SocketAddr) -> Option<u16> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    client
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .ok()
        .map(|response| response.status().as_u16())
}

/// A paired TV's open QUIC connection to the core, with a request stream
/// already open on it.
async fn connect_peer(core: &ServerCore) -> Result<quinn::Connection, String> {
    let dir = tempfile::tempdir().unwrap();
    let identity = swarm_p2p::identity::ensure_identity(dir.path()).unwrap();
    core.allowed.replace([identity.fingerprint.clone()]);
    tokio::time::timeout(
        Duration::from_secs(5),
        swarm_p2p::endpoint::connect(core.listen_addr, &identity, &core.identity.fingerprint),
    )
    .await
    .map_err(|_| "connect timed out".to_string())?
    .map_err(|err| err.to_string())
}

async fn assert_stopped(gated: &Gated) {
    assert!(!gated.core.is_serving(), "the core must stop serving");
    let transcodes = gated.core.media_service().transcode_manager();
    assert!(transcodes.is_stopped(), "no playback or transcode may start");
    assert_eq!(transcodes.active_sessions(), 0);
    assert_eq!(health_status(gated.core.http_media_addr).await, Some(503), "HTTP media must refuse requests");
    let app = gated.app();
    let err = app.state::<AppState>().core(&app).await.err();
    assert_eq!(err.as_deref(), Some("account_required"), "commands must send the window back to sign-in");
}

async fn assert_running(gated: &Gated) {
    assert!(gated.core.is_serving(), "the core must keep serving");
    assert!(
        !gated.core.media_service().transcode_manager().is_stopped(),
        "playback must be admitted"
    );
    assert_eq!(health_status(gated.core.http_media_addr).await, Some(200));
    let app = gated.app();
    let core = app.state::<AppState>().core(&app).await.expect("commands keep working");
    assert!(Arc::ptr_eq(&core, &gated.core), "the same core keeps running");
}

#[tokio::test]
async fn signing_out_stops_streams_refuses_requests_and_signing_in_restarts() {
    let gated = signed_in_server().await;
    let app = gated.app();
    assert_running(&gated).await;

    // A TV is connected and has a request stream in flight.
    let connection = connect_peer(&gated.core).await.expect("a paired TV connects");
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    send.write_all(b"{").await.unwrap();

    let status = account_sign_out(app.clone()).await.expect("sign out");
    assert_eq!(status.phase, AccountPhase::SignedOut);
    assert!(!gated.token_path().exists(), "sign-out deletes the saved sign-in");

    let closed = tokio::time::timeout(Duration::from_secs(5), connection.closed())
        .await
        .expect("the open connection must be closed at once");
    assert!(
        matches!(closed, quinn::ConnectionError::ApplicationClosed(_)),
        "expected the server to close the connection, got {closed:?}"
    );
    let mut buffer = [0u8; 16];
    assert!(recv.read(&mut buffer).await.is_err(), "the in-flight stream must end");
    assert!(connect_peer(&gated.core).await.is_err(), "a new connection must be refused");
    assert_stopped(&gated).await;
    let status = get_account_status(app.clone(), None).await.unwrap();
    assert_eq!(status["phase"], "signed_out");

    // Signing in again (the approved token lands) restarts it, no relaunch.
    gated.save_token("new-desktop-token");
    let status = get_account_status(app.clone(), Some(true)).await.unwrap();
    assert_eq!(status["phase"], "signed_in", "{status}");
    assert_running(&gated).await;
    let connection = connect_peer(&gated.core).await.expect("TVs connect again");
    connection.close(quinn::VarInt::from_u32(0), b"done");
}

#[tokio::test]
async fn a_401_on_recheck_stops_the_server_and_shows_signed_out() {
    let gated = signed_in_server().await;
    gated.service.answer(Answer::Unauthorized);

    let status = recheck_account(&gated.app()).await.expect("a recheck ran");

    assert_eq!(status.phase, AccountPhase::SignedOut);
    assert!(status.message.unwrap_or_default().contains("media server stopped"));
    assert!(!gated.token_path().exists(), "a rejected sign-in is deleted");
    assert_stopped(&gated).await;
    // Signed out: there is nothing to recheck until someone signs in.
    assert!(recheck_account(&gated.app()).await.is_none());
}

#[tokio::test]
async fn a_403_on_recheck_stops_the_server_and_shows_disabled() {
    let gated = signed_in_server().await;
    gated.service.answer(Answer::Forbidden);

    let status = recheck_account(&gated.app()).await.expect("a recheck ran");

    assert_eq!(status.phase, AccountPhase::Disabled);
    assert!(!gated.token_path().exists());
    assert_stopped(&gated).await;
    assert_eq!(gated.phase().await, AccountPhase::Disabled);
}

#[tokio::test]
async fn an_unreachable_service_on_recheck_keeps_the_server_and_the_sign_in() {
    let mut gated = signed_in_server().await;
    let connection = connect_peer(&gated.core).await.expect("a paired TV connects");

    for answer in [Answer::ServerError, Answer::Hang] {
        gated.service.answer(answer);
        let status = recheck_account(&gated.app()).await.expect("a recheck ran");
        assert_eq!(status.phase, AccountPhase::SignedIn, "{answer:?} must not end the sign-in");
        assert!(gated.token_path().exists(), "{answer:?} must not delete the saved sign-in");
        assert_running(&gated).await;
    }

    // The service is gone entirely: connection refused.
    let url = gated.service.url.clone();
    gated.service.task.abort();
    let _ = (&mut gated.service.task).await;
    assert!(reqwest::get(format!("{url}/api/v1/desktop-auth/whoami")).await.is_err());
    let status = recheck_account(&gated.app()).await.expect("a recheck ran");
    assert_eq!(status.phase, AccountPhase::SignedIn, "a network error must not end the sign-in");
    assert!(gated.token_path().exists());
    // Retry from the window during the outage must not stop it either.
    let status = get_account_status(gated.app(), Some(true)).await.unwrap();
    assert_eq!(status["phase"], "signed_in");
    assert_running(&gated).await;

    assert!(
        tokio::time::timeout(Duration::from_millis(300), connection.closed()).await.is_err(),
        "the TV's connection must stay open through the outage"
    );
    connection.close(quinn::VarInt::from_u32(0), b"done");
}

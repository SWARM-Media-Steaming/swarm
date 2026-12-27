//! Adversarial UAT for issue #861 (Google sign-in). The service's own tests
//! prove the linking rules and the limit itself; two sentences of the issue
//! are not proved there, because breaking either leaves those tests green:
//!
//! - "Do this and the link in one transaction."
//! - "Limit `GET /api/v1/oauth/{provider}/start` per client address"
//!
//! Requests go through the real router with a chosen client address. Needs a
//! Postgres server for scratch databases (`SWARM_TEST_DATABASE_URL`), like the
//! service's own tests.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, Response, StatusCode};
use axum::Router;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::Config;
use stun_server::db::ScratchDb;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router_with_providers;
use stun_server::routes::oauth::ProviderAccess;
use stun_server::security::{hash_password, verify_password, AllocationLimiter, BruteForceBlocker};
use stun_server::state::AppState;
use tower::ServiceExt;

#[path = "../../../../apps/stun-server/tests/support/fake_provider.rs"]
mod fake_provider;
use fake_provider::FakeProvider;

const PUBLIC_URL: &str = "http://test.invalid";
const PASSWORD: &str = "correct horse battery";
const HOME: &str = "203.0.113.9:40000";
const ELSEWHERE: &str = "203.0.113.10:40000";

/// The service with Google enabled and answered by a fake one.
async fn service() -> (Router, FakeProvider, sqlx::PgPool, ScratchDb) {
    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, scratch) = stun_server::db::connect_scratch_db(&admin_url, "adv861")
        .await
        .expect("a Postgres server for scratch databases (SWARM_TEST_DATABASE_URL)");
    let hour = Duration::from_secs(3600);
    let state = Arc::new(AppState {
        db: db.clone(),
        hub: Hub::new(),
        config: Config {
            database_url: "scratch".into(),
            http_bind: "127.0.0.1:0".parse().unwrap(),
            reflector_ports: vec![443, 3478],
            public_url: PUBLIC_URL.into(),
            session_ttl_secs: 3600,
            join_code_ttl_secs: 900,
            activation_ttl_secs: 600,
            managed_swarm_lease_secs: 2_592_000,
            managed_swarm_max_clients: 20,
            demo: Default::default(),
            smtp: None,
            admin_emails: Vec::new(),
            secret_key: Some([9u8; 32]),
        },
        blocker: BruteForceBlocker::new(),
        activation_allocations: AllocationLimiter::new(20, hour),
        demo_allocations: AllocationLimiter::new(30, hour),
        managed_swarm_allocations: AllocationLimiter::new(5, hour),
        desktop_auth_allocations: AllocationLimiter::new(30, hour),
        http: reqwest::Client::new(),
        mailer: Mailer::from_config(None),
    });
    sqlx::query(
        "INSERT INTO oauth_providers (provider, enabled, client_id, client_secret_enc, updated_at) \
         VALUES ('google', TRUE, $1, $2, 1)",
    )
    .bind(fake_provider::CLIENT_ID)
    .bind(stun_server::crypto::encrypt(&[9u8; 32], fake_provider::CLIENT_SECRET))
    .execute(&db)
    .await
    .unwrap();
    let google = FakeProvider::start().await;
    let access = ProviderAccess::fake(&google.origin);
    let router = build_router_with_providers(state, None, db.clone(), None, access);
    (router, google, db, scratch)
}

/// A browser at `from` opens `path`.
async fn open(router: &Router, from: &str, path: &str, cookie: &str) -> Response<Body> {
    let mut request = Request::get(path).header("cookie", cookie).body(Body::empty()).unwrap();
    let from: SocketAddr = from.parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(from));
    router.clone().oneshot(request).await.unwrap()
}

fn header(response: &Response<Body>, name: &str) -> String {
    response.headers()[name].to_str().unwrap().to_string()
}

/// Continue with Google: start, agree at the provider, and come back.
async fn continue_with_google(router: &Router) -> Response<Body> {
    let started = open(router, HOME, "/api/v1/oauth/google/start", "").await;
    assert_eq!(started.status(), StatusCode::SEE_OTHER);
    let cookie = header(&started, "set-cookie").split(';').next().unwrap().to_string();
    let browser = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let agreed = browser.get(header(&started, "location")).send().await.unwrap();
    let back = agreed.headers()["location"].to_str().unwrap().strip_prefix(PUBLIC_URL).unwrap();
    open(router, HOME, back, &cookie).await
}

/// What the account's earlier owner still has: a confirmed email, the
/// password, browser and desktop sessions, the Microsoft link, email tokens.
async fn account(db: &sqlx::PgPool) -> (bool, bool, [i64; 4]) {
    let (confirmed, hash, sessions, desktops, links, tokens): (bool, String, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT email_verified_at IS NOT NULL, password_hash, \
            (SELECT COUNT(*) FROM sessions WHERE token_hash = 'earlier'), \
            (SELECT COUNT(*) FROM desktop_sessions), \
            (SELECT COUNT(*) FROM oauth_identities WHERE provider = 'microsoft'), \
            (SELECT COUNT(*) FROM email_tokens) FROM users",
    )
    .fetch_one(db)
    .await
    .unwrap();
    (confirmed, verify_password(PASSWORD, &hash), [sessions, desktops, links, tokens])
}

/// Issue #861: "first remove that account's password, browser sessions,
/// desktop sessions, other linked providers and pending email tokens. Do this
/// and the link in one transaction." So a link that fails removes nothing.
#[tokio::test]
async fn a_link_that_fails_leaves_the_unconfirmed_account_as_it_was() {
    let (router, google, db, scratch) = service().await;
    sqlx::query("INSERT INTO users (id, email, password_hash, created_at) VALUES ('u', 'pat@gmail.com', $1, 1)")
        .bind(hash_password(PASSWORD).unwrap())
        .execute(&db)
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at, expires_at) \
             VALUES ('earlier', 'u', 1, 1, 9999999999); \
         INSERT INTO desktop_sessions (token_hash, id, user_id, device_name, machine_id, platform, app_version, \
             created_at, last_verified_at, last_ip) VALUES ('d', 'd', 'u', 'pc', 'pc', 'windows', '1', 1, 1, ''); \
         INSERT INTO oauth_identities (provider, subject, user_id, email, created_at, last_used_at) \
             VALUES ('microsoft', 'm', 'u', 'pat@gmail.com', 1, 1); \
         INSERT INTO email_tokens (token_hash, user_id, purpose, expires_at) VALUES ('v', 'u', 'verify', 9999999999); \
         CREATE FUNCTION refuse_link() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'the link cannot be stored'; END $$; \
         CREATE TRIGGER refuse_link BEFORE INSERT ON oauth_identities \
             FOR EACH ROW EXECUTE FUNCTION refuse_link();",
    )
    .execute(&db)
    .await
    .unwrap();
    google.signed_in_as(json!({"sub": "g-1", "email": "pat@gmail.com", "email_verified": true}));

    let failed = continue_with_google(&router).await;
    assert_ne!(failed.headers().get("location").map(|to| to.as_bytes()), Some(&b"/#signed-in"[..]));
    assert_eq!(account(&db).await, (false, true, [1, 1, 1, 1]), "a failed link must change nothing");

    // The same sign-in does remove them all once the link can be stored.
    sqlx::raw_sql("DROP TRIGGER refuse_link ON oauth_identities").execute(&db).await.unwrap();
    assert_eq!(header(&continue_with_google(&router).await, "location"), "/#signed-in");
    assert_eq!(account(&db).await, (true, false, [0, 0, 0, 0]));
    db.close().await;
    scratch.cleanup().await;
}

/// Issue #861: "Limit `GET /api/v1/oauth/{provider}/start` per client address,
/// like the passkey start route." One address must not use up another's.
#[tokio::test]
async fn an_address_that_used_up_its_starts_does_not_block_another() {
    let (router, _google, db, scratch) = service().await;
    let start = "/api/v1/oauth/google/start";
    let mut allowed = 0;
    while open(&router, HOME, start, "").await.status() == StatusCode::SEE_OTHER {
        allowed += 1;
        assert!(allowed < 1000, "sign-in starts are not limited");
    }
    assert_eq!(open(&router, HOME, start, "").await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(open(&router, ELSEWHERE, start, "").await.status(), StatusCode::SEE_OTHER);
    db.close().await;
    scratch.cleanup().await;
}

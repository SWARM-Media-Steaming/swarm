//! Issue #861: "first remove that account's password, browser sessions, desktop
//! sessions, other linked providers and pending email tokens. Do this and the
//! link in one transaction."
//!
//! Whoever registered the address first may have a password change in flight
//! when its owner signs in with Google. The session was checked before the
//! removal, so the change must not set a new password after it.
//!
//! Needs a Postgres server for scratch databases (`SWARM_TEST_DATABASE_URL`),
//! like the service's own tests.

use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use stun_server::config::Config;
use stun_server::db::ScratchDb;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router_with_providers;
use stun_server::routes::oauth::ProviderAccess;
use stun_server::security::{AllocationLimiter, BruteForceBlocker};
use stun_server::state::AppState;

#[path = "../../../../../apps/stun-server/tests/support/fake_provider.rs"]
mod fake_provider;
use fake_provider::FakeProvider;

const PUBLIC_URL: &str = "http://test.invalid";
const EMAIL: &str = "owner@gmail.com";
const FIRST_PASSWORD: &str = "registered it first";
const LATE_PASSWORD: &str = "set after the removal";

/// The service on a local port, with Google enabled and answered by a fake one.
async fn service() -> (String, FakeProvider, sqlx::PgPool, ScratchDb) {
    let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
    let (db, scratch) = stun_server::db::connect_scratch_db(&admin_url, "sec861")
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
            session_ttl_secs: 30 * 24 * 3600,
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
    let router =
        build_router_with_providers(state, None, db.clone(), None, ProviderAccess::fake(&google.origin));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    (base, google, db, scratch)
}

fn browser() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

/// The cookies a response sets, as a browser sends them back.
fn cookies(response: &reqwest::Response) -> String {
    let set = response.headers().get_all("set-cookie").iter();
    set.map(|value| value.to_str().unwrap().split(';').next().unwrap()).collect::<Vec<_>>().join("; ")
}

fn landing(response: &reqwest::Response) -> String {
    response.headers()["location"].to_str().unwrap().to_string()
}

async fn login(base: &str, email: &str, password: &str) -> reqwest::Response {
    let credentials = json!({"email": email, "password": password});
    browser().post(format!("{base}/api/v1/auth/login")).json(&credentials).send().await.unwrap()
}

fn change_password(base: &str, cookies: &str, current: &str, new: &str) -> reqwest::RequestBuilder {
    let csrf = cookies.split("swarm_csrf=").nth(1).unwrap().split(';').next().unwrap();
    browser()
        .post(format!("{base}/api/v1/auth/password"))
        .header("cookie", cookies)
        .header("x-swarm-csrf", csrf)
        .json(&json!({"current_password": current, "new_password": new}))
}

/// Continue with Google: start, agree at the provider, and come back.
async fn continue_with_google(base: &str, query: &str, session: &str) -> reqwest::Response {
    let start = format!("{base}/api/v1/oauth/google/start{query}");
    let started = browser().get(start).header("cookie", session).send().await.unwrap();
    let agreed = browser().get(landing(&started)).send().await.unwrap();
    let back = landing(&agreed).replacen(PUBLIC_URL, base, 1);
    browser().get(back).header("cookie", cookies(&started)).send().await.unwrap()
}

#[tokio::test]
async fn a_password_change_in_flight_cannot_undo_the_removal_of_the_password() {
    let (base, google, db, scratch) = service().await;
    let registration = json!({"email": EMAIL, "password": FIRST_PASSWORD});
    let registered = browser().post(format!("{base}/api/v1/auth/register")).json(&registration).send().await;
    assert_eq!(registered.unwrap().status(), 201);
    let earlier = cookies(&login(&base, EMAIL, FIRST_PASSWORD).await);

    // Hold the change just after its session check. A session unused for six
    // hours is refreshed there, so pausing that refresh fixes the order that
    // otherwise depends on timing. Nothing else in this test updates a session.
    sqlx::raw_sql(
        "UPDATE sessions SET last_seen_at = last_seen_at - 86400; \
         CREATE FUNCTION pause() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock_shared(861); RETURN NULL; END $$; \
         CREATE TRIGGER pause BEFORE UPDATE ON sessions FOR EACH STATEMENT EXECUTE FUNCTION pause();",
    )
    .execute(&db)
    .await
    .unwrap();
    let mut pause = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(861)").execute(&mut *pause).await.unwrap();

    // The current password is wrong, so only the removal can let this through.
    let late = tokio::spawn(change_password(&base, &earlier, "not the password", LATE_PASSWORD).send());
    let paused = "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                  AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))";
    tokio::time::timeout(Duration::from_secs(20), async {
        while !sqlx::query_scalar::<_, bool>(paused).fetch_one(&db).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the password change never reached its session check");

    google.signed_in_as(json!({"sub": "g-owner", "email": EMAIL, "email_verified": true}));
    let owner_base = base.clone();
    let mut owner = tokio::spawn(async move { continue_with_google(&owner_base, "", "").await });
    // Making the owner wait for the change is fine too, so do not insist on
    // the owner finishing first.
    let early = tokio::time::timeout(Duration::from_secs(5), &mut owner).await;
    pause.rollback().await.unwrap();
    let late = late.await.unwrap().unwrap().status();
    let owner = match early {
        Ok(owner) => owner.unwrap(),
        Err(_) => owner.await.unwrap(),
    };
    assert_eq!(landing(&owner), "/#signed-in");

    let intruder = login(&base, EMAIL, LATE_PASSWORD).await.status();
    let session = browser().get(format!("{base}/api/v1/auth/session")).header("cookie", cookies(&owner));
    let session: Value = session.send().await.unwrap().json().await.unwrap();
    db.close().await;
    scratch.cleanup().await;
    assert_eq!(
        (intruder.as_u16(), &session["authenticated"], &session["has_password"]),
        (401, &json!(true), &json!(false)),
        "whoever registered the address got back in, or signed its owner out (the change answered {late})"
    );
}

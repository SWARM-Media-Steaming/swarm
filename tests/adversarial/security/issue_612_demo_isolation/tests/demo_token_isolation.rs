//! Adversarial security tests for issue #612 (public demo swarm).
//!
//! Issue #612, "Isolation": "a demo membership grants access to the demo swarm
//! only. It never adds the device to another swarm, and it gives no account
//! access. A demo token must be refused by any route for another swarm."
//!
//! `POST /api/v1/demo/join` refreshes an existing demo device record when the
//! caller presents the same `machine_id`: it issues a fresh token and stores
//! the caller's certificate fingerprint. The machine id is not a secret (the
//! Fire TV app includes it in the error reports it sends to the media server a
//! failure is about, so the owners of other people's servers a TV uses learn
//! it), and a TV that tried the demo keeps the same record when it later pairs
//! with a real server using the token it already holds.
//!
//! These tests check that a stranger who presents that machine id to the
//! public demo route gets nothing for the other swarm: the token they receive
//! is refused there, the other swarm's roster (which media servers pin
//! certificates from) never lists their certificate, and the real TV keeps
//! working. They mirror the existing service test
//! `a_server_cannot_replace_the_identity_another_server_approved`, with the
//! anonymous demo route as the party claiming the TV's machine id.
//!
//! Needs a Postgres server the tests may create scratch databases on, the same
//! one the service's own tests use (`SWARM_TEST_DATABASE_URL`, default
//! `postgres://postgres:postgres@localhost:5432/postgres`). Each test gets its
//! own uniquely named database and its own service on a random local port.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use stun_server::config::{Config, DemoConfig};
use stun_server::db::ScratchDb;
use stun_server::email::Mailer;
use stun_server::hub::Hub;
use stun_server::routes::build_router;
use stun_server::security::{AllocationLimiter, BruteForceBlocker};
use stun_server::state::AppState;
use swarm_core::rest::{
    ActivationStatusResponse, CreateActivationResponse, DeviceRegistration, DeviceType,
    ProvisionManagedSwarmResponse, RegisterDeviceResponse, SwarmDevicesResponse,
};

const DEMO_BYTE: &str = "dd";
const HOME_BYTE: &str = "e1";
/// The TV's installation id, as the Fire TV app generates it.
const TV_MACHINE_ID: &str = "3f0c9d4e-2b7a-4c1e-9f55-61a2b8c7d0e4";
const TV_FINGERPRINT_BYTE: &str = "22";
const STRANGER_FINGERPRINT_BYTE: &str = "66";

fn admin_url() -> String {
    std::env::var("SWARM_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into())
}

/// The service with the public demo configured, on its own scratch database.
async fn spawn_demo_service() -> (String, ScratchDb) {
    let (db, scratch) = stun_server::db::connect_scratch_db(&admin_url(), "sec612")
        .await
        .expect("a Postgres server for scratch databases (SWARM_TEST_DATABASE_URL)");
    let config = Config {
        database_url: "scratch".into(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        reflector_ports: vec![443, 3478],
        public_url: "http://test.invalid".into(),
        session_ttl_secs: 3600,
        join_code_ttl_secs: 900,
        activation_ttl_secs: 600,
        managed_swarm_lease_secs: 2_592_000,
        managed_swarm_max_clients: 20,
        demo: DemoConfig {
            swarm_id: Some(DEMO_BYTE.repeat(32)),
            max_members: 500,
        },
        smtp: None,
        admin_emails: Vec::new(),
        secret_key: None,
    };
    let state = Arc::new(AppState {
        db,
        hub: Hub::new(),
        config,
        blocker: BruteForceBlocker::new(),
        activation_allocations: AllocationLimiter::new(20, Duration::from_secs(3600)),
        demo_allocations: AllocationLimiter::new(30, Duration::from_secs(3600)),
        managed_swarm_allocations: AllocationLimiter::new(5, Duration::from_secs(3600)),
        desktop_auth_allocations: AllocationLimiter::new(30, Duration::from_secs(3600)),
        http: reqwest::Client::new(),
        mailer: Mailer::from_config(None),
    });
    let router = build_router(state, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (format!("http://{addr}"), scratch)
}

fn registration(
    name: &str,
    device_type: DeviceType,
    machine: &str,
    fp_byte: &str,
) -> DeviceRegistration {
    DeviceRegistration {
        name: name.into(),
        device_type,
        machine_id: machine.into(),
        cert_fingerprint: fp_byte.repeat(32),
        platform: "firetv-api25".into(),
        app_version: "0.1.0".into(),
        metadata: Default::default(),
    }
}

fn the_tv() -> DeviceRegistration {
    registration(
        "Living Room TV",
        DeviceType::Client,
        TV_MACHINE_ID,
        TV_FINGERPRINT_BYTE,
    )
}

/// Someone else who learned the TV's machine id, presenting `fp_byte` as their
/// certificate: either their own, or a copy of the TV's (every roster the TV
/// is listed in publishes it).
fn the_stranger(fp_byte: &str) -> DeviceRegistration {
    registration("Living Room TV", DeviceType::Client, TV_MACHINE_ID, fp_byte)
}

async fn provision_server(base: &str, byte: &str, name: &str) -> ProvisionManagedSwarmResponse {
    reqwest::Client::new()
        .post(format!("{base}/api/v1/managed-swarms/provision"))
        .json(&serde_json::json!({
            "swarm_id": byte.repeat(32),
            "claim_token": byte.repeat(32),
            "swarm_name": name,
            "device": registration(name, DeviceType::Server, name, byte),
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn demo_join(base: &str, device: &DeviceRegistration) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{base}/api/v1/demo/join"))
        .json(&serde_json::json!({ "device": device }))
        .send()
        .await
        .unwrap()
}

async fn demo_join_ok(base: &str, device: &DeviceRegistration) -> RegisterDeviceResponse {
    let response = demo_join(base, device).await;
    assert_eq!(response.status(), 200, "the demo join itself must work");
    response.json().await.unwrap()
}

async fn roster_status(base: &str, swarm_id: &str, token: &str) -> u16 {
    reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn roster_for_device(base: &str, swarm_id: &str, token: &str) -> SwarmDevicesResponse {
    reqwest::Client::new()
        .get(format!("{base}/api/v1/swarms/{swarm_id}/devices"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// Pair `tv` with `server` the way the Fire TV app does once it holds a demo
/// token: it requests the activation with the token it already has (starting
/// over without it if the service refuses that token), the server approves,
/// and the TV then uses whichever token the approval is bound to.
async fn add_server_like_the_tv_app(
    base: &str,
    server: &ProvisionManagedSwarmResponse,
    tv: &DeviceRegistration,
    held: &RegisterDeviceResponse,
) -> String {
    let http = reqwest::Client::new();
    let url = format!("{base}/api/v1/activations");
    let body = serde_json::json!({ "device": tv });
    let mut response = http
        .post(&url)
        .bearer_auth(&held.access_token)
        .json(&body)
        .send()
        .await
        .unwrap();
    let mut used_held_token = true;
    if matches!(response.status().as_u16(), 401 | 403) {
        used_held_token = false;
        response = http.post(&url).json(&body).send().await.unwrap();
    }
    let activation: CreateActivationResponse =
        response.error_for_status().unwrap().json().await.unwrap();
    let approved: ActivationStatusResponse = http
        .post(format!(
            "{base}/api/v1/activations/{}/approve",
            activation.activation_id
        ))
        .bearer_auth(&server.access_token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let approved_device = approved.device_id.expect("an approval names the device");
    if used_held_token && approved_device == held.device_id {
        held.access_token.clone()
    } else {
        activation.access_token
    }
}

/// A browser session for a signed-up account (cookies handled by hand).
struct Browser {
    base: String,
    session: String,
    csrf: String,
}

impl Browser {
    async fn sign_up(base: &str, email: &str) -> Self {
        let http = reqwest::Client::new();
        let credentials = serde_json::json!({"email": email, "password": "correct horse battery"});
        let registered = http
            .post(format!("{base}/api/v1/auth/register"))
            .json(&credentials)
            .send()
            .await
            .unwrap();
        assert_eq!(registered.status(), 201);
        let login = http
            .post(format!("{base}/api/v1/auth/login"))
            .json(&credentials)
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let (mut session, mut csrf) = (String::new(), String::new());
        for value in login.headers().get_all(reqwest::header::SET_COOKIE) {
            let raw = value.to_str().unwrap();
            let (pair, _) = raw.split_once(';').unwrap_or((raw, ""));
            match pair.split_once('=') {
                Some(("swarm_session", v)) => session = v.to_string(),
                Some(("swarm_csrf", v)) => csrf = v.to_string(),
                _ => {}
            }
        }
        assert!(
            !session.is_empty() && !csrf.is_empty(),
            "login sets both cookies"
        );
        Self {
            base: base.to_string(),
            session,
            csrf,
        }
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .request(method, format!("{}{path}", self.base))
            .header(
                "cookie",
                format!("swarm_session={}; swarm_csrf={}", self.session, self.csrf),
            )
            .header("x-swarm-csrf", &self.csrf)
    }

    async fn json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        self.request(method, path)
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

/// Who reads the other swarm's roster to see which certificates it pins.
enum RosterReader<'a> {
    Device(&'a str),
    Owner(&'a Browser),
}

async fn read_roster(
    base: &str,
    swarm_id: &str,
    reader: &RosterReader<'_>,
) -> SwarmDevicesResponse {
    match reader {
        RosterReader::Device(token) => roster_for_device(base, swarm_id, token).await,
        RosterReader::Owner(owner) => owner
            .request(
                reqwest::Method::GET,
                &format!("/api/v1/swarms/{swarm_id}/devices"),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap(),
    }
}

/// A stranger joins the demo with the TV's machine id: first with their own
/// certificate, then with a copy of the TV's. Whatever the demo route does,
/// the stranger must get nothing in `other_swarm`, that swarm's roster must
/// keep pinning only the TV's own certificate, and the TV's own token
/// (`tv_token`) must keep working there. Returns the problems found.
async fn stranger_gets_nothing_in(
    base: &str,
    other_swarm: &str,
    reader: RosterReader<'_>,
    tv_token: &str,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (fp_byte, which) in [
        (STRANGER_FINGERPRINT_BYTE, "their own certificate"),
        (
            TV_FINGERPRINT_BYTE,
            "a copy of the TV's published certificate fingerprint",
        ),
    ] {
        let response = demo_join(base, &the_stranger(fp_byte)).await;
        if response.status().as_u16() == 200 {
            let stolen: RegisterDeviceResponse = response.json().await.unwrap();
            let other = roster_status(base, other_swarm, &stolen.access_token).await;
            if other != 401 && other != 403 {
                problems.push(format!(
                    "a token returned by POST /api/v1/demo/join to a stranger presenting the TV's \
                     machine_id with {which} was accepted with {other} by the other swarm's \
                     device list; a demo token must be refused there (401/403)"
                ));
            }
        }
        if fp_byte == STRANGER_FINGERPRINT_BYTE {
            let roster = read_roster(base, other_swarm, &reader).await;
            let stranger_fp = STRANGER_FINGERPRINT_BYTE.repeat(32);
            if roster
                .devices
                .iter()
                .any(|d| d.cert_fingerprint == stranger_fp)
            {
                problems.push(
                    "the other swarm's roster now lists the stranger's certificate for the TV, \
                     so its media server would pin it and accept the stranger's connection"
                        .into(),
                );
            }
            let tv_fp = TV_FINGERPRINT_BYTE.repeat(32);
            if !roster.devices.iter().any(|d| d.cert_fingerprint == tv_fp) {
                problems.push(
                    "the other swarm's roster no longer lists the TV's own certificate".into(),
                );
            }
        }
    }
    let still = roster_status(base, other_swarm, tv_token).await;
    if still != 200 {
        problems.push(format!(
            "after the stranger's demo joins the TV's own token gets {still} from the other \
             swarm's device list; an anonymous demo join must not lock the TV out of it"
        ));
    }
    problems
}

/// Issue #612: "A demo token must be refused by any route for another swarm."
/// A TV tries the demo, then its owner adds their own media server the way the
/// Fire TV app does (reusing the token it holds). Someone who knows the TV's
/// machine id then joins the demo with it.
#[tokio::test]
async fn a_demo_join_cannot_take_over_a_tv_that_a_real_server_approved() {
    let (base, scratch) = spawn_demo_service().await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let home = provision_server(&base, HOME_BYTE, "Home Server").await;

    let tv = the_tv();
    let joined = demo_join_ok(&base, &tv).await;
    let tv_home_token = add_server_like_the_tv_app(&base, &home, &tv, &joined).await;
    assert_eq!(
        roster_status(&base, &home.swarm.id, &tv_home_token).await,
        200,
        "precondition: the TV can use the server it was just added to"
    );

    let problems = stranger_gets_nothing_in(
        &base,
        &home.swarm.id,
        RosterReader::Device(&home.access_token),
        &tv_home_token,
    )
    .await;
    scratch.cleanup().await;
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Issue #612: "A demo token must be refused by any route for another swarm."
/// The same take-over through the other pairing path: the TV, holding its demo
/// token, redeems a join code the owner of a family swarm gave it.
#[tokio::test]
async fn a_demo_join_cannot_take_over_a_tv_that_joined_another_swarm_with_a_code() {
    let (base, scratch) = spawn_demo_service().await;
    provision_server(&base, DEMO_BYTE, "SWARM Demo").await;
    let owner = Browser::sign_up(&base, "family-owner@fixture.test").await;
    let family = owner
        .json(
            reqwest::Method::POST,
            "/api/v1/swarms",
            serde_json::json!({"name": "Family"}),
        )
        .await;
    let family_id = family["id"].as_str().unwrap().to_string();
    let code = owner
        .json(
            reqwest::Method::POST,
            &format!("/api/v1/swarms/{family_id}/codes"),
            serde_json::json!({}),
        )
        .await;

    let joined = demo_join_ok(&base, &the_tv()).await;
    let redeemed = reqwest::Client::new()
        .post(format!("{base}/api/v1/swarms/join"))
        .bearer_auth(&joined.access_token)
        .json(&serde_json::json!({ "code": code["code"] }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16();

    let problems = if redeemed == 200 {
        // The TV is now in the family swarm under its demo record.
        stranger_gets_nothing_in(
            &base,
            &family_id,
            RosterReader::Owner(&owner),
            &joined.access_token,
        )
        .await
    } else {
        // The service kept the demo token out of the family swarm, so there
        // is nothing in it for a stranger to take.
        Vec::new()
    };
    scratch.cleanup().await;
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

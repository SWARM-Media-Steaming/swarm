//! Google and GitHub sign-in on a local port, for the Rust tests and the
//! browser tests' site. It checks what the service sends the way the real
//! ones do: the client, the redirect address, PKCE and single-use codes.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use stun_server::security::new_id;

pub const CLIENT_ID: &str = "fake-client";
pub const CLIENT_SECRET: &str = "fake-secret";

type Fields = HashMap<String, String>;

#[derive(Default)]
struct Accounts {
    /// Who is signed in at the provider: Google's user-info answer, or
    /// `{"id", "emails"}` for GitHub.
    person: Value,
    /// Code to the request it was issued for and the person who agreed.
    codes: HashMap<String, (Fields, Value)>,
    tokens: HashMap<String, Value>,
}

type Shared = Arc<Mutex<Accounts>>;

#[derive(Clone)]
pub struct FakeProvider {
    pub origin: String,
    accounts: Shared,
}

impl FakeProvider {
    pub async fn start() -> Self {
        let accounts = Shared::default();
        let router = Router::new()
            .route("/accounts.google.com/o/oauth2/v2/auth", get(authorize))
            .route("/oauth2.googleapis.com/token", post(token))
            .route("/openidconnect.googleapis.com/v1/userinfo", get(google_user))
            .route("/github.com/login/oauth/authorize", get(authorize))
            .route("/github.com/login/oauth/access_token", post(token))
            .route("/api.github.com/user", get(github_user))
            .route("/api.github.com/user/emails", get(github_emails))
            .with_state(accounts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { origin, accounts }
    }

    /// The person who agrees to every sign-in from now on.
    pub fn signed_in_as(&self, person: Value) {
        self.accounts.lock().unwrap().person = person;
    }
}

/// The consent page, for someone who agrees at once.
async fn authorize(State(accounts): State<Shared>, Query(request): Query<Fields>) -> Response {
    let sent = |field: &str| request.get(field).cloned().unwrap_or_default();
    if sent("client_id") != CLIENT_ID
        || sent("response_type") != "code"
        || sent("code_challenge_method") != "S256"
        || sent("state").is_empty()
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let code = new_id();
    let back = format!("{}?code={code}&state={}", sent("redirect_uri"), sent("state"));
    let mut accounts = accounts.lock().unwrap();
    let person = accounts.person.clone();
    accounts.codes.insert(code, (request, person));
    Redirect::to(&back).into_response()
}

async fn token(State(accounts): State<Shared>, Form(form): Form<Fields>) -> Json<Value> {
    let sent = |field: &str| form.get(field).cloned().unwrap_or_default();
    let mut accounts = accounts.lock().unwrap();
    let Some((request, person)) = accounts.codes.remove(&sent("code")) else {
        return Json(json!({"error": "invalid_grant"}));
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(sent("code_verifier")));
    if sent("client_id") != CLIENT_ID
        || sent("client_secret") != CLIENT_SECRET
        || request.get("redirect_uri") != Some(&sent("redirect_uri"))
        || request.get("code_challenge") != Some(&challenge)
    {
        return Json(json!({"error": "invalid_request"}));
    }
    let token = new_id();
    accounts.tokens.insert(token.clone(), person);
    Json(json!({"access_token": token, "token_type": "Bearer"}))
}

fn person(accounts: &Shared, headers: &HeaderMap) -> Result<Value, StatusCode> {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .and_then(|token| accounts.lock().unwrap().tokens.get(token).cloned())
        .ok_or(StatusCode::UNAUTHORIZED)
}

async fn google_user(State(accounts): State<Shared>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    person(&accounts, &headers).map(Json)
}

async fn github_user(State(accounts): State<Shared>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    Ok(Json(json!({"id": person(&accounts, &headers)?["id"]})))
}

async fn github_emails(State(accounts): State<Shared>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    Ok(Json(person(&accounts, &headers)?["emails"].clone()))
}

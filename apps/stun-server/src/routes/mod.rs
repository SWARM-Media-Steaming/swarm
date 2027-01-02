//! Router assembly + OpenAPI document.

pub mod admin;
pub mod auth;
pub mod demo;
pub mod desktop;
pub mod devices;
pub mod managed;
pub mod oauth;
pub mod passkeys;
pub mod platform;
pub mod roku;
pub mod swarms;
pub mod ws;

use crate::config::PasskeyConfig;
use crate::passkeys::Passkeys;
use crate::routes::oauth::ProviderAccess;
use crate::state::SharedState;
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use tower_http::services::{ServeDir, ServeFile};
use utoipa::openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "SWARM Rendezvous API",
        description = "Rendezvous service for the SWARM P2P media suite: accounts, swarms, join codes, device registry, and WSS signaling (see /api/v1/ws — not representable in OpenAPI).",
        version = env!("CARGO_PKG_VERSION"),
    ),
    paths(
        auth::register, auth::login, auth::logout, auth::session, auth::change_password,
        auth::verify_email, auth::request_reset, auth::reset_password,
        auth::resend_verification, auth::providers,
        passkeys::register_start, passkeys::register_finish, passkeys::list, passkeys::remove,
        passkeys::login_start, passkeys::login_finish,
        desktop::start, desktop::token, desktop::whoami, desktop::logout, desktop::move_proof,
        swarms::list, swarms::create, swarms::delete, swarms::create_code, swarms::devices, swarms::leave,
        devices::register, devices::join_swarm, devices::my_devices, devices::revoke, devices::patch_metadata, roku::publish,
        devices::report_lan_clients,
        managed::provision, managed::claim_account, managed::create_activation, managed::lookup_activation,
        managed::approve_activation, managed::activation_status,
        demo::availability, demo::join,
    ),
    components(schemas(
        swarm_core::rest::DeviceType, swarm_core::rest::RegisterDeviceRequest,
        swarm_core::rest::DeviceRegistration, swarm_core::rest::RegisterDeviceResponse,
        swarm_core::rest::JoinSwarmRequest, swarm_core::rest::SwarmSummary,
        swarm_core::rest::SwarmDevice, swarm_core::rest::SwarmDevicesResponse,
        swarm_core::rest::MetadataPatchRequest, swarm_core::rest::ApiError,
        swarm_core::rest::RokuAddressRequest, swarm_core::rest::RokuAddressResponse,
        swarm_core::rest::ProvisionManagedSwarmRequest, swarm_core::rest::ProvisionManagedSwarmResponse,
        swarm_core::rest::CreateActivationRequest, swarm_core::rest::CreateActivationResponse,
        swarm_core::rest::LookupActivationRequest, swarm_core::rest::ActivationPreview,
        swarm_core::rest::ActivationStatus, swarm_core::rest::ActivationStatusResponse,
        swarm_core::rest::DesktopAuthStartRequest, swarm_core::rest::DesktopAuthStartResponse,
        swarm_core::rest::DesktopAuthTokenRequest, swarm_core::rest::DesktopAuthTokenResponse,
        swarm_core::rest::DesktopAuthStatus, swarm_core::rest::DesktopAccount,
        swarm_core::rest::MoveProofRequest, swarm_core::rest::MoveProofResponse,
        swarm_core::rest::MoveRole, swarm_core::rest::MoveProofStatus,
        swarm_core::rest::LanClientReport, swarm_core::rest::LanClientsReport,
        swarm_core::rest::ClaimManagedSwarmAccountRequest,
        swarm_core::rest::DemoAvailabilityResponse, swarm_core::rest::DemoJoinRequest,
    )),
    modifiers(&SecuritySchemes),
    tags(
        (name = "auth", description = "Account registration and sessions (browser, cookie auth)"),
        (name = "passkeys", description = "Passkey sign-in and the signed-in account's passkeys"),
        (name = "swarms", description = "Swarm management and rosters"),
        (name = "devices", description = "Device registration and management"),
        (name = "managed swarms", description = "Media-server-owned automatic swarms"),
        (name = "activation", description = "Short-lived TV activation approved by a media server"),
        (name = "demo", description = "Public demo swarm any TV can join without pairing"),
        (name = "desktop sign-in", description = "Browser sign-in for the desktop media server"),
    )
)]
pub struct ApiDoc;

struct SecuritySchemes;

impl Modify for SecuritySchemes {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearerAuth",
            SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
        );
        components.add_security_scheme(
            "sessionCookie",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(
                crate::authn::SESSION_COOKIE,
            ))),
        );
    }
}

pub fn build_router(state: SharedState, static_dir: Option<&str>) -> Router {
    let telemetry = state.db.clone();
    build_router_with_telemetry(state, static_dir, telemetry)
}

/// Passkeys use the public URL's host as their domain, and are off when that
/// cannot work (an IP address, or plain HTTP other than localhost).
pub fn build_router_with_telemetry(
    state: SharedState,
    static_dir: Option<&str>,
    telemetry: sqlx::PgPool,
) -> Router {
    let passkeys = PasskeyConfig::resolve(&state.config.public_url, None);
    build_router_with_passkeys(state, static_dir, telemetry, passkeys.as_ref())
}

/// The full router, with the passkey relying party given explicitly
/// (`SWARM_PASSKEY_RP_ID` in production). `None` turns passkeys off.
pub fn build_router_with_passkeys(
    state: SharedState,
    static_dir: Option<&str>,
    telemetry: sqlx::PgPool,
    passkeys: Option<&PasskeyConfig>,
) -> Router {
    build_router_with_providers(state, static_dir, telemetry, passkeys, ProviderAccess::default())
}

/// The full router with the sign-in providers replaced. Only tests use this,
/// to stand in a fake provider.
pub fn build_router_with_providers(
    state: SharedState,
    static_dir: Option<&str>,
    telemetry: sqlx::PgPool,
    passkeys: Option<&PasskeyConfig>,
    providers: ProviderAccess,
) -> Router {
    let platform = platform::router(state.clone(), telemetry);
    let api = Router::new()
        .route("/auth/register", post(auth::register))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/session", get(auth::session))
        .route("/auth/account", delete(auth::delete_account))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/verify", post(auth::verify_email))
        .route("/auth/request-reset", post(auth::request_reset))
        .route("/auth/reset", post(auth::reset_password))
        .route("/auth/resend-verification", post(auth::resend_verification))
        .route("/auth/providers", get(auth::providers))
        .route("/oauth/{provider}/start", get(oauth::start))
        .route("/oauth/{provider}/callback", get(oauth::callback))
        .route("/me/providers/{provider}", delete(auth::unlink_provider))
        .route("/auth/passkey/start", post(passkeys::login_start))
        .route("/auth/passkey/finish", post(passkeys::login_finish))
        .route("/me/passkeys", get(passkeys::list))
        .route("/me/passkeys/start", post(passkeys::register_start))
        .route("/me/passkeys/finish", post(passkeys::register_finish))
        .route("/me/passkeys/{id}", delete(passkeys::remove))
        .route("/me/desktop-sessions", get(desktop::my_sessions))
        .route("/me/desktop-sessions/{id}", delete(desktop::revoke_my_session))
        .route("/desktop-auth/start", post(desktop::start))
        .route("/desktop-auth/token", post(desktop::token))
        .route("/desktop-auth/whoami", get(desktop::whoami))
        .route("/desktop-auth/logout", post(desktop::logout))
        .route("/desktop-auth/move-proof", post(desktop::move_proof))
        .route("/desktop-auth/{flow_id}", get(desktop::preview))
        .route("/desktop-auth/{flow_id}/approve", post(desktop::approve))
        .route("/admin/overview", get(admin::overview))
        .route("/admin/users", get(admin::users))
        .route("/admin/users/{user_id}", get(admin::user_detail).delete(admin::delete_user))
        .route("/admin/users/{user_id}/disabled", post(admin::set_disabled))
        .route("/admin/users/{user_id}/admin", post(admin::set_admin))
        .route("/admin/devices", get(admin::devices))
        .route("/admin/devices/{device_id}", delete(admin::revoke))
        .route("/admin/swarms", get(admin::swarms))
        .route("/admin/logins", get(admin::logins))
        .route("/admin/sso", get(admin::sso_settings))
        .route("/admin/sso/{provider}", put(admin::update_sso))
        .route("/swarms", get(swarms::list).post(swarms::create))
        .route("/swarms/join", post(devices::join_swarm))
        .route("/swarms/{swarm_id}", delete(swarms::delete))
        .route("/swarms/{swarm_id}/codes", post(swarms::create_code))
        .route("/swarms/{swarm_id}/devices", get(swarms::devices))
        .route(
            "/swarms/{swarm_id}/devices/{device_id}",
            delete(swarms::leave),
        )
        .route("/devices/roku-address", post(roku::publish))
        .route("/devices/register", post(devices::register))
        .route("/me/devices", get(devices::my_devices))
        .route("/devices/{device_id}", delete(devices::revoke))
        .route(
            "/devices/{device_id}/metadata",
            patch(devices::patch_metadata),
        )
        .route(
            "/devices/{device_id}/lan-clients",
            put(devices::report_lan_clients),
        )
        .route("/managed-swarms/account", post(managed::claim_account))
        .route("/managed-swarms/provision", post(managed::provision))
        .route("/activations", post(managed::create_activation))
        .route("/activations/lookup", post(managed::lookup_activation))
        .route(
            "/activations/{activation_id}",
            get(managed::activation_status),
        )
        .route(
            "/activations/{activation_id}/approve",
            post(managed::approve_activation),
        )
        .route("/demo", get(demo::availability))
        .route("/demo/join", post(demo::join))
        .route("/ws", get(ws::upgrade))
        .layer(axum::Extension(Passkeys::new(passkeys)))
        .layer(axum::Extension(providers));

    let mut router = Router::new()
        .nest("/api/v1", api)
        .nest("/api/platform/v1", platform)
        .route("/health", get(|| async { "ok" }))
        .route("/ready", get(readiness))
        .merge(
            utoipa_swagger_ui::SwaggerUi::new("/api/docs")
                .url("/api/openapi.json", ApiDoc::openapi()),
        );
    if let Some(dir) = static_dir {
        let index = ServeFile::new(format!("{dir}/index.html"));
        router = router.fallback_service(ServeDir::new(dir).fallback(index));
    }
    router
        .layer(axum::middleware::from_fn(response_headers))
        .with_state(state)
}

async fn readiness(
    axum::extract::State(state): axum::extract::State<SharedState>,
) -> axum::http::StatusCode {
    let check = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM platform_maintenance")
        .fetch_one(&state.db);
    match tokio::time::timeout(std::time::Duration::from_secs(1), check).await {
        Ok(Ok(1)) => axum::http::StatusCode::NO_CONTENT,
        _ => axum::http::StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn response_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{header, HeaderValue};
    let sensitive = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if sensitive {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

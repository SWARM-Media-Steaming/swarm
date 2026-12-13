//! The public demo swarm.
//!
//! One media-server-owned swarm (`SWARM_DEMO_SWARM_ID`) is open to any TV that
//! asks, so app reviewers and new users can try SWARM without their own
//! server. A demo join returns the same token and swarm as an approved TV
//! activation, so the TV reuses its post-activation path.
//!
//! The demo grants membership in that one swarm and nothing else: the device
//! gets no account, is never added anywhere else, and cannot see other demo
//! TVs (see the roster and signaling filters). Demo devices and memberships
//! are marked `is_demo`; the maintenance sweep expires a membership a week
//! after the device was last seen. None of this sits on the media path.

use crate::db::now;
use crate::error::{ApiResult, AppError};
use crate::routes::devices::{replace_metadata, validate_registration};
use crate::routes::swarms::device_type_str;
use crate::security::{generate_token, new_id, token_hash};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::Json;
use sqlx::PgConnection;
use std::net::SocketAddr;
use swarm_core::rest::{
    DemoAvailabilityResponse, DemoJoinRequest, DeviceType, RegisterDeviceResponse, SwarmSummary,
};

/// A demo membership expires this long after its device was last seen.
pub const DEMO_MEMBERSHIP_TTL_SECS: i64 = 7 * 24 * 3600;

/// Whether the demo swarm exists and has room for one more member.
async fn has_room(state: &SharedState, swarm_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM managed_swarm_owners WHERE swarm_id = $1) \
         AND (SELECT COUNT(*) FROM swarm_devices WHERE swarm_id = $1 AND is_demo) < $2",
    )
    .bind(swarm_id)
    .bind(state.config.demo.max_members)
    .fetch_one(&state.db)
    .await
}

#[utoipa::path(get, path = "/api/v1/demo", operation_id = "demoAvailability", responses((status = 200, body = DemoAvailabilityResponse)), tag = "demo")]
pub async fn availability(State(state): State<SharedState>) -> Json<DemoAvailabilityResponse> {
    let available = match state.config.demo.swarm_id.as_deref() {
        None => false,
        Some(swarm_id) => has_room(&state, swarm_id).await.unwrap_or_else(|_| {
            tracing::error!("demo availability check failed");
            false
        }),
    };
    Json(DemoAvailabilityResponse { available })
}

#[utoipa::path(post, path = "/api/v1/demo/join", operation_id = "demoJoin", request_body = DemoJoinRequest,
    responses(
        (status = 200, body = RegisterDeviceResponse),
        (status = 400, body = swarm_core::rest::ApiError),
        (status = 404, body = swarm_core::rest::ApiError),
        (status = 429, body = swarm_core::rest::ApiError),
        (status = 503, body = swarm_core::rest::ApiError),
    ), tag = "demo")]
pub async fn join(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<DemoJoinRequest>,
) -> ApiResult<Json<RegisterDeviceResponse>> {
    let Some(swarm_id) = state.config.demo.swarm_id.clone() else {
        return Err(AppError::not_found("the demo is not available"));
    };
    validate_registration(&req.device)?;
    if req.device.device_type == DeviceType::Server {
        return Err(AppError::bad_request(
            "invalid_device_type",
            "the demo is for client devices",
        ));
    }
    if !state.demo_allocations.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }

    let access_token = generate_token();
    let access_hash = token_hash(&access_token);
    let ts = now();
    let mut tx = state.db.begin().await?;
    // Locking the swarm row serializes demo joins, so the member cap cannot be
    // overrun by concurrent requests and one machine cannot get two records.
    let swarm: Option<(String, String)> = sqlx::query_as(
        "SELECT s.owner_user_id, s.name FROM swarms s \
         JOIN managed_swarm_owners m ON m.swarm_id = s.id WHERE s.id = $1 FOR UPDATE OF s",
    )
    .bind(&swarm_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((owner_user_id, swarm_name)) = swarm else {
        return Err(AppError::not_found("the demo is not available"));
    };

    let existing: Option<(String, bool)> = sqlx::query_as(
        "SELECT id, is_demo FROM devices WHERE user_id = $1 AND machine_id = $2 FOR UPDATE",
    )
    .bind(&owner_user_id)
    .bind(&req.device.machine_id)
    .fetch_optional(&mut *tx)
    .await?;
    // The demo swarm's own media server (and any TV its owner approved) lives
    // under the same synthetic owner. A demo join must never take over one of
    // those records by presenting its machine_id.
    if matches!(existing, Some((_, false))) {
        return Err(AppError::bad_request(
            "invalid_machine_id",
            "machine_id is not available for the demo",
        ));
    }
    let existing_id = existing.map(|(id, _)| id);
    let already_member = match &existing_id {
        Some(id) => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM swarm_devices WHERE swarm_id = $1 AND device_id = $2)",
            )
            .bind(&swarm_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?
        }
        None => false,
    };
    if !already_member {
        let members: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM swarm_devices WHERE swarm_id = $1 AND is_demo",
        )
        .bind(&swarm_id)
        .fetch_one(&mut *tx)
        .await?;
        if members >= state.config.demo.max_members {
            return Err(AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "demo_full",
                "the demo is full right now; try again later",
            ));
        }
    }

    let device_id = upsert_demo_device(
        &mut tx,
        &owner_user_id,
        existing_id,
        &req.device,
        &access_hash,
        ts,
    )
    .await?;
    sqlx::query(
        "INSERT INTO swarm_devices (swarm_id, device_id, joined_at, is_demo) VALUES ($1, $2, $3, TRUE) \
         ON CONFLICT (swarm_id, device_id) DO UPDATE SET is_demo = TRUE",
    )
    .bind(&swarm_id)
    .bind(&device_id)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    replace_metadata(&mut tx, &device_id, &req.device.metadata).await?;
    tx.commit().await?;
    state.hub.set_peer_addr(
        &device_id,
        req.device.metadata.get("peer_addr").map(String::as_str),
    );
    Ok(Json(RegisterDeviceResponse {
        access_token,
        device_id,
        swarm: SwarmSummary {
            id: swarm_id,
            name: swarm_name,
        },
    }))
}

async fn upsert_demo_device(
    connection: &mut PgConnection,
    user_id: &str,
    existing_id: Option<String>,
    device: &swarm_core::rest::DeviceRegistration,
    access_token_hash: &str,
    ts: i64,
) -> ApiResult<String> {
    if let Some(id) = existing_id {
        sqlx::query(
            "UPDATE devices SET name = $1, device_type = $2, cert_fingerprint = $3, platform = $4, app_version = $5, \
             access_token_hash = $6, revoked_at = NULL, last_seen_at = $7 WHERE id = $8 AND is_demo",
        )
        .bind(device.name.trim())
        .bind(device_type_str(device.device_type))
        .bind(&device.cert_fingerprint)
        .bind(&device.platform)
        .bind(&device.app_version)
        .bind(access_token_hash)
        .bind(ts)
        .bind(&id)
        .execute(&mut *connection)
        .await?;
        return Ok(id);
    }
    let id = new_id();
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, platform, app_version, \
         access_token_hash, last_seen_at, created_at, is_demo) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, TRUE)",
    )
    .bind(&id)
    .bind(user_id)
    .bind(device.name.trim())
    .bind(device_type_str(device.device_type))
    .bind(&device.machine_id)
    .bind(&device.cert_fingerprint)
    .bind(&device.platform)
    .bind(&device.app_version)
    .bind(access_token_hash)
    .bind(ts)
    .bind(ts)
    .execute(&mut *connection)
    .await?;
    Ok(id)
}

/// Retention for demo memberships, run by the maintenance sweep with its own
/// clock. A membership goes once its device has not been seen for
/// [`DEMO_MEMBERSHIP_TTL_SECS`]; only demo memberships are touched, so a
/// device's other swarms stay. A demo device left with no swarm at all is
/// deleted with its metadata.
pub(crate) async fn expire_memberships(connection: &mut PgConnection, ts: i64) -> sqlx::Result<()> {
    let cutoff = ts - DEMO_MEMBERSHIP_TTL_SECS;
    sqlx::query(
        "DELETE FROM swarm_devices sd USING devices d WHERE sd.is_demo AND d.id = sd.device_id \
         AND COALESCE(d.last_seen_at, d.created_at) < $1",
    )
    .bind(cutoff)
    .execute(&mut *connection)
    .await?;
    sqlx::query(
        "DELETE FROM devices d WHERE d.is_demo AND COALESCE(d.last_seen_at, d.created_at) < $1 \
         AND NOT EXISTS (SELECT 1 FROM swarm_devices sd WHERE sd.device_id = d.id) \
         AND NOT EXISTS (SELECT 1 FROM managed_swarm_owners m WHERE m.owner_device_id = d.id)",
    )
    .bind(cutoff)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

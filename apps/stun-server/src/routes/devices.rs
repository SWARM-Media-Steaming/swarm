//! Device registration and management.
//!
//! Registration redeems a single-use, swarm-scoped join code (constant-time
//! compare on the hash, per the drone's pairing-code discipline) and returns
//! the access token exactly once. Re-registering the same (user, machine_id)
//! updates the existing device row — same machine, fresh token/cert — instead
//! of minting duplicates.

use crate::authn::{require_csrf, require_device, require_session};
use crate::db::{now, rfc3339};
use crate::error::{ApiResult, AppError};
use crate::routes::swarms::{device_type_str, parse_device_type};
use crate::security::{generate_token, new_id, token_hash};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::HeaderMap;
use axum::Json;
use axum_extra::extract::cookie::CookieJar;
use serde::Serialize;
use sqlx::PgConnection;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use swarm_core::rest::{
    DeviceRegistration, JoinSwarmRequest, MetadataPatchRequest, RegisterDeviceRequest,
    RegisterDeviceResponse, SwarmSummary,
};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct MyDevice {
    pub device_id: String,
    pub name: String,
    pub device_type: swarm_core::rest::DeviceType,
    pub platform: String,
    pub online: bool,
    pub last_seen_at: Option<String>,
    pub swarms: Vec<SwarmSummary>,
    pub app_version: String,
    /// TVs paired with this media server on its local network, as it last
    /// reported them. Empty for clients.
    pub lan_clients: Vec<LanClientView>,
}

#[derive(Serialize, ToSchema)]
pub struct LanClientView {
    pub name: String,
    pub transport: String,
    pub platform: String,
    pub paired_at: String,
    pub last_seen_at: Option<String>,
    pub reported_at: String,
}

pub(crate) async fn lan_clients_for(
    state: &SharedState,
    server_device_id: &str,
) -> ApiResult<Vec<LanClientView>> {
    let rows: Vec<(String, String, String, i64, Option<i64>, i64)> = sqlx::query_as(
        "SELECT name, transport, platform, paired_at, last_seen_at, reported_at FROM lan_clients \
         WHERE server_device_id = $1 ORDER BY COALESCE(last_seen_at, paired_at) DESC",
    )
    .bind(server_device_id)
    .fetch_all(&state.db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, transport, platform, paired_at, last_seen_at, reported_at)| LanClientView {
            name,
            transport,
            platform,
            paired_at: rfc3339(paired_at),
            last_seen_at: last_seen_at.map(rfc3339),
            reported_at: rfc3339(reported_at),
        })
        .collect())
}

/// Devices the signed-in person can see and manage: their own, plus every
/// member of a media-server swarm attached to their account.
const VISIBLE_DEVICE_FILTER: &str = "d.revoked_at IS NULL AND (d.user_id = $1 OR d.id IN ( \
     SELECT sd.device_id FROM swarm_devices sd JOIN swarms s ON s.id = sd.swarm_id \
     WHERE s.account_user_id = $1))";

#[derive(Serialize, ToSchema)]
pub struct MyDevicesResponse {
    pub devices: Vec<MyDevice>,
}

pub(crate) fn validate_registration(device: &DeviceRegistration) -> Result<(), AppError> {
    let fp = &device.cert_fingerprint;
    if fp.len() != 64
        || !fp
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(AppError::bad_request(
            "invalid_fingerprint",
            "cert_fingerprint must be 64 lowercase hex chars",
        ));
    }
    if device.name.trim().is_empty() || device.name.len() > 64 {
        return Err(AppError::bad_request(
            "invalid_name",
            "device name must be 1-64 characters",
        ));
    }
    if device.machine_id.trim().is_empty() || device.machine_id.len() > 128 {
        return Err(AppError::bad_request(
            "invalid_machine_id",
            "machine_id must be 1-128 characters",
        ));
    }
    if device.metadata.len() > 64 {
        return Err(AppError::bad_request(
            "too_much_metadata",
            "at most 64 metadata keys",
        ));
    }
    for (key, value) in &device.metadata {
        if key.is_empty() || key.len() > 64 || value.len() > 1024 {
            return Err(AppError::bad_request(
                "invalid_metadata",
                "metadata keys 1-64 chars, values <= 1024 chars",
            ));
        }
    }
    Ok(())
}

/// Look up an unexpired, unredeemed join code and mark it redeemed. The
/// SHA-256 lookup is effectively constant-time over the candidate set; the
/// UPDATE's `redeemed_by_device IS NULL` guard closes the double-redeem race.
async fn redeem_code(
    connection: &mut PgConnection,
    code: &str,
    device_id: &str,
) -> ApiResult<SwarmSummary> {
    let hash = token_hash(code.trim());
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT jc.id, s.id, s.name FROM join_codes jc JOIN swarms s ON s.id = jc.swarm_id \
         WHERE jc.code_hash = $1 AND jc.expires_at >= $2 AND jc.redeemed_by_device IS NULL",
    )
    .bind(&hash)
    .bind(now())
    .fetch_optional(&mut *connection)
    .await?;
    let Some((code_id, swarm_id, swarm_name)) = row else {
        return Err(AppError::unauthorized(
            "join code is invalid, expired, or already used",
        ));
    };
    let claimed = sqlx::query(
        "UPDATE join_codes SET redeemed_by_device = $1 WHERE id = $2 AND redeemed_by_device IS NULL",
    )
    .bind(device_id)
    .bind(&code_id)
    .execute(&mut *connection)
    .await?;
    if claimed.rows_affected() == 0 {
        return Err(AppError::unauthorized(
            "join code is invalid, expired, or already used",
        ));
    }
    Ok(SwarmSummary {
        id: swarm_id,
        name: swarm_name,
    })
}

pub(crate) async fn add_membership(
    connection: &mut PgConnection,
    swarm_id: &str,
    device_id: &str,
) -> ApiResult<()> {
    // All regular registration paths converge here, including a tokenless
    // activation whose machine_id collides with a demo TV under this owner.
    // Roll back the whole registration, including any credential changes.
    let is_demo: bool = sqlx::query_scalar("SELECT is_demo FROM devices WHERE id = $1 FOR SHARE")
        .bind(device_id)
        .fetch_one(&mut *connection)
        .await?;
    if is_demo {
        return Err(AppError::bad_request(
            "invalid_machine_id",
            "this machine_id is reserved for the public demo on this server",
        ));
    }
    sqlx::query(
        "INSERT INTO swarm_devices (swarm_id, device_id, joined_at) VALUES ($1, $2, $3) ON CONFLICT (swarm_id, device_id) DO NOTHING",
    )
    .bind(swarm_id)
    .bind(device_id)
    .bind(now())
    .execute(connection)
    .await?;
    Ok(())
}

pub(crate) async fn replace_metadata(
    connection: &mut PgConnection,
    device_id: &str,
    metadata: &BTreeMap<String, String>,
) -> ApiResult<()> {
    sqlx::query("DELETE FROM device_metadata WHERE device_id = $1")
        .bind(device_id)
        .execute(&mut *connection)
        .await?;
    for (key, value) in metadata {
        if key == "peer_addr" {
            continue;
        }
        sqlx::query("INSERT INTO device_metadata (device_id, key, value) VALUES ($1, $2, $3)")
            .bind(device_id)
            .bind(key)
            .bind(value)
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[utoipa::path(post, path = "/api/v1/devices/register", request_body = RegisterDeviceRequest,
    responses((status = 201, body = RegisterDeviceResponse), (status = 401, body = swarm_core::rest::ApiError)),
    tag = "devices")]
pub async fn register(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<RegisterDeviceRequest>,
) -> ApiResult<(axum::http::StatusCode, Json<RegisterDeviceResponse>)> {
    if state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    validate_registration(&req.device)?;

    // Device upsert, code redemption, membership, and metadata replacement
    // form one relational operation. If any step fails, no orphaned device or
    // consumed join code is left behind.
    let mut tx = state.db.begin().await?;

    // The code's swarm owner becomes the device's owning user.
    let hash = token_hash(req.code.trim());
    let owner: Option<(String,)> = sqlx::query_as(
        "SELECT s.owner_user_id FROM join_codes jc JOIN swarms s ON s.id = jc.swarm_id \
         WHERE jc.code_hash = $1 AND jc.expires_at >= $2 AND jc.redeemed_by_device IS NULL",
    )
    .bind(&hash)
    .bind(now())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((user_id,)) = owner else {
        state.blocker.record_failure(addr.ip());
        return Err(AppError::unauthorized(
            "join code is invalid, expired, or already used",
        ));
    };

    detach_foreign_approvals(&mut tx, &user_id, &req.device.machine_id).await?;

    let access_token = generate_token();
    let ts = now();
    // Upsert on (user, machine_id): same machine re-registering gets its row
    // updated (new cert fingerprint, new token, un-revoked) — the recovered
    // Overmind claim/re-register behavior.
    let device_id: String = {
        let existing: Option<(String,)> =
            sqlx::query_as("SELECT id FROM devices WHERE user_id = $1 AND machine_id = $2")
                .bind(&user_id)
                .bind(&req.device.machine_id)
                .fetch_optional(&mut *tx)
                .await?;
        match existing {
            Some((id,)) => {
                sqlx::query(
                    "UPDATE devices SET name = $1, device_type = $2, cert_fingerprint = $3, platform = $4, \
                     app_version = $5, access_token_hash = $6, revoked_at = NULL, last_seen_at = $7 WHERE id = $8",
                )
                .bind(req.device.name.trim())
                .bind(device_type_str(req.device.device_type))
                .bind(&req.device.cert_fingerprint)
                .bind(&req.device.platform)
                .bind(&req.device.app_version)
                .bind(token_hash(&access_token))
                .bind(ts)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
                id
            }
            None => {
                let id = new_id();
                sqlx::query(
                    "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, \
                     platform, app_version, access_token_hash, last_seen_at, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
                )
                .bind(&id)
                .bind(&user_id)
                .bind(req.device.name.trim())
                .bind(device_type_str(req.device.device_type))
                .bind(&req.device.machine_id)
                .bind(&req.device.cert_fingerprint)
                .bind(&req.device.platform)
                .bind(&req.device.app_version)
                .bind(token_hash(&access_token))
                .bind(ts)
                .bind(ts)
                .execute(&mut *tx)
                .await?;
                id
            }
        }
    };
    let swarm = redeem_code(&mut tx, &req.code, &device_id).await?;
    add_membership(&mut tx, &swarm.id, &device_id).await?;
    replace_metadata(&mut tx, &device_id, &req.device.metadata).await?;
    tx.commit().await?;
    state.hub.set_peer_addr(
        &device_id,
        req.device.metadata.get("peer_addr").map(String::as_str),
    );
    state.blocker.record_success(addr.ip());
    tracing::debug!("device registered");
    Ok((
        axum::http::StatusCode::CREATED,
        Json(RegisterDeviceResponse {
            access_token,
            device_id,
            swarm,
        }),
    ))
}

#[utoipa::path(post, path = "/api/v1/swarms/join", request_body = JoinSwarmRequest,
    responses((status = 200, body = SwarmSummary)), security(("bearerAuth" = [])), tag = "devices")]
pub async fn join_swarm(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<JoinSwarmRequest>,
) -> ApiResult<Json<SwarmSummary>> {
    if state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let device = require_device(&state, &headers).await?;
    // A demo token is good for the demo swarm only. The code stays unused, so
    // the TV can register with it instead and get a separate record.
    if device.is_demo {
        return Err(AppError::forbidden(
            "a demo device cannot join another swarm; register with the code instead",
        ));
    }
    let mut tx = state.db.begin().await?;
    let swarm = match redeem_code(&mut tx, &req.code, &device.device_id).await {
        Ok(swarm) => swarm,
        Err(err) => {
            state.blocker.record_failure(addr.ip());
            return Err(err);
        }
    };
    add_membership(&mut tx, &swarm.id, &device.device_id).await?;
    tx.commit().await?;
    Ok(Json(swarm))
}

#[utoipa::path(get, path = "/api/v1/me/devices", responses((status = 200, body = MyDevicesResponse)), tag = "devices")]
pub async fn my_devices(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<MyDevicesResponse>> {
    let user = require_session(&state, &jar).await?;
    let rows: Vec<(String, String, String, String, Option<i64>, String)> = sqlx::query_as(&format!(
        "SELECT d.id, d.name, d.device_type, d.platform, d.last_seen_at, d.app_version FROM devices d \
         WHERE {VISIBLE_DEVICE_FILTER} ORDER BY d.created_at"
    ))
    .bind(&user.user_id)
    .fetch_all(&state.db)
    .await?;
    let mut devices = Vec::with_capacity(rows.len());
    for (device_id, name, device_type, platform, last_seen_at, app_version) in rows {
        let lan_clients = if device_type == "client" {
            Vec::new()
        } else {
            lan_clients_for(&state, &device_id).await?
        };
        let swarms: Vec<(String, String)> = sqlx::query_as(
            "SELECT s.id, s.name FROM swarms s JOIN swarm_devices sd ON sd.swarm_id = s.id WHERE sd.device_id = $1",
        )
        .bind(&device_id)
        .fetch_all(&state.db)
        .await?;
        devices.push(MyDevice {
            online: state.hub.is_online(&device_id),
            name,
            device_type: parse_device_type(&device_type),
            platform,
            last_seen_at: last_seen_at.map(rfc3339),
            swarms: swarms
                .into_iter()
                .map(|(id, name)| SwarmSummary { id, name })
                .collect(),
            app_version,
            lan_clients,
            device_id,
        });
    }
    Ok(Json(MyDevicesResponse { devices }))
}

#[utoipa::path(delete, path = "/api/v1/devices/{device_id}",
    responses((status = 200, body = super::auth::StatusResponse)), tag = "devices")]
pub async fn revoke(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> ApiResult<Json<super::auth::StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state, &jar).await?;
    let visible: Option<String> = sqlx::query_scalar(&format!(
        "SELECT d.id FROM devices d WHERE d.id = $2 AND {VISIBLE_DEVICE_FILTER}"
    ))
    .bind(&user.user_id)
    .bind(&device_id)
    .fetch_optional(&state.db)
    .await?;
    if visible.is_none() {
        return Err(AppError::not_found("no such device"));
    }
    sign_out_of_account(&state, &user.user_id, &device_id).await?;
    Ok(Json(super::auth::StatusResponse {
        status: "ok".into(),
    }))
}

/// Remove a device from everything that belongs to this account. Another
/// person's media server may have approved the same TV, and that approval is
/// theirs to withdraw, so the device is only revoked outright when nobody else
/// still lists it (or when it is this account's own media server).
async fn sign_out_of_account(
    state: &SharedState,
    user_id: &str,
    device_id: &str,
) -> ApiResult<()> {
    let kept_elsewhere: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM swarm_devices sd JOIN swarms s ON s.id = sd.swarm_id \
             WHERE sd.device_id = $1 AND s.owner_user_id <> $2 AND s.account_user_id IS DISTINCT FROM $2) \
         AND NOT EXISTS (SELECT 1 FROM managed_swarm_owners m JOIN swarms s ON s.id = m.swarm_id \
             WHERE m.owner_device_id = $1 AND (s.owner_user_id = $2 OR s.account_user_id = $2))",
    )
    .bind(device_id)
    .bind(user_id)
    .fetch_one(&state.db)
    .await?;
    if !kept_elsewhere {
        return revoke_device(state, device_id).await;
    }
    let mut tx = state.db.begin().await?;
    rehome_shared_devices(&mut tx, &[user_id.to_string()], Some(device_id)).await?;
    sqlx::query(
        "DELETE FROM swarm_devices WHERE device_id = $1 AND swarm_id IN \
         (SELECT id FROM swarms WHERE owner_user_id = $2 OR account_user_id = $2)",
    )
    .bind(device_id)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Give a TV that several media servers approved a device record of its own.
///
/// A device row starts out under the owner of whichever server approved it
/// first, and is deleted along with that owner. Before anything happens to
/// those owners, a client that other owners' servers also approved moves to a
/// synthetic owner of its own (the per-device address never collides with
/// `UNIQUE(user_id, machine_id)`). Its id, token and memberships do not change.
/// Returns the ids of the devices that moved.
pub(crate) async fn rehome_shared_devices(
    connection: &mut PgConnection,
    owner_user_ids: &[String],
    only_device: Option<&str>,
) -> ApiResult<Vec<String>> {
    let device_ids: Vec<String> = sqlx::query_scalar(
        "SELECT d.id FROM devices d WHERE d.user_id = ANY($1) AND ($2::TEXT IS NULL OR d.id = $2) \
           AND d.device_type <> 'server' AND d.revoked_at IS NULL \
           AND NOT EXISTS (SELECT 1 FROM managed_swarm_owners m WHERE m.owner_device_id = d.id) \
           AND EXISTS (SELECT 1 FROM swarm_devices sd JOIN swarms s ON s.id = sd.swarm_id \
                       WHERE sd.device_id = d.id AND NOT (s.owner_user_id = ANY($1))) \
         FOR UPDATE OF d",
    )
    .bind(owner_user_ids)
    .bind(only_device)
    .fetch_all(&mut *connection)
    .await?;
    for device_id in &device_ids {
        let user_id = new_id();
        let ts = now();
        sqlx::query(
            "INSERT INTO users (id, email, password_hash, email_verified_at, created_at, is_managed, has_password) \
             VALUES ($1, $2, $3, $4, $4, TRUE, FALSE)",
        )
        .bind(&user_id)
        .bind(format!("managed-device+{device_id}@internal.invalid"))
        .bind(token_hash(&generate_token()))
        .bind(ts)
        .execute(&mut *connection)
        .await?;
        sqlx::query("UPDATE devices SET user_id = $1 WHERE id = $2")
            .bind(&user_id)
            .bind(device_id)
            .execute(&mut *connection)
            .await?;
    }
    Ok(device_ids)
}

/// Before an owner's server (re-)registers a client from scratch, detach any
/// existing record for that machine that other owners' servers also approved.
/// Re-registering replaces the record's certificate and token, and a server
/// must not be able to do that to an approval it did not give.
pub(crate) async fn detach_foreign_approvals(
    connection: &mut PgConnection,
    owner_user_id: &str,
    machine_id: &str,
) -> ApiResult<()> {
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1 AND machine_id = $2")
            .bind(owner_user_id)
            .bind(machine_id)
            .fetch_optional(&mut *connection)
            .await?;
    let Some(device_id) = existing else {
        return Ok(());
    };
    let moved =
        rehome_shared_devices(connection, &[owner_user_id.to_string()], Some(&device_id)).await?;
    for device_id in moved {
        sqlx::query(
            "DELETE FROM swarm_devices WHERE device_id = $1 AND swarm_id IN \
             (SELECT id FROM swarms WHERE owner_user_id = $2)",
        )
        .bind(&device_id)
        .bind(owner_user_id)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

/// Revoke a device: its token stops working, it leaves every roster, and
/// any live signaling session is told why. Shared with the admin page.
pub(crate) async fn revoke_device(state: &SharedState, device_id: &str) -> ApiResult<()> {
    let updated = sqlx::query("UPDATE devices SET revoked_at = $1 WHERE id = $2 AND revoked_at IS NULL")
        .bind(now())
        .bind(device_id)
        .execute(&state.db)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::not_found("no such device"));
    }
    // Drop it from rosters and kick any live signaling session.
    sqlx::query("DELETE FROM swarm_devices WHERE device_id = $1")
        .bind(device_id)
        .execute(&state.db)
        .await?;
    state.hub.send_to(
        device_id,
        swarm_core::signal::SignalMessage::Error {
            code: "revoked".into(),
            message: "device was revoked".into(),
        },
    );
    Ok(())
}

#[utoipa::path(patch, path = "/api/v1/devices/{device_id}/metadata", request_body = MetadataPatchRequest,
    responses((status = 200, body = super::auth::StatusResponse)), security(("bearerAuth" = [])), tag = "devices")]
pub async fn patch_metadata(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Json(req): Json<MetadataPatchRequest>,
) -> ApiResult<Json<super::auth::StatusResponse>> {
    let device = require_device(&state, &headers).await?;
    if device.device_id != device_id {
        return Err(AppError::forbidden(
            "a device may only update its own metadata",
        ));
    }
    for (key, value) in &req.metadata {
        if key.is_empty() || key.len() > 64 || value.len() > 1024 {
            return Err(AppError::bad_request(
                "invalid_metadata",
                "metadata keys 1-64 chars, values <= 1024 chars",
            ));
        }
        if key == "peer_addr" {
            state.hub.set_peer_addr(&device_id, Some(value));
            continue;
        }
        if value.is_empty() {
            sqlx::query("DELETE FROM device_metadata WHERE device_id = $1 AND key = $2")
                .bind(&device_id)
                .bind(key)
                .execute(&state.db)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO device_metadata (device_id, key, value) VALUES ($1, $2, $3) \
                 ON CONFLICT(device_id, key) DO UPDATE SET value = excluded.value",
            )
            .bind(&device_id)
            .bind(key)
            .bind(value)
            .execute(&state.db)
            .await?;
        }
    }
    Ok(Json(super::auth::StatusResponse {
        status: "ok".into(),
    }))
}

const MAX_LAN_CLIENTS: usize = 200;

#[utoipa::path(put, path = "/api/v1/devices/{device_id}/lan-clients", request_body = swarm_core::rest::LanClientsReport,
    responses((status = 200, body = super::auth::StatusResponse)), security(("bearerAuth" = [])), tag = "devices")]
pub async fn report_lan_clients(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Json(req): Json<swarm_core::rest::LanClientsReport>,
) -> ApiResult<Json<super::auth::StatusResponse>> {
    let device = require_device(&state, &headers).await?;
    if device.is_demo || device.device_id != device_id {
        return Err(AppError::forbidden("a server may only report its own clients"));
    }
    if req.clients.len() > MAX_LAN_CLIENTS {
        return Err(AppError::bad_request("too_many_clients", "at most 200 LAN clients"));
    }
    for client in &req.clients {
        let ok = |v: &str, max: usize| !v.trim().is_empty() && v.len() <= max;
        if !ok(&client.client_key, 128)
            || !ok(&client.name, 80)
            || !ok(&client.transport, 16)
            || !ok(&client.platform, 64)
        {
            return Err(AppError::bad_request("invalid_client", "LAN client fields are malformed"));
        }
    }
    let ts = now();
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM lan_clients WHERE server_device_id = $1")
        .bind(&device_id)
        .execute(&mut *tx)
        .await?;
    for client in &req.clients {
        sqlx::query(
            "INSERT INTO lan_clients (server_device_id, client_key, name, transport, platform, paired_at, last_seen_at, reported_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING",
        )
        .bind(&device_id)
        .bind(client.client_key.trim())
        .bind(client.name.trim())
        .bind(client.transport.trim())
        .bind(client.platform.trim())
        .bind(client.paired_at)
        .bind(client.last_seen_at)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
    }
    let present: Vec<String> = req.clients.iter().map(|c| c.client_key.trim().into()).collect();
    super::platform::pairing::forget_removed(&mut tx, &device_id, &present, ts).await?;
    tx.commit().await?;
    Ok(Json(super::auth::StatusResponse {
        status: "ok".into(),
    }))
}

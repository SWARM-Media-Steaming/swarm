//! Media-server-owned swarms and short-lived TV activation.
//!
//! The rendezvous service stores routing state and hashed credentials. The
//! media server remains the invitation authority: a TV cannot become a swarm
//! member until the already-registered owner device approves its activation.

use crate::authn::require_device;
use crate::db::{now, rfc3339};
use crate::error::{ApiResult, AppError};
use crate::routes::devices::{
    add_membership, detach_foreign_approvals, rehome_shared_devices, replace_metadata,
    validate_registration,
};
use crate::routes::swarms::device_type_str;
use crate::security::{generate_join_code, generate_token, new_id, token_hash, AllocationLimiter};
use crate::state::SharedState;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::Json;
use sqlx::PgConnection;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;
use swarm_core::rest::{
    ActivationPreview, ActivationStatus, ActivationStatusResponse, CreateActivationRequest,
    CreateActivationResponse, DeviceRegistration, DeviceType, LookupActivationRequest,
    ProvisionManagedSwarmRequest, ProvisionManagedSwarmResponse, SwarmSummary,
};

const MAX_MANAGED_SWARMS: i64 = 10_000;
static ACTIVATION_LOOKUPS: LazyLock<AllocationLimiter> =
    LazyLock::new(|| AllocationLimiter::strict(30, Duration::from_secs(60)));
const APPROVED_ACTIVATION_AUDIT_SECS: i64 = 30 * 24 * 3600;

#[derive(sqlx::FromRow)]
struct ActivationApprovalRow {
    device_name: String,
    device_type: String,
    machine_id: String,
    cert_fingerprint: String,
    platform: String,
    app_version: String,
    metadata_json: String,
    access_token_hash: String,
    requesting_device_id: Option<String>,
    status: String,
    expires_at: i64,
    approved_swarm_id: Option<String>,
    completed_device_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ActivationStatusRow {
    status: String,
    expires_at: i64,
    completed_device_id: Option<String>,
    swarm_id: Option<String>,
    swarm_name: Option<String>,
}

fn validate_secret(value: &str, label: &'static str) -> Result<(), AppError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(AppError::bad_request(
            "invalid_credential",
            format!("{label} must be 64 lowercase hex characters"),
        ));
    }
    Ok(())
}

async fn owner_swarm(state: &SharedState, headers: &HeaderMap) -> ApiResult<(String, String)> {
    let device = require_device(state, headers).await?;
    if device.is_demo {
        return Err(AppError::forbidden("a demo device cannot own a swarm"));
    }
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT m.swarm_id, s.name FROM managed_swarm_owners m JOIN swarms s ON s.id = m.swarm_id \
         LEFT JOIN media_servers p ON p.swarm_id = m.swarm_id
         LEFT JOIN managed_server_registration_policy policy ON policy.swarm_id = m.swarm_id
         WHERE m.owner_device_id = $1 AND (m.lease_expires_at >= $2 OR p.id IS NOT NULL)
           AND (policy.swarm_id IS NULL OR p.id IS NOT NULL)",
    )
    .bind(&device.device_id)
    .bind(now())
    .fetch_optional(&state.db)
    .await?;
    row.ok_or_else(|| AppError::forbidden("this device does not own an active managed swarm"))
}

/// Reclaim the complete synthetic owner graph for expired managed swarms.
/// Deleting the user cascades its swarm, devices, metadata, memberships and
/// owner row, so leases actually bound storage. TVs that other servers also
/// approved keep their record, whichever server approved them first.
async fn reclaim_expired_swarms(state: &SharedState) -> ApiResult<()> {
    let ts = now();
    let mut tx = state.db.begin().await?;
    let expired: Vec<String> = sqlx::query_scalar(
        "SELECT s.owner_user_id FROM swarms s \
         JOIN managed_swarm_owners m ON m.swarm_id = s.id WHERE m.lease_expires_at < $1 \
         AND NOT EXISTS (SELECT 1 FROM media_servers p WHERE p.swarm_id = s.id) \
         AND ($2::text IS NULL OR s.id <> $2)",
    )
    .bind(ts)
    .bind(&state.config.demo.swarm_id)
    .fetch_all(&mut *tx)
    .await?;
    rehome_shared_devices(&mut tx, &expired, None).await?;
    sqlx::query("DELETE FROM users WHERE id = ANY($1) AND is_managed")
        .bind(&expired)
        .execute(&mut *tx)
        .await?;
    // A TV given its own record is reclaimed once no server lists it and it
    // has been silent for as long as a server's lease.
    sqlx::query(
        "DELETE FROM users u WHERE u.is_managed AND u.email LIKE 'managed-device+%@internal.invalid' \
         AND NOT EXISTS (SELECT 1 FROM devices d WHERE d.user_id = u.id AND (COALESCE(d.last_seen_at, d.created_at) >= $1 \
             OR EXISTS (SELECT 1 FROM swarm_devices sd WHERE sd.device_id = d.id)))",
    )
    .bind(ts - state.config.managed_swarm_lease_secs)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn upsert_device(
    connection: &mut PgConnection,
    user_id: &str,
    device: &DeviceRegistration,
    access_token_hash: &str,
) -> ApiResult<String> {
    let ts = now();
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT id FROM devices WHERE user_id = $1 AND machine_id = $2")
            .bind(user_id)
            .bind(&device.machine_id)
            .fetch_optional(&mut *connection)
            .await?;
    let id = if let Some((id,)) = existing {
        sqlx::query(
            "UPDATE devices SET name = $1, device_type = $2, cert_fingerprint = $3, platform = $4, app_version = $5, \
             access_token_hash = $6, revoked_at = NULL, last_seen_at = $7 WHERE id = $8",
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
        id
    } else {
        return insert_device(connection, user_id, device, access_token_hash).await;
    };
    replace_metadata(connection, &id, &device.metadata).await?;
    Ok(id)
}

/// Registers a device that only proved its certificate. Its machine id is its
/// own claim, so it never selects a record: one held by another certificate
/// keeps its sign-in and its servers, and this device gets a record of its own.
async fn register_peer(
    connection: &mut PgConnection,
    user_id: &str,
    mut device: DeviceRegistration,
    access_token_hash: &str,
) -> ApiResult<String> {
    let own: Option<String> = sqlx::query_scalar(
        "SELECT machine_id FROM devices WHERE user_id = $1 AND cert_fingerprint = $2 \
           AND device_type = 'client' AND NOT is_demo ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(&device.cert_fingerprint)
    .fetch_optional(&mut *connection)
    .await?;
    if let Some(machine_id) = own {
        device.machine_id = machine_id;
        detach_foreign_approvals(connection, user_id, &device.machine_id).await?;
        return upsert_device(connection, user_id, &device, access_token_hash).await;
    }
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM devices WHERE user_id = $1 AND machine_id = $2)",
    )
    .bind(user_id)
    .bind(&device.machine_id)
    .fetch_one(&mut *connection)
    .await?;
    if taken {
        device.machine_id = format!("cert-{}", device.cert_fingerprint);
    }
    insert_device(connection, user_id, &device, access_token_hash).await
}

async fn insert_device(
    connection: &mut PgConnection,
    user_id: &str,
    device: &DeviceRegistration,
    access_token_hash: &str,
) -> ApiResult<String> {
    let ts = now();
    let id = new_id();
    sqlx::query(
            "INSERT INTO devices (id, user_id, name, device_type, machine_id, cert_fingerprint, platform, app_version, \
             access_token_hash, last_seen_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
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
    replace_metadata(connection, &id, &device.metadata).await?;
    Ok(id)
}

#[utoipa::path(post, path = "/api/v1/managed-swarms/provision", request_body = ProvisionManagedSwarmRequest,
    responses((status = 201, body = ProvisionManagedSwarmResponse)), tag = "managed swarms")]
pub async fn provision(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<ProvisionManagedSwarmRequest>,
) -> ApiResult<(StatusCode, Json<ProvisionManagedSwarmResponse>)> {
    validate_registration(&req.device)?;
    validate_secret(&req.swarm_id, "swarm_id")?;
    validate_secret(&req.claim_token, "claim_token")?;
    if req.device.device_type == DeviceType::Client {
        return Err(AppError::bad_request(
            "invalid_device_type",
            "managed swarm owner must be a server",
        ));
    }
    let name = req.swarm_name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(AppError::bad_request(
            "invalid_name",
            "swarm name must be 1-64 characters",
        ));
    }

    let claim_hash = token_hash(&req.claim_token);
    let existing: Option<(String, String, String)> = sqlx::query_as(
        "SELECT m.owner_device_id, d.machine_id, d.cert_fingerprint FROM managed_swarm_owners m \
         JOIN devices d ON d.id = m.owner_device_id WHERE m.swarm_id = $1 AND m.claim_token_hash = $2",
    )
    .bind(&req.swarm_id)
    .bind(&claim_hash)
    .fetch_optional(&state.db)
    .await?;
    let is_new = existing.is_none();
    if is_new {
        reclaim_expired_swarms(&state).await?;
        let managed_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM managed_swarm_owners")
            .fetch_one(&state.db)
            .await?;
        if managed_count >= MAX_MANAGED_SWARMS {
            return Err(AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "capacity",
                "managed swarm capacity is currently full",
            ));
        }
        let occupied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM swarms WHERE id = $1")
            .bind(&req.swarm_id)
            .fetch_one(&state.db)
            .await?;
        if occupied != 0 {
            state.blocker.record_failure(addr.ip());
            return Err(AppError::forbidden("managed swarm claim does not match"));
        }
        if !state.managed_swarm_allocations.allow(addr.ip()) {
            return Err(AppError::too_many_requests());
        }
    } else if let Some((_, machine_id, fingerprint)) = &existing {
        if machine_id != &req.device.machine_id || fingerprint != &req.device.cert_fingerprint {
            state.blocker.record_failure(addr.ip());
            return Err(AppError::forbidden(
                "managed swarm is bound to a different server identity",
            ));
        }
    }

    let access_token = generate_token();
    let access_hash = token_hash(&access_token);
    let ts = now();
    let lease = ts + state.config.managed_swarm_lease_secs;
    let mut tx = state.db.begin().await?;
    let (user_id, status) = if is_new {
        let user_id = new_id();
        sqlx::query("INSERT INTO users (id, email, password_hash, email_verified_at, created_at, is_managed, has_password) VALUES ($1, $2, $3, $4, $5, TRUE, FALSE)")
            .bind(&user_id)
            .bind(format!("managed+{}@internal.invalid", req.swarm_id))
            .bind(token_hash(&generate_token()))
            .bind(ts)
            .bind(ts)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO swarms (id, owner_user_id, name, created_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(&req.swarm_id)
        .bind(&user_id)
        .bind(name)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
        (user_id, StatusCode::CREATED)
    } else {
        let user_id: String = sqlx::query_scalar("SELECT owner_user_id FROM swarms WHERE id = $1")
            .bind(&req.swarm_id)
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query("UPDATE swarms SET name = $1 WHERE id = $2")
            .bind(name)
            .bind(&req.swarm_id)
            .execute(&mut *tx)
            .await?;
        (user_id, StatusCode::OK)
    };
    let device_id = upsert_device(&mut tx, &user_id, &req.device, &access_hash).await?;
    add_membership(&mut tx, &req.swarm_id, &device_id).await?;
    sqlx::query(
        "INSERT INTO managed_swarm_owners (swarm_id, owner_device_id, claim_token_hash, lease_expires_at, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT(swarm_id) DO UPDATE SET lease_expires_at = excluded.lease_expires_at, \
         updated_at = excluded.updated_at",
    )
    .bind(&req.swarm_id).bind(&device_id).bind(&claim_hash).bind(lease).bind(ts).bind(ts)
    .execute(&mut *tx).await?;
    if is_new && std::env::var("SWARM_REQUIRE_SERVER_ACCOUNT").as_deref() == Ok("true") {
        sqlx::query("INSERT INTO managed_server_registration_policy (swarm_id) VALUES ($1)")
            .bind(&req.swarm_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    state.hub.set_peer_addr(
        &device_id,
        req.device.metadata.get("peer_addr").map(String::as_str),
    );
    state.blocker.record_success(addr.ip());
    Ok((
        status,
        Json(ProvisionManagedSwarmResponse {
            access_token,
            device_id,
            swarm: SwarmSummary {
                id: req.swarm_id,
                name: name.to_string(),
            },
            lease_expires_at: rfc3339(lease),
        }),
    ))
}

#[utoipa::path(post, path = "/api/v1/activations", request_body = CreateActivationRequest,
    responses((status = 201, body = CreateActivationResponse)), tag = "activation")]
pub async fn create_activation(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<CreateActivationRequest>,
) -> ApiResult<(StatusCode, Json<CreateActivationResponse>)> {
    validate_registration(&req.device)?;
    if req.device.device_type == DeviceType::Server {
        return Err(AppError::bad_request(
            "invalid_device_type",
            "activation is for client devices",
        ));
    }
    if !state.activation_allocations.allow(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    let ts = now();
    sqlx::query(
        "DELETE FROM device_activations WHERE (expires_at < $1 AND status = 'pending') \
         OR (status = 'approved' AND approved_at < $2)",
    )
    .bind(ts)
    .bind(ts - APPROVED_ACTIVATION_AUDIT_SECS)
    .execute(&state.db)
    .await?;
    let id = new_id();
    let poll_token = generate_token();
    let access_token = generate_token();
    let expires = ts + state.config.activation_ttl_secs;
    let mut metadata = req.device.metadata.clone();
    metadata.remove("peer_addr");
    let metadata_json = serde_json::to_string(&metadata)
        .map_err(|_| AppError::bad_request("invalid_metadata", "metadata could not be encoded"))?;
    let requesting_device_id = if headers.contains_key(axum::http::header::AUTHORIZATION) {
        let device = require_device(&state, &headers).await?;
        // A 401 makes the TV retry without the demo token. Approval
        // then uses a separate record under the private server's owner.
        if device.is_demo {
            return Err(AppError::unauthorized(
                "a demo token cannot be used to add a server; request the code without it",
            ));
        }
        Some(device.device_id)
    } else {
        None
    };

    let mut code = String::new();
    let mut inserted = false;
    for _ in 0..8 {
        code = generate_join_code();
        let result = sqlx::query(
            "INSERT INTO device_activations (id, code_hash, poll_token_hash, access_token_hash, requesting_device_id, device_name, device_type, \
             machine_id, cert_fingerprint, platform, app_version, metadata_json, status, expires_at, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'pending', $13, $14)",
        )
        .bind(&id).bind(token_hash(&code)).bind(token_hash(&poll_token)).bind(token_hash(&access_token)).bind(&requesting_device_id)
        .bind(req.device.name.trim()).bind(device_type_str(req.device.device_type)).bind(&req.device.machine_id)
        .bind(&req.device.cert_fingerprint).bind(&req.device.platform).bind(&req.device.app_version)
        .bind(&metadata_json).bind(expires).bind(ts).execute(&state.db).await;
        match result {
            Ok(_) => {
                inserted = true;
                break;
            }
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => continue,
            Err(err) => return Err(err.into()),
        }
    }
    if !inserted {
        return Err(AppError::internal(
            "could not allocate a unique activation code",
        ));
    }
    Ok((
        StatusCode::CREATED,
        Json(CreateActivationResponse {
            activation_id: id,
            code,
            poll_token,
            access_token,
            expires_at: rfc3339(expires),
        }),
    ))
}

#[utoipa::path(post, path = "/api/v1/activations/lookup", request_body = LookupActivationRequest,
    responses((status = 200, body = ActivationPreview)), security(("bearerAuth" = [])), tag = "activation")]
pub async fn lookup_activation(
    State(state): State<SharedState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LookupActivationRequest>,
) -> ApiResult<Json<ActivationPreview>> {
    if !ACTIVATION_LOOKUPS.allow(addr.ip()) || state.blocker.is_blocked(addr.ip()) {
        return Err(AppError::too_many_requests());
    }
    owner_swarm(&state, &headers).await?;
    let Some(preview) =
        pending_activation(&state, &req.code, req.expected_fingerprint.as_deref()).await?
    else {
        state.blocker.record_failure(addr.ip());
        return Err(AppError::not_found(
            "activation code is invalid, expired, or already used",
        ));
    };
    state.blocker.record_success(addr.ip());
    Ok(Json(preview))
}

pub(super) async fn pending_activation(
    state: &SharedState,
    code: &str,
    expected_fingerprint: Option<&str>,
) -> ApiResult<Option<ActivationPreview>> {
    let row: Option<(String, String, String, i64, String)> = sqlx::query_as(
        "SELECT id, device_name, platform, expires_at, cert_fingerprint FROM device_activations \
         WHERE code_hash = $1 AND status = 'pending' AND expires_at >= $2
           AND ($3::text IS NULL OR (cert_fingerprint = $3 AND device_type = 'client'))",
    )
    .bind(token_hash(code.trim()))
    .bind(now())
    .bind(expected_fingerprint)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(
        |(activation_id, device_name, platform, expires_at, cert_fingerprint)| {
            ActivationPreview {
                activation_id,
                device_name,
                platform,
                expires_at: rfc3339(expires_at),
                cert_fingerprint,
            }
        },
    ))
}

#[utoipa::path(post, path = "/api/v1/activations/{activation_id}/approve",
    responses((status = 200, body = ActivationStatusResponse)), security(("bearerAuth" = [])), tag = "activation")]
pub async fn approve_activation(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(activation_id): Path<String>,
) -> ApiResult<Json<ActivationStatusResponse>> {
    let (swarm_id, swarm_name) = owner_swarm(&state, &headers).await?;
    let mut tx = state.db.begin().await?;
    let approved = approve_in_transaction(
        &state,
        &mut tx,
        &activation_id,
        swarm_id,
        swarm_name,
        false,
        headers.get("x-swarm-peer-fingerprint"),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(approved))
}

/// The one approval of a code the service gave out, for SWARM Server and for
/// the website. The caller has checked who owns `swarm_id`. With `website` a
/// code that is already approved is refused instead of answered again. `peer`
/// is the certificate of an already approved device speaking over its own
/// connection; the code must belong to that same device. The website never
/// speaks for a device and passes none.
pub(super) async fn approve_in_transaction(
    state: &SharedState,
    tx: &mut PgConnection,
    activation_id: &str,
    swarm_id: String,
    swarm_name: String,
    website: bool,
    peer: Option<&HeaderValue>,
) -> ApiResult<ActivationStatusResponse> {
    // Serialize the limit check across different codes for this server,
    // and the single-use check across different servers for this code.
    sqlx::query("SELECT swarm_id FROM managed_swarm_owners WHERE swarm_id = $1 FOR UPDATE")
        .bind(&swarm_id)
        .fetch_one(&mut *tx)
        .await?;
    let row: Option<ActivationApprovalRow> = sqlx::query_as(
        "SELECT device_name, device_type, machine_id, cert_fingerprint, platform, app_version, metadata_json, access_token_hash, requesting_device_id, \
         status, expires_at, approved_swarm_id, completed_device_id FROM device_activations WHERE id = $1 FOR UPDATE",
    ).bind(&activation_id).fetch_optional(&mut *tx).await?;
    let Some(ActivationApprovalRow {
        device_name: name,
        device_type,
        machine_id,
        cert_fingerprint,
        platform,
        app_version,
        metadata_json,
        access_token_hash: access_hash,
        requesting_device_id,
        status,
        expires_at: expires,
        approved_swarm_id: approved_swarm,
        completed_device_id: completed_device,
    }) = row
    else {
        return Err(AppError::not_found("activation not found"));
    };
    if let Some(expected) = peer {
        if expected.as_bytes() != cert_fingerprint.as_bytes() || device_type != "client" {
            return Err(AppError::forbidden(
                "activation does not belong to this peer",
            ));
        }
    }
    if status == "approved" {
        if website {
            return Err(AppError::not_found("This code has already been used."));
        }
        if approved_swarm.as_deref() != Some(&swarm_id) {
            return Err(AppError::forbidden(
                "activation was approved by another swarm",
            ));
        }
        return Ok(ActivationStatusResponse {
            status: ActivationStatus::Approved,
            device_id: completed_device,
            swarm: Some(SwarmSummary {
                id: swarm_id,
                name: swarm_name,
            }),
            expires_at: rfc3339(expires),
        });
    }
    if expires < now() {
        return Err(AppError::not_found("activation has expired"));
    }
    check_client_limit(state, &mut *tx, &swarm_id).await?;
    let device_id = if let Some(requesting_device_id) = requesting_device_id {
        // A demo record never joins another swarm. `create_activation`
        // refuses demo tokens; this keeps an approval from doing it anyway.
        let fingerprint: Option<String> = sqlx::query_scalar(
            "SELECT cert_fingerprint FROM devices WHERE id = $1 AND revoked_at IS NULL AND NOT is_demo
             AND (NOT $2 OR device_type = 'client') FOR UPDATE",
        )
        .bind(&requesting_device_id)
        .bind(peer.is_some())
        .fetch_optional(&mut *tx)
        .await?;
        if fingerprint.as_deref() != Some(cert_fingerprint.as_str()) {
            return Err(AppError::forbidden(
                "activation identity no longer matches the requesting device",
            ));
        }
        requesting_device_id
    } else {
        let user_id: String = sqlx::query_scalar("SELECT owner_user_id FROM swarms WHERE id = $1")
            .bind(&swarm_id)
            .fetch_one(&mut *tx)
            .await?;
        let metadata: BTreeMap<String, String> = serde_json::from_str(&metadata_json)
            .map_err(|_| AppError::internal("stored activation metadata is invalid"))?;
        let registration = DeviceRegistration {
            name,
            device_type: if device_type == "both" {
                DeviceType::Both
            } else {
                DeviceType::Client
            },
            machine_id,
            cert_fingerprint,
            platform,
            app_version,
            metadata,
        };
        if peer.is_some() {
            register_peer(&mut *tx, &user_id, registration, &access_hash).await?
        } else {
            detach_foreign_approvals(&mut *tx, &user_id, &registration.machine_id).await?;
            upsert_device(&mut *tx, &user_id, &registration, &access_hash).await?
        }
    };
    add_membership(&mut *tx, &swarm_id, &device_id).await?;
    let changed = sqlx::query(
        "UPDATE device_activations SET status = 'approved', approved_swarm_id = $1, completed_device_id = $2, approved_at = $3 \
         WHERE id = $4 AND status = 'pending'",
    ).bind(&swarm_id).bind(&device_id).bind(now()).bind(&activation_id).execute(&mut *tx).await?;
    if changed.rows_affected() != 1 {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "activation_used",
            "activation was already used",
        ));
    }
    sqlx::query(
        "UPDATE managed_swarm_owners SET lease_expires_at = $1, updated_at = $2 WHERE swarm_id = $3",
    )
    .bind(now() + state.config.managed_swarm_lease_secs)
    .bind(now())
    .bind(&swarm_id)
    .execute(&mut *tx)
    .await?;
    Ok(ActivationStatusResponse {
        status: ActivationStatus::Approved,
        device_id: Some(device_id),
        swarm: Some(SwarmSummary {
            id: swarm_id,
            name: swarm_name,
        }),
        expires_at: rfc3339(expires),
    })
}

/// Devices approved at home through the website count too; ones approved in
/// SWARM Server at home never did.
pub(super) async fn check_client_limit(
    state: &SharedState,
    tx: &mut PgConnection,
    swarm_id: &str,
) -> ApiResult<()> {
    let client_count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM swarm_devices sd JOIN devices d ON d.id = sd.device_id \
         WHERE sd.swarm_id = $1 AND NOT sd.is_demo AND d.device_type IN ('client','both') AND d.revoked_at IS NULL)
          + (SELECT COUNT(*) FROM website_approvals a JOIN media_servers m ON m.id = a.server_id
             WHERE m.swarm_id = $1 AND a.local_pairing AND a.removed_at IS NULL)",
    )
    .bind(swarm_id)
    .fetch_one(&mut *tx)
    .await?;
    if client_count >= state.config.managed_swarm_max_clients {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "client_limit",
            "this swarm has reached its client limit",
        ));
    }
    Ok(())
}

#[utoipa::path(get, path = "/api/v1/activations/{activation_id}",
    responses((status = 200, body = ActivationStatusResponse)), security(("bearerAuth" = [])), tag = "activation")]
pub async fn activation_status(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Path(activation_id): Path<String>,
) -> ApiResult<Json<ActivationStatusResponse>> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| AppError::unauthorized("poll token required"))?;
    let row: Option<ActivationStatusRow> = sqlx::query_as(
        "SELECT a.status, a.expires_at, a.completed_device_id, s.id AS swarm_id, s.name AS swarm_name FROM device_activations a \
         LEFT JOIN swarms s ON s.id = a.approved_swarm_id WHERE a.id = $1 AND a.poll_token_hash = $2",
    ).bind(&activation_id).bind(token_hash(token)).fetch_optional(&state.db).await?;
    let Some(ActivationStatusRow {
        status,
        expires_at: expires,
        completed_device_id: device_id,
        swarm_id,
        swarm_name,
    }) = row
    else {
        return Err(AppError::unauthorized("unknown activation or poll token"));
    };
    let (status, swarm) = if status == "approved" {
        (
            ActivationStatus::Approved,
            Some(SwarmSummary {
                id: swarm_id.unwrap_or_default(),
                name: swarm_name.unwrap_or_default(),
            }),
        )
    } else if expires < now() {
        (ActivationStatus::Expired, None)
    } else {
        (ActivationStatus::Pending, None)
    };
    Ok(Json(ActivationStatusResponse {
        status,
        device_id,
        swarm,
        expires_at: rfc3339(expires),
    }))
}

#[utoipa::path(post, path = "/api/v1/managed-swarms/account", request_body = swarm_core::rest::ClaimManagedSwarmAccountRequest,
    responses((status = 200, body = crate::routes::auth::StatusResponse)), security(("bearerAuth" = [])), tag = "managed swarms")]
pub async fn claim_account(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Json(req): Json<swarm_core::rest::ClaimManagedSwarmAccountRequest>,
) -> ApiResult<Json<crate::routes::auth::StatusResponse>> {
    let (swarm_id, _) = owner_swarm(&state, &headers).await?;
    let user = crate::routes::desktop::resolve_desktop_token(&state, &req.desktop_token).await?;
    // The synthetic owner stays the technical owner so lease expiry keeps
    // reclaiming storage; the account owner is who the swarm belongs to.
    sqlx::query("UPDATE swarms SET account_user_id = $1 WHERE id = $2")
        .bind(&user.user_id)
        .bind(&swarm_id)
        .execute(&state.db)
        .await?;
    Ok(Json(crate::routes::auth::StatusResponse {
        status: "ok".into(),
    }))
}

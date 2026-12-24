//! Administrator API behind the web UI's Admin page. Every route requires a
//! signed-in administrator; mutations also require CSRF.
//!
//! Media-server swarms are owned internally by a synthetic account (see
//! `managed.rs`). Those accounts never appear as users here: their swarms
//! and devices are attributed to the media server and, when one has signed
//! in, to the real account it belongs to (`swarms.account_user_id`).

use crate::accounts::is_bootstrap_admin;
use crate::authn::{require_admin, require_csrf, SessionUser};
use crate::db::{now, rfc3339};
use crate::error::{ApiResult, AppError};
use crate::routes::auth::StatusResponse;
use crate::routes::desktop::{list_for_user, DesktopSessionEntry};
use crate::routes::devices::{revoke_device, LanClientView};
use crate::routes::oauth::{redirect_uri, valid_provider, valid_tenant, PROVIDERS};
use crate::state::SharedState;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A reported LAN client row joined to its media server.
type LanRow = (String, String, String, String, i64, Option<i64>, i64);
/// A swarm member row with its device details.
type MemberRow = (String, String, String, String, String, i64, Option<i64>);

fn ok() -> Json<StatusResponse> {
    Json(StatusResponse {
        status: "ok".into(),
    })
}

fn ts(value: Option<i64>) -> Option<String> {
    value.map(rfc3339)
}

// ---------- overview ----------

#[derive(Serialize)]
pub struct DayCount {
    pub day: String,
    pub signups: i64,
    pub logins: i64,
}

#[derive(Serialize)]
pub struct Overview {
    pub users: i64,
    pub verified_users: i64,
    pub admins: i64,
    pub disabled_users: i64,
    pub new_users_7d: i64,
    pub active_users_7d: i64,
    /// Real devices only; demo TVs are counted in `demo_devices`.
    pub devices: i64,
    pub devices_online: i64,
    pub demo_devices: i64,
    pub demo_devices_online: i64,
    pub media_servers: i64,
    pub clients: i64,
    pub lan_clients: i64,
    pub swarms: i64,
    pub managed_swarms: i64,
    pub logins_24h: i64,
    pub failed_logins_24h: i64,
    pub signed_in_desktops: i64,
    pub daily: Vec<DayCount>,
}

async fn scalar(state: &SharedState, sql: &str, bind: Option<i64>) -> ApiResult<i64> {
    let mut query = sqlx::query_scalar::<_, i64>(sql);
    if let Some(value) = bind {
        query = query.bind(value);
    }
    Ok(query.fetch_one(&state.db).await?)
}

pub async fn overview(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<Overview>> {
    require_admin(&state, &jar).await?;
    let t = now();
    let day = 86_400;
    let active: Vec<(String, String, bool)> =
        sqlx::query_as("SELECT id, device_type, is_demo FROM devices WHERE revoked_at IS NULL")
            .fetch_all(&state.db)
            .await?;
    let (demo, active): (Vec<_>, Vec<_>) = active.into_iter().partition(|(_, _, is_demo)| *is_demo);
    let online = |rows: &[(String, String, bool)]| {
        rows.iter().filter(|(id, _, _)| state.hub.is_online(id)).count() as i64
    };
    let devices_online = online(&active);
    let demo_devices_online = online(&demo);
    let media_servers = active.iter().filter(|(_, t, _)| t != "client").count() as i64;

    let since = t - 13 * day;
    let start_day = since - since.rem_euclid(day);
    let signups: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT (created_at / 86400) * 86400 AS d, COUNT(*) FROM users \
         WHERE NOT is_managed AND created_at >= $1 GROUP BY d",
    )
    .bind(start_day)
    .fetch_all(&state.db)
    .await?;
    let logins: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT (at / 86400) * 86400 AS d, COUNT(*) FROM login_events \
         WHERE success AND at >= $1 GROUP BY d",
    )
    .bind(start_day)
    .fetch_all(&state.db)
    .await?;
    let signups: HashMap<i64, i64> = signups.into_iter().collect();
    let logins: HashMap<i64, i64> = logins.into_iter().collect();
    let daily = (0..14)
        .map(|i| {
            let d = start_day + i * day;
            DayCount {
                day: rfc3339(d)[..10].to_string(),
                signups: *signups.get(&d).unwrap_or(&0),
                logins: *logins.get(&d).unwrap_or(&0),
            }
        })
        .collect();

    Ok(Json(Overview {
        users: scalar(&state, "SELECT COUNT(*) FROM users WHERE NOT is_managed", None).await?,
        verified_users: scalar(
            &state,
            "SELECT COUNT(*) FROM users WHERE NOT is_managed AND email_verified_at IS NOT NULL",
            None,
        )
        .await?,
        admins: scalar(&state, "SELECT COUNT(*) FROM users WHERE is_admin", None).await?,
        disabled_users: scalar(
            &state,
            "SELECT COUNT(*) FROM users WHERE disabled_at IS NOT NULL",
            None,
        )
        .await?,
        new_users_7d: scalar(
            &state,
            "SELECT COUNT(*) FROM users WHERE NOT is_managed AND created_at >= $1",
            Some(t - 7 * day),
        )
        .await?,
        active_users_7d: scalar(
            &state,
            "SELECT COUNT(*) FROM users WHERE NOT is_managed AND last_login_at >= $1",
            Some(t - 7 * day),
        )
        .await?,
        devices: active.len() as i64,
        devices_online,
        demo_devices: demo.len() as i64,
        demo_devices_online,
        media_servers,
        clients: active.len() as i64 - media_servers,
        lan_clients: scalar(&state, "SELECT COUNT(*) FROM lan_clients", None).await?,
        swarms: scalar(&state, "SELECT COUNT(*) FROM swarms", None).await?,
        managed_swarms: scalar(&state, "SELECT COUNT(*) FROM managed_swarm_owners", None).await?,
        logins_24h: scalar(
            &state,
            "SELECT COUNT(*) FROM login_events WHERE success AND at >= $1",
            Some(t - day),
        )
        .await?,
        failed_logins_24h: scalar(
            &state,
            "SELECT COUNT(*) FROM login_events WHERE NOT success AND at >= $1",
            Some(t - day),
        )
        .await?,
        signed_in_desktops: scalar(&state, "SELECT COUNT(*) FROM desktop_sessions", None).await?,
        daily,
    }))
}

// ---------- users ----------

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    email: String,
    email_verified_at: Option<i64>,
    is_admin: bool,
    disabled_at: Option<i64>,
    created_at: i64,
    last_login_at: Option<i64>,
    login_count: i64,
    has_password: bool,
    swarm_count: i64,
    device_count: i64,
    desktop_count: i64,
    providers: Option<String>,
    passkey_count: i64,
    last_ip: Option<String>,
    failed_30d: i64,
}

#[derive(Serialize)]
pub struct AdminUser {
    pub id: String,
    pub email: String,
    pub email_verified: bool,
    pub is_admin: bool,
    /// Bootstrap administrators cannot be disabled, deleted, or demoted.
    pub protected: bool,
    pub disabled: bool,
    pub created_at: String,
    pub last_login_at: Option<String>,
    pub login_count: i64,
    pub has_password: bool,
    pub providers: Vec<String>,
    /// How many passkeys the account can sign in with.
    pub passkeys: i64,
    pub swarm_count: i64,
    pub device_count: i64,
    pub signed_in_desktops: i64,
    pub last_login_ip: Option<String>,
    pub failed_logins_30d: i64,
}

const USER_SELECT: &str = "SELECT u.id, u.email, u.email_verified_at, u.is_admin, u.disabled_at, u.created_at, \
    u.last_login_at, u.login_count, u.has_password, \
    (SELECT COUNT(*) FROM swarms s WHERE s.owner_user_id = u.id OR s.account_user_id = u.id) AS swarm_count, \
    (SELECT COUNT(*) FROM devices d WHERE d.revoked_at IS NULL AND (d.user_id = u.id OR d.id IN ( \
        SELECT sd.device_id FROM swarm_devices sd JOIN swarms s ON s.id = sd.swarm_id \
        WHERE s.account_user_id = u.id))) AS device_count, \
    (SELECT COUNT(*) FROM desktop_sessions ds WHERE ds.user_id = u.id) AS desktop_count, \
    (SELECT string_agg(oi.provider, ',' ORDER BY oi.provider) FROM oauth_identities oi WHERE oi.user_id = u.id) AS providers, \
    (SELECT COUNT(*) FROM passkeys pk WHERE pk.user_id = u.id) AS passkey_count, \
    (SELECT le.ip FROM login_events le WHERE le.user_id = u.id AND le.success ORDER BY le.at DESC LIMIT 1) AS last_ip, \
    (SELECT COUNT(*) FROM login_events le WHERE le.user_id = u.id AND NOT le.success AND le.at >= $1) AS failed_30d \
    FROM users u WHERE NOT u.is_managed";

fn to_admin_user(state: &SharedState, row: UserRow) -> AdminUser {
    AdminUser {
        protected: is_bootstrap_admin(&state.config, &row.email),
        id: row.id,
        email: row.email,
        email_verified: row.email_verified_at.is_some(),
        is_admin: row.is_admin,
        disabled: row.disabled_at.is_some(),
        created_at: rfc3339(row.created_at),
        last_login_at: ts(row.last_login_at),
        login_count: row.login_count,
        has_password: row.has_password,
        providers: row
            .providers
            .map(|p| p.split(',').map(str::to_string).collect())
            .unwrap_or_default(),
        passkeys: row.passkey_count,
        swarm_count: row.swarm_count,
        device_count: row.device_count,
        signed_in_desktops: row.desktop_count,
        last_login_ip: row.last_ip,
        failed_logins_30d: row.failed_30d,
    }
}

#[derive(Serialize)]
pub struct UsersResponse {
    pub users: Vec<AdminUser>,
}

pub async fn users(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<UsersResponse>> {
    require_admin(&state, &jar).await?;
    let rows: Vec<UserRow> = sqlx::query_as(&format!("{USER_SELECT} ORDER BY u.created_at DESC"))
        .bind(now() - 30 * 86_400)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(UsersResponse {
        users: rows.into_iter().map(|r| to_admin_user(&state, r)).collect(),
    }))
}

#[derive(Serialize)]
pub struct LoginEventView {
    pub at: String,
    pub email: Option<String>,
    pub method: String,
    pub success: bool,
    pub ip: String,
    pub user_agent: String,
}

#[derive(Serialize)]
pub struct UserDetail {
    pub user: AdminUser,
    pub swarms: Vec<AdminSwarm>,
    pub devices: Vec<AdminDevice>,
    pub desktops: Vec<DesktopSessionEntry>,
    pub logins: Vec<LoginEventView>,
}

pub async fn user_detail(
    State(state): State<SharedState>,
    jar: CookieJar,
    Path(user_id): Path<String>,
) -> ApiResult<Json<UserDetail>> {
    require_admin(&state, &jar).await?;
    let row: Option<UserRow> = sqlx::query_as(&format!("{USER_SELECT} AND u.id = $2"))
        .bind(now() - 30 * 86_400)
        .bind(&user_id)
        .fetch_optional(&state.db)
        .await?;
    let row = row.ok_or_else(|| AppError::not_found("no such user"))?;
    let events: Vec<(i64, String, bool, String, String)> = sqlx::query_as(
        "SELECT at, method, success, ip, user_agent FROM login_events WHERE user_id = $1 ORDER BY at DESC LIMIT 50",
    )
    .bind(&user_id)
    .fetch_all(&state.db)
    .await?;
    let swarms = load_swarms(&state, Some(&user_id)).await?;
    let devices = load_devices(&state, Some(&user_id)).await?;
    Ok(Json(UserDetail {
        user: to_admin_user(&state, row),
        swarms,
        devices,
        desktops: list_for_user(&state, &user_id).await?,
        logins: events
            .into_iter()
            .map(|(at, method, success, ip, user_agent)| LoginEventView {
                at: rfc3339(at),
                email: None,
                method,
                success,
                ip,
                user_agent,
            })
            .collect(),
    }))
}

/// Load a real (non-synthetic) target account and refuse actions that would
/// lock out the caller or a bootstrap administrator.
async fn guarded_target(
    state: &SharedState,
    actor: &SessionUser,
    user_id: &str,
) -> ApiResult<String> {
    let row: Option<(String, bool)> =
        sqlx::query_as("SELECT email, is_managed FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((email, false)) = row else {
        return Err(AppError::not_found("no such user"));
    };
    if user_id == actor.user_id {
        return Err(AppError::bad_request(
            "self_action",
            "you cannot do that to your own account",
        ));
    }
    if is_bootstrap_admin(&state.config, &email) {
        return Err(AppError::bad_request(
            "protected_account",
            "this administrator is protected by the service configuration",
        ));
    }
    Ok(email)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisableRequest {
    pub disabled: bool,
}

pub async fn set_disabled(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<String>,
    Json(req): Json<DisableRequest>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let actor = require_admin(&state, &jar).await?;
    guarded_target(&state, &actor, &user_id).await?;
    if req.disabled {
        sqlx::query("UPDATE users SET disabled_at = $1 WHERE id = $2 AND disabled_at IS NULL")
            .bind(now())
            .bind(&user_id)
            .execute(&state.db)
            .await?;
        sqlx::query("DELETE FROM sessions WHERE user_id = $1")
            .bind(&user_id)
            .execute(&state.db)
            .await?;
    } else {
        sqlx::query("UPDATE users SET disabled_at = NULL WHERE id = $1")
            .bind(&user_id)
            .execute(&state.db)
            .await?;
    }
    tracing::info!(admin = %actor.email, target = %user_id, disabled = req.disabled, "admin changed account status");
    Ok(ok())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminRoleRequest {
    pub admin: bool,
}

pub async fn set_admin(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<String>,
    Json(req): Json<AdminRoleRequest>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let actor = require_admin(&state, &jar).await?;
    guarded_target(&state, &actor, &user_id).await?;
    sqlx::query("UPDATE users SET is_admin = $1 WHERE id = $2")
        .bind(req.admin)
        .bind(&user_id)
        .execute(&state.db)
        .await?;
    tracing::info!(admin = %actor.email, target = %user_id, grant = req.admin, "admin changed administrator role");
    Ok(ok())
}

pub async fn delete_user(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(user_id): Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let actor = require_admin(&state, &jar).await?;
    let email = guarded_target(&state, &actor, &user_id).await?;
    let mut tx = state.db.begin().await?;
    // A TV that someone else's media server also approved stays approved there.
    super::devices::rehome_shared_devices(&mut tx, std::slice::from_ref(&user_id), None).await?;
    let device_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM devices WHERE user_id = $1")
        .bind(&user_id)
        .fetch_all(&mut *tx)
        .await?;
    // Cascades to sessions, swarms they own, their devices, provider links,
    // and signed-in desktops; media-server swarms attached to the account
    // keep running and simply lose their account owner.
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    for device_id in device_ids {
        state.hub.send_to(
            &device_id,
            swarm_core::signal::SignalMessage::Error {
                code: "revoked".into(),
                message: "device was revoked".into(),
            },
        );
    }
    tracing::info!(admin = %actor.email, target = %email, "admin deleted account");
    Ok(ok())
}

// ---------- devices ----------

#[derive(sqlx::FromRow)]
struct DeviceRow {
    id: String,
    name: String,
    device_type: String,
    platform: String,
    app_version: String,
    created_at: i64,
    last_seen_at: Option<i64>,
    revoked_at: Option<i64>,
    owner_email: Option<String>,
    owner_id: Option<String>,
    managed: bool,
    is_demo: bool,
    swarm_names: Option<String>,
    media_servers: Option<String>,
}

#[derive(Serialize)]
pub struct AdminDevice {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub platform: String,
    pub app_version: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub revoked: bool,
    pub online: bool,
    /// The account the device belongs to (for media-server swarms, the
    /// account the server signed in with), if known.
    pub owner_email: Option<String>,
    pub owner_id: Option<String>,
    /// Joined through a media server's own swarm rather than a join code.
    pub managed: bool,
    /// A TV that joined the public demo swarm; counted apart from real devices.
    pub demo: bool,
    pub swarms: Option<String>,
    /// For clients: the media servers it shares a swarm with.
    pub media_servers: Option<String>,
    /// For media servers: TVs paired directly on its local network.
    pub lan_clients: Vec<LanClientView>,
}

async fn load_devices(state: &SharedState, user_id: Option<&str>) -> ApiResult<Vec<AdminDevice>> {
    let filter = if user_id.is_some() {
        "WHERE d.revoked_at IS NULL AND (d.user_id = $1 OR d.id IN (SELECT sd.device_id FROM swarm_devices sd \
         JOIN swarms s ON s.id = sd.swarm_id WHERE s.account_user_id = $1))"
    } else {
        ""
    };
    let sql = format!(
        "SELECT d.id, d.name, d.device_type, d.platform, d.app_version, d.created_at, d.last_seen_at, d.revoked_at, \
         CASE WHEN u.is_managed THEN (SELECT au.email FROM swarms s JOIN users au ON au.id = s.account_user_id \
              WHERE s.owner_user_id = u.id LIMIT 1) ELSE u.email END AS owner_email, \
         CASE WHEN u.is_managed THEN (SELECT s.account_user_id FROM swarms s WHERE s.owner_user_id = u.id LIMIT 1) \
              ELSE u.id END AS owner_id, \
         u.is_managed AS managed, d.is_demo AS is_demo, \
         (SELECT string_agg(s.name, ', ' ORDER BY s.name) FROM swarm_devices sd JOIN swarms s ON s.id = sd.swarm_id \
              WHERE sd.device_id = d.id) AS swarm_names, \
         (SELECT string_agg(DISTINCT d2.name, ', ') FROM swarm_devices sd JOIN swarm_devices sd2 ON sd2.swarm_id = sd.swarm_id \
              JOIN devices d2 ON d2.id = sd2.device_id WHERE sd.device_id = d.id AND d2.id <> d.id \
              AND d2.device_type <> 'client' AND d2.revoked_at IS NULL) AS media_servers \
         FROM devices d JOIN users u ON u.id = d.user_id {filter} \
         ORDER BY d.revoked_at IS NOT NULL, COALESCE(d.last_seen_at, d.created_at) DESC"
    );
    let mut query = sqlx::query_as::<_, DeviceRow>(&sql);
    if let Some(user_id) = user_id {
        query = query.bind(user_id);
    }
    let rows = query.fetch_all(&state.db).await?;
    let lan_rows: Vec<LanRow> = sqlx::query_as(
        "SELECT server_device_id, name, transport, platform, paired_at, last_seen_at, reported_at FROM lan_clients \
         ORDER BY COALESCE(last_seen_at, paired_at) DESC",
    )
    .fetch_all(&state.db)
    .await?;
    let mut lan: HashMap<String, Vec<LanClientView>> = HashMap::new();
    for (server, name, transport, platform, paired_at, last_seen_at, reported_at) in lan_rows {
        lan.entry(server).or_default().push(LanClientView {
            name,
            transport,
            platform,
            paired_at: rfc3339(paired_at),
            last_seen_at: ts(last_seen_at),
            reported_at: rfc3339(reported_at),
        });
    }
    Ok(rows
        .into_iter()
        .map(|r| AdminDevice {
            online: r.revoked_at.is_none() && state.hub.is_online(&r.id),
            lan_clients: lan.remove(&r.id).unwrap_or_default(),
            id: r.id,
            name: r.name,
            device_type: r.device_type,
            platform: r.platform,
            app_version: r.app_version,
            created_at: rfc3339(r.created_at),
            last_seen_at: ts(r.last_seen_at),
            revoked: r.revoked_at.is_some(),
            owner_email: r.owner_email,
            owner_id: r.owner_id,
            managed: r.managed,
            demo: r.is_demo,
            swarms: r.swarm_names,
            media_servers: r.media_servers,
        })
        .collect())
}

#[derive(Serialize)]
pub struct DevicesResponse {
    pub devices: Vec<AdminDevice>,
}

pub async fn devices(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<DevicesResponse>> {
    require_admin(&state, &jar).await?;
    Ok(Json(DevicesResponse {
        devices: load_devices(&state, None).await?,
    }))
}

pub async fn revoke(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let actor = require_admin(&state, &jar).await?;
    revoke_device(&state, &device_id).await?;
    tracing::info!(admin = %actor.email, device = %device_id, "admin revoked device");
    Ok(ok())
}

// ---------- swarms ----------

#[derive(sqlx::FromRow)]
struct SwarmRow {
    id: String,
    name: String,
    created_at: i64,
    managed: bool,
    owner_email: Option<String>,
    owner_id: Option<String>,
    server_name: Option<String>,
    lease_expires_at: Option<i64>,
}

#[derive(Serialize)]
pub struct AdminSwarmMember {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub platform: String,
    pub online: bool,
    pub joined_at: String,
    pub last_seen_at: Option<String>,
}

#[derive(Serialize)]
pub struct AdminSwarm {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub managed: bool,
    /// The person who owns it: the creator for join-code swarms, or the
    /// account a media server signed in with for media-server swarms.
    pub owner_email: Option<String>,
    pub owner_id: Option<String>,
    /// For media-server swarms: the server that runs it.
    pub server_name: Option<String>,
    pub lease_expires_at: Option<String>,
    pub members: Vec<AdminSwarmMember>,
    pub online: i64,
    pub last_activity_at: Option<String>,
}

async fn load_swarms(state: &SharedState, user_id: Option<&str>) -> ApiResult<Vec<AdminSwarm>> {
    let filter = if user_id.is_some() {
        "WHERE s.owner_user_id = $1 OR s.account_user_id = $1"
    } else {
        ""
    };
    let sql = format!(
        "SELECT s.id, s.name, s.created_at, (m.swarm_id IS NOT NULL) AS managed, \
         CASE WHEN u.is_managed THEN au.email ELSE u.email END AS owner_email, \
         CASE WHEN u.is_managed THEN au.id ELSE u.id END AS owner_id, \
         od.name AS server_name, m.lease_expires_at \
         FROM swarms s JOIN users u ON u.id = s.owner_user_id \
         LEFT JOIN users au ON au.id = s.account_user_id \
         LEFT JOIN managed_swarm_owners m ON m.swarm_id = s.id \
         LEFT JOIN devices od ON od.id = m.owner_device_id {filter} \
         ORDER BY s.created_at DESC"
    );
    let mut query = sqlx::query_as::<_, SwarmRow>(&sql);
    if let Some(user_id) = user_id {
        query = query.bind(user_id);
    }
    let rows = query.fetch_all(&state.db).await?;
    let member_rows: Vec<MemberRow> = sqlx::query_as(
        "SELECT sd.swarm_id, d.id, d.name, d.device_type, d.platform, sd.joined_at, d.last_seen_at \
         FROM swarm_devices sd JOIN devices d ON d.id = sd.device_id WHERE d.revoked_at IS NULL \
         ORDER BY d.device_type DESC, d.name",
    )
    .fetch_all(&state.db)
    .await?;
    let mut members: HashMap<String, Vec<(AdminSwarmMember, Option<i64>)>> = HashMap::new();
    for (swarm_id, id, name, device_type, platform, joined_at, last_seen_at) in member_rows {
        members.entry(swarm_id).or_default().push((
            AdminSwarmMember {
                online: state.hub.is_online(&id),
                id,
                name,
                device_type,
                platform,
                joined_at: rfc3339(joined_at),
                last_seen_at: ts(last_seen_at),
            },
            last_seen_at,
        ));
    }
    Ok(rows
        .into_iter()
        .map(|r| {
            let list = members.remove(&r.id).unwrap_or_default();
            let last = list.iter().filter_map(|(_, seen)| *seen).max();
            let online = list.iter().filter(|(m, _)| m.online).count() as i64;
            AdminSwarm {
                id: r.id,
                name: r.name,
                created_at: rfc3339(r.created_at),
                managed: r.managed,
                owner_email: r.owner_email,
                owner_id: r.owner_id,
                server_name: r.server_name,
                lease_expires_at: ts(r.lease_expires_at),
                members: list.into_iter().map(|(m, _)| m).collect(),
                online,
                last_activity_at: ts(last),
            }
        })
        .collect())
}

#[derive(Serialize)]
pub struct SwarmsResponse {
    pub swarms: Vec<AdminSwarm>,
}

pub async fn swarms(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<SwarmsResponse>> {
    require_admin(&state, &jar).await?;
    Ok(Json(SwarmsResponse {
        swarms: load_swarms(&state, None).await?,
    }))
}

// ---------- login history ----------

#[derive(Deserialize)]
pub struct LoginsQuery {
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Serialize)]
pub struct LoginsResponse {
    pub logins: Vec<LoginEventView>,
}

pub async fn logins(
    State(state): State<SharedState>,
    jar: CookieJar,
    Query(query): Query<LoginsQuery>,
) -> ApiResult<Json<LoginsResponse>> {
    require_admin(&state, &jar).await?;
    let limit = query.limit.unwrap_or(200).clamp(1, 1000);
    let rows: Vec<(i64, String, String, bool, String, String)> = sqlx::query_as(
        "SELECT le.at, u.email, le.method, le.success, le.ip, le.user_agent FROM login_events le \
         JOIN users u ON u.id = le.user_id ORDER BY le.at DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(LoginsResponse {
        logins: rows
            .into_iter()
            .map(|(at, email, method, success, ip, user_agent)| LoginEventView {
                at: rfc3339(at),
                email: Some(email),
                method,
                success,
                ip,
                user_agent,
            })
            .collect(),
    }))
}

// ---------- sign-in providers ----------

#[derive(Serialize)]
pub struct ProviderSettings {
    pub provider: String,
    pub enabled: bool,
    pub client_id: String,
    pub secret_set: bool,
    pub tenant: String,
    /// Register this exact URL with the provider.
    pub redirect_uri: String,
}

#[derive(Serialize)]
pub struct ProviderSettingsResponse {
    /// False when the service has no encryption key; secrets cannot be
    /// saved and provider sign-in stays off until one is configured.
    pub encryption_available: bool,
    pub providers: Vec<ProviderSettings>,
}

pub async fn sso_settings(
    State(state): State<SharedState>,
    jar: CookieJar,
) -> ApiResult<Json<ProviderSettingsResponse>> {
    require_admin(&state, &jar).await?;
    let rows: Vec<(String, bool, String, Option<String>, String)> = sqlx::query_as(
        "SELECT provider, enabled, client_id, client_secret_enc, tenant FROM oauth_providers",
    )
    .fetch_all(&state.db)
    .await?;
    let providers = PROVIDERS
        .iter()
        .map(|p| {
            let row = rows.iter().find(|r| r.0 == *p);
            ProviderSettings {
                provider: p.to_string(),
                enabled: row.map(|r| r.1).unwrap_or(false),
                client_id: row.map(|r| r.2.clone()).unwrap_or_default(),
                secret_set: row.map(|r| r.3.is_some()).unwrap_or(false),
                tenant: row.map(|r| r.4.clone()).unwrap_or_else(|| "common".into()),
                redirect_uri: redirect_uri(&state, p),
            }
        })
        .collect();
    Ok(Json(ProviderSettingsResponse {
        encryption_available: state.config.secret_key.is_some(),
        providers,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderUpdate {
    pub enabled: bool,
    pub client_id: String,
    /// Omit or leave empty to keep the saved secret.
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub tenant: Option<String>,
}

pub async fn update_sso(
    State(state): State<SharedState>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(provider): Path<String>,
    Json(req): Json<ProviderUpdate>,
) -> ApiResult<Json<StatusResponse>> {
    require_csrf(&jar, &headers)?;
    let actor = require_admin(&state, &jar).await?;
    if !valid_provider(&provider) {
        return Err(AppError::not_found("unknown sign-in provider"));
    }
    let client_id = req.client_id.trim().to_string();
    if client_id.len() > 256 {
        return Err(AppError::bad_request("invalid_client_id", "client ID is too long"));
    }
    let tenant = req
        .tenant
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "common".into());
    if !valid_tenant(&tenant) {
        return Err(AppError::bad_request("invalid_tenant", "tenant must be a Microsoft tenant ID or domain"));
    }
    let new_secret = req
        .client_secret
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let sealed = match (&new_secret, state.config.secret_key) {
        (Some(_), None) => {
            return Err(AppError::bad_request(
                "encryption_unavailable",
                "the service has no SWARM_SECRET_KEY, so secrets cannot be saved",
            ))
        }
        (Some(secret), Some(key)) if secret.len() <= 1024 => Some(crate::crypto::encrypt(&key, secret)),
        (Some(_), Some(_)) => {
            return Err(AppError::bad_request("invalid_secret", "client secret is too long"))
        }
        (None, _) => None,
    };
    let existing_secret: Option<Option<String>> =
        sqlx::query_scalar("SELECT client_secret_enc FROM oauth_providers WHERE provider = $1")
            .bind(&provider)
            .fetch_optional(&state.db)
            .await?;
    let secret = sealed.or(existing_secret.flatten());
    if req.enabled && (client_id.is_empty() || secret.is_none()) {
        return Err(AppError::bad_request(
            "incomplete_provider",
            "enter a client ID and secret before enabling this provider",
        ));
    }
    sqlx::query(
        "INSERT INTO oauth_providers (provider, enabled, client_id, client_secret_enc, tenant, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (provider) DO UPDATE SET enabled = excluded.enabled, \
         client_id = excluded.client_id, client_secret_enc = excluded.client_secret_enc, \
         tenant = excluded.tenant, updated_at = excluded.updated_at",
    )
    .bind(&provider)
    .bind(req.enabled)
    .bind(&client_id)
    .bind(&secret)
    .bind(&tenant)
    .bind(now())
    .execute(&state.db)
    .await?;
    tracing::info!(admin = %actor.email, %provider, enabled = req.enabled, "admin updated sign-in provider");
    Ok(ok())
}

//! Website pairing. A lookup only creates a session-bound confirmation;
//! the browser never chooses the activation, its kind or an owner device.

use super::*;
use crate::authn::{SessionUser, SESSION_COOKIE};
use crate::db::rfc3339;
use crate::routes::managed;
use sqlx::PgConnection;
use swarm_core::rest::LookupActivationRequest;
use swarm_core::signal::{WebsiteOperation, WebsiteResult};
use tokio::task::JoinSet;

/// Marks a device in the customer's list that a home server approved itself.
pub(super) const LOCAL_PREFIX: &str = "local-";
/// What a home server's devices other than Roku report as their platform.
const SWARM_APP: &str = "SWARM app";
/// `device_id` of an approval the home server has not confirmed yet.
const PENDING: &str = "";

/// How long after proving who they are a person can add a device.
const PROOF_TTL: i64 = 600;
const PREVIEW_TTL: i64 = 120;
const GUESS_WINDOW: i64 = 60;
const MAX_GUESSES: i64 = 10;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Setting {
    website_approval: bool,
}

/// Only the server itself changes this, with its own credential. An account
/// session has no route that does.
pub(super) async fn set_setting(
    State(state): State<PlatformState>,
    headers: HeaderMap,
    Json(request): Json<Setting>,
) -> ApiResult<Json<Setting>> {
    let updated =
        sqlx::query("UPDATE media_servers SET website_approval = $1 WHERE credential_hash = $2")
            .bind(request.website_approval)
            .bind(bearer_hash(&headers)?)
            .execute(&state.app.db)
            .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::unauthorized("server credential is inactive"));
    }
    Ok(Json(request))
}

fn disabled() -> AppError {
    AppError::new(
        StatusCode::FORBIDDEN,
        "website_approval_off",
        "Approving from the website is turned off for this server. Approve the device in SWARM Server, under My Devices.",
    )
}

fn invalid() -> AppError {
    AppError::not_found(
        "That code is wrong, expired or already used. Check the code on your device.",
    )
}

// Only a successful sign-in inserts a session. Its creation time is immutable,
// unlike last_seen_at and expires_at. Check it again inside the approval transaction.
async fn proof(tx: &mut PgConnection, jar: &CookieJar, user: &SessionUser) -> ApiResult<String> {
    let hash = token_hash(
        jar.get(SESSION_COOKIE)
            .ok_or_else(|| AppError::unauthorized("Sign in again."))?
            .value(),
    );
    let (confirmed, created): (bool, i64) = sqlx::query_as(
        "SELECT u.email_verified_at IS NOT NULL, s.created_at FROM users u
         JOIN sessions s ON s.user_id = u.id WHERE u.id = $1 AND s.token_hash = $2
         AND u.disabled_at IS NULL AND s.expires_at >= $3 FOR UPDATE OF u, s",
    )
    .bind(&user.user_id)
    .bind(&hash)
    .bind(now())
    .fetch_optional(tx)
    .await?
    .ok_or_else(|| AppError::unauthorized("Sign in again."))?;
    if !confirmed {
        return Err(AppError::forbidden(
            "Confirm your email address before adding a device.",
        ));
    }
    if !(0..=PROOF_TTL).contains(&(now() - created)) {
        return Err(AppError::new(
            StatusCode::FORBIDDEN,
            "reauthenticate",
            "Confirm it's you to add a device.",
        ));
    }
    Ok(hash)
}

// Every lookup spends one, found or not, so a success never buys more guesses.
async fn count_guess(pool: &PgPool, user: &str) -> ApiResult<()> {
    let ts = now();
    let result = sqlx::query(
        "INSERT INTO website_pairing_guesses (user_id, window_start, attempts) VALUES ($1,$2,1)
         ON CONFLICT (user_id) DO UPDATE SET
         attempts = CASE WHEN website_pairing_guesses.window_start <= $2 - $3 THEN 1 ELSE website_pairing_guesses.attempts + 1 END,
         window_start = CASE WHEN website_pairing_guesses.window_start <= $2 - $3 THEN $2 ELSE website_pairing_guesses.window_start END
         WHERE website_pairing_guesses.window_start <= $2 - $3 OR website_pairing_guesses.attempts < $4")
        .bind(user).bind(ts).bind(GUESS_WINDOW).bind(MAX_GUESSES).execute(pool).await?;
    if result.rows_affected() == 0 {
        return Err(AppError::too_many_requests());
    }
    Ok(())
}

#[derive(Clone, sqlx::FromRow)]
struct Target {
    id: String,
    name: String,
    swarm_id: String,
    owner_device_id: String,
    website_approval: bool,
    heartbeat_at: Option<i64>,
}

const TARGETS: &str =
    "SELECT m.id, m.name, m.swarm_id, o.owner_device_id, m.website_approval, m.heartbeat_at
    FROM media_servers m JOIN managed_swarm_owners o ON o.swarm_id = m.swarm_id
    JOIN devices d ON d.id = o.owner_device_id
    WHERE m.owner_user_id = $1 AND d.revoked_at IS NULL AND NOT d.is_demo";

async fn target(tx: &mut PgConnection, user: &str, id: &str) -> ApiResult<Target> {
    sqlx::query_as(&format!("{TARGETS} AND m.id = $2 FOR UPDATE OF m, o"))
        .bind(user)
        .bind(id)
        .fetch_optional(tx)
        .await?
        .ok_or_else(|| AppError::not_found("Server not found."))
}

impl Target {
    fn online(&self, state: &SharedState) -> bool {
        self.heartbeat_at
            .is_some_and(|ts| ts >= now() - ONLINE_WINDOW)
            && state.hub.is_online(&self.owner_device_id)
    }

    async fn ask(&self, state: &SharedState, operation: WebsiteOperation) -> Option<WebsiteResult> {
        if !self.online(state) {
            return None;
        }
        state
            .hub
            .ask(&self.owner_device_id, &self.id, operation)
            .await
    }
}

#[derive(Serialize)]
pub(super) struct Preview {
    confirmation: String,
    device_name: String,
    platform: String,
    server_id: Option<String>,
}

struct Match {
    activation_id: String,
    name: String,
    platform: String,
    server_id: Option<String>,
}

async fn find_home(state: &SharedState, servers: Vec<Target>, code: &str) -> ApiResult<Match> {
    let mut pending = JoinSet::new();
    let mut unavailable = Vec::new();
    for server in servers {
        let reason = if !server.website_approval {
            Some("has website approval turned off. Enter the code in SWARM Server, under My Devices.")
        } else if !server.online(state) {
            Some("is offline. Start SWARM Server on that computer and try again.")
        } else if !state
            .hub
            .supports_website(&server.owner_device_id, &server.id)
        {
            Some("can't be asked yet. Update SWARM Server there, or enter the code in it under My Devices.")
        } else {
            None
        };
        if let Some(reason) = reason {
            unavailable.push(format!("{} {reason}", server.name));
            continue;
        }
        let state = state.clone();
        let operation = WebsiteOperation::Lookup { code: code.into() };
        pending.spawn(async move {
            let result = server.ask(&state, operation).await;
            (server, result)
        });
    }
    let mut found = None;
    while let Some(result) = pending.join_next().await {
        let (server, answer) =
            result.map_err(|_| AppError::internal("Could not check a server."))?;
        match answer {
            Some(WebsiteResult::Found { activation_id, name, roku })
                if valid_hex(&activation_id, 32) && !name.is_empty() && name.len() <= 80 => {
                if found.is_some() {
                    return Err(AppError::bad_request("ambiguous_code", "More than one server has this code. Use My Devices on the server that gave it to you."));
                }
                found = Some(Match {
                    activation_id, name, server_id: Some(server.id),
                    platform: if roku { "roku" } else { SWARM_APP }.into(),
                });
            }
            Some(WebsiteResult::Missing) => (),
            Some(WebsiteResult::Disabled) => unavailable.push(format!("{} has website approval turned off. Enter the code in SWARM Server, under My Devices.", server.name)),
            _ => unavailable.push(format!("{} didn't answer. Check its connection and try again, or enter the code in SWARM Server, under My Devices.", server.name)),
        }
    }
    found.ok_or_else(|| {
        let mut error = invalid();
        if !unavailable.is_empty() {
            error.message.push(' ');
            error.message.push_str(&unavailable.join(" "));
        }
        error
    })
}

pub(super) async fn lookup(
    State(state): State<PlatformState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<LookupActivationRequest>,
) -> ApiResult<Json<Preview>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    let ip = addr.ip();
    if state.app.blocker.is_blocked(ip) || !state.lookup_limit.allow(ip) {
        return Err(AppError::too_many_requests());
    }
    let mut tx = state.app.db.begin().await?;
    let session = proof(&mut tx, &jar, &user).await?;
    let servers: Vec<Target> = sqlx::query_as(TARGETS)
        .bind(&user.user_id)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    if servers.is_empty() {
        return Err(AppError::bad_request(
            "no_server",
            "Link a server first. In SWARM Server, open My Devices and choose Link this server.",
        ));
    }
    count_guess(&state.app.db, &user.user_id).await?;
    let code = request.code.trim();
    if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_digit()) {
        state.app.blocker.record_failure(ip);
        return Err(invalid());
    }
    let matched = if let Some(preview) = managed::pending_activation(&state.app, code, None).await?
    {
        if servers.iter().all(|s| !s.website_approval) {
            return Err(disabled());
        }
        Match {
            activation_id: preview.activation_id,
            name: preview.device_name,
            platform: preview.platform,
            server_id: None,
        }
    } else {
        find_home(&state.app, servers, code)
            .await
            .inspect_err(|_| {
                state.app.blocker.record_failure(ip);
            })?
    };
    let confirmation = generate_token();
    sqlx::query("DELETE FROM website_pairing_previews WHERE expires_at < $1")
        .bind(now())
        .execute(&state.app.db)
        .await?;
    sqlx::query(
        "INSERT INTO website_pairing_previews
        (id_hash, session_hash, activation_id, server_id, device_name, platform, expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(token_hash(&confirmation))
    .bind(session)
    .bind(matched.activation_id)
    .bind(&matched.server_id)
    .bind(&matched.name)
    .bind(&matched.platform)
    .bind(now() + PREVIEW_TTL)
    .execute(&state.app.db)
    .await?;
    Ok(Json(Preview {
        confirmation,
        device_name: matched.name,
        platform: matched.platform,
        server_id: matched.server_id,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    confirmation: String,
    server_id: String,
}

#[derive(Serialize)]
pub(super) struct Added {
    device_id: String,
}

pub(super) async fn approve(
    State(state): State<PlatformState>,
    jar: CookieJar,
    headers: HeaderMap,
    Json(request): Json<Approval>,
) -> ApiResult<Json<Added>> {
    require_csrf(&jar, &headers)?;
    let user = require_session(&state.app, &jar).await?;
    // Runs to the end even if the browser goes away, so a device that a home
    // server let in is always recorded and reported.
    tokio::spawn(finish_approval(state.app, jar, user, request))
        .await
        .map_err(|_| AppError::internal("Could not approve the device."))?
}

async fn finish_approval(
    state: SharedState,
    jar: CookieJar,
    user: SessionUser,
    request: Approval,
) -> ApiResult<Json<Added>> {
    let mut tx = state.db.begin().await?;
    let session = proof(&mut tx, &jar, &user).await?;
    let server = target(&mut tx, &user.user_id, &request.server_id).await?;
    if !server.website_approval {
        return Err(disabled());
    }
    let (activation, name, platform, local): (String, String, String, bool) = sqlx::query_as(
        "DELETE FROM website_pairing_previews WHERE id_hash = $1 AND session_hash = $2
         AND (server_id IS NULL OR server_id = $3) AND expires_at >= $4
         RETURNING activation_id, device_name, platform, server_id IS NOT NULL",
    )
    .bind(token_hash(&request.confirmation))
    .bind(session)
    .bind(&server.id)
    .bind(now())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    let device_id = if local {
        managed::check_client_limit(&state, &mut tx, &server.swarm_id).await?;
        // Takes its place in the device limit until the server has answered.
        PENDING.to_string()
    } else {
        let approved = managed::approve_in_transaction(
            &state,
            &mut tx,
            &activation,
            server.swarm_id.clone(),
            server.name.clone(),
            true,
            None,
        )
        .await?;
        approved.device_id.ok_or_else(invalid)?
    };
    let (record, ts) = (new_id(), now());
    sqlx::query(
        "INSERT INTO website_approvals
         (id, server_id, approved_by, approved_at, device_id, local_pairing, device_name, platform)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&record)
    .bind(&server.id)
    .bind(&user.user_id)
    .bind(ts)
    .bind(&device_id)
    .bind(local)
    .bind(&name)
    .bind(platform)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let device_id = if local {
        // No database connection is held while the home server answers.
        match approve_at_home(&state, &server, &record, activation).await {
            Ok(key) => format!("{LOCAL_PREFIX}{key}"),
            Err(error) => {
                sqlx::query("DELETE FROM website_approvals WHERE id = $1")
                    .bind(&record)
                    .execute(&state.db)
                    .await?;
                return Err(error);
            }
        }
    } else {
        // The server learns of the device now instead of at its next sync.
        let (state, server) = (state.clone(), server.clone());
        tokio::spawn(async move { server.ask(&state, WebsiteOperation::Sync).await });
        device_id
    };
    let url = format!(
        "{}/#/account",
        state.config.public_url.trim_end_matches('/')
    );
    tokio::spawn(async move {
        state
            .mailer
            .device_added(&user.email, &name, &server.name, &rfc3339(ts), &url)
            .await;
    });
    Ok(Json(Added { device_id }))
}

/// Has the server that gave out the code approve it, and records the key it
/// knows the device by.
async fn approve_at_home(
    state: &SharedState,
    server: &Target,
    record: &str,
    activation_id: String,
) -> ApiResult<String> {
    let key = match server.ask(state, WebsiteOperation::Approve { activation_id }).await {
        Some(WebsiteResult::Approved { device }) if valid_hex(&device, 32) => device,
        Some(WebsiteResult::Disabled) => return Err(disabled()),
        Some(WebsiteResult::Missing) => return Err(invalid()),
        _ => {
            return Err(AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                format!(
                    "{} didn't confirm the approval. Look in My Devices in SWARM Server to see whether the device was added.",
                    server.name
                ),
            ))
        }
    };
    // A device that is approved again keeps one entry in the list.
    sqlx::query(
        "UPDATE website_approvals SET removed_at = $1 WHERE server_id = $2 AND device_id = $3
         AND local_pairing AND removed_at IS NULL",
    )
    .bind(now())
    .bind(&server.id)
    .bind(&key)
    .execute(&state.db)
    .await?;
    sqlx::query("UPDATE website_approvals SET device_id = $1 WHERE id = $2")
        .bind(&key)
        .bind(record)
        .execute(&state.db)
        .await?;
    Ok(key)
}

/// Takes a device that a home server approved through the website off that
/// server. Turning off new approvals never prevents this.
pub(super) async fn remove_local(
    state: &PlatformState,
    user: &str,
    id: &str,
    device: &str,
) -> ApiResult<StatusCode> {
    let mut tx = state.app.db.begin().await?;
    let server = target(&mut tx, user, id).await?;
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM website_approvals WHERE server_id = $1 AND device_id = $2
         AND local_pairing AND removed_at IS NULL)",
    )
    .bind(id)
    .bind(device)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if !known || device == PENDING {
        return Err(AppError::not_found("Device not found."));
    }
    let operation = WebsiteOperation::Remove {
        device: device.into(),
    };
    if server.ask(&state.app, operation).await != Some(WebsiteResult::Done) {
        return Err(AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            format!(
                "{} didn't answer, so the device was not removed. Start SWARM Server there and try again, or remove it in My Devices.",
                server.name
            ),
        ));
    }
    sqlx::query(
        "UPDATE website_approvals SET removed_at = $1 WHERE server_id = $2 AND device_id = $3
         AND local_pairing AND removed_at IS NULL",
    )
    .bind(now())
    .bind(id)
    .bind(device)
    .execute(&state.app.db)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A server just listed every device paired with it directly. Forget the ones
/// its owner has removed there. A report that left the server before a recent
/// approval must not hide it, hence the minute's grace.
pub(in crate::routes) async fn forget_removed(
    tx: &mut PgConnection,
    owner_device: &str,
    present: &[String],
    ts: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE website_approvals SET removed_at = $1
         WHERE local_pairing AND removed_at IS NULL AND approved_at < $1 - 60
         AND device_id <> ALL($2) AND server_id IN (
           SELECT m.id FROM media_servers m JOIN managed_swarm_owners o ON o.swarm_id = m.swarm_id
           WHERE o.owner_device_id = $3)",
    )
    .bind(ts)
    .bind(present)
    .bind(owner_device)
    .execute(tx)
    .await?;
    Ok(())
}

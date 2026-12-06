//! Background account registration, heartbeats and optional operational
//! metrics. This module is independent of playback authorization.

use crate::ServerCore;
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

pub(crate) const LINK_FILE: &str = "platform-link";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);
const ANALYTICS_LEASE: Duration = Duration::from_secs(150);

#[derive(Deserialize, Serialize)]
struct Link {
    origin: String,
    swarm_id: String,
    active: Option<String>,
    pending: Option<String>,
}

#[derive(Deserialize)]
struct Enrollment {
    token: String,
}

#[derive(Deserialize)]
struct Heartbeat {
    server_id: String,
    analytics: bool,
}

#[derive(Serialize)]
struct Event {
    id: String,
    ended_at: u64,
    duration_seconds: u64,
    transport: &'static str,
}

pub(crate) struct Platform {
    http: Client,
    op: Mutex<()>,
    registered: AtomicBool,
    analytics: Arc<AtomicBool>,
}

fn read(path: &Path) -> std::io::Result<Option<Link>> {
    match std::fs::read(path) {
        Ok(contents) => Ok(Some(serde_json::from_slice(&contents)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, link: &Link) -> std::io::Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().expect("platform link has parent"))?;
    file.write_all(&serde_json::to_vec(link)?)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn origin(url: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    let https = url.scheme() == "https";
    let local_http = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    if !(https || local_http)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return None;
    }
    Some(url)
}

impl Platform {
    pub(crate) fn new() -> Self {
        Self {
            http: Client::builder()
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("platform client configuration"),
            op: Mutex::new(()),
            registered: AtomicBool::new(false),
            analytics: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn registered(&self) -> bool {
        self.registered.load(Ordering::Relaxed)
    }

    pub(crate) fn start(core: &Arc<ServerCore>) {
        let (send, mut events) = mpsc::channel(128);
        let analytics = core.platform.analytics.clone();
        core.service
            .observe_quic_connections(Arc::new(move |duration| {
                if analytics.load(Ordering::Relaxed) {
                    let _ = send.try_send(Event {
                        id: hex::encode(rand::random::<[u8; 16]>()),
                        ended_at: crate::unix_now(),
                        duration_seconds: duration.as_secs().min(86400),
                        transport: "quic",
                    });
                }
            }));
        let weak = Arc::downgrade(core);
        tokio::spawn(async move {
            let mut last_heartbeat = None;
            let mut last_consent = None;
            let mut last_server = None;
            let mut pending = Vec::with_capacity(32);
            let mut retries = 0;
            let mut retry_at = Instant::now();
            loop {
                let Some(core) = weak.upgrade() else { return };
                let platform = &core.platform;
                if last_heartbeat.is_none_or(|last: Instant| last.elapsed() >= HEARTBEAT_INTERVAL) {
                    last_heartbeat = Some(Instant::now());
                    let share_count =
                        last_consent.is_some_and(|at: Instant| at.elapsed() < ANALYTICS_LEASE);
                    if let Some(heartbeat) = platform.refresh(&core, share_count).await {
                        let current =
                            heartbeat.map(|heartbeat| (heartbeat.server_id, heartbeat.analytics));
                        if last_server.as_ref() != current.as_ref().map(|(id, _)| id) {
                            platform.analytics.store(false, Ordering::Relaxed);
                            pending.clear();
                            while events.try_recv().is_ok() {}
                            retries = 0;
                            retry_at = Instant::now();
                        }
                        last_consent = current
                            .as_ref()
                            .is_some_and(|(_, enabled)| *enabled)
                            .then(Instant::now);
                        last_server = current.map(|(id, _)| id);
                    }
                }
                let enabled = last_consent.is_some_and(|at| at.elapsed() < ANALYTICS_LEASE);
                platform.analytics.store(enabled, Ordering::Relaxed);
                if !enabled {
                    pending.clear();
                    while events.try_recv().is_ok() {}
                    retries = 0;
                } else if Instant::now() >= retry_at {
                    while pending.len() < 32 {
                        let Ok(event) = events.try_recv() else { break };
                        pending.push(event);
                    }
                    if !pending.is_empty() {
                        if platform.flush(&core, &pending).await || retries == 4 {
                            pending.clear();
                            retries = 0;
                        } else {
                            retries += 1;
                            retry_at = Instant::now() + Duration::from_secs(5 << retries);
                        }
                    }
                }
                drop(core);
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    async fn server_origin(core: &ServerCore) -> Option<(Url, String)> {
        let identity = core
            .state_db
            .load_managed_swarm_identity()
            .await
            .ok()
            .flatten()?;
        let url = core
            .configured_managed_url
            .as_deref()
            .unwrap_or(&identity.base_url);
        Some((origin(url)?, identity.swarm_id))
    }

    pub(crate) async fn enrollment_url(&self, core: &ServerCore) -> Result<String, &'static str> {
        let _guard = self.op.lock().await;
        let (mut url, swarm_id) = Self::server_origin(core)
            .await
            .ok_or("Swarm remote access must be ready before linking an account.")?;
        let claim = core
            .managed_claim_store()
            .ok()
            .and_then(|store| store.load().ok().flatten())
            .ok_or("Swarm remote access has no server credential.")?;
        let path = core.data_dir.join(LINK_FILE);
        let mut link = read(&path)
            .map_err(|_| "Unable to read account registration.")?
            .filter(|link| link.origin == url.as_str() && link.swarm_id == swarm_id)
            .unwrap_or_else(|| Link {
                origin: url.to_string(),
                swarm_id,
                active: None,
                pending: None,
            });
        // Persist before requesting an enrollment so a completed browser
        // action always has a corresponding credential after a restart.
        let pending = link
            .pending
            .get_or_insert_with(swarm_stun_client::random_token)
            .clone();
        write(&path, &link).map_err(|_| "Unable to save account registration.")?;
        let response = self
            .http
            .post(url.join("/api/platform/v1/enrollments").unwrap())
            .json(&serde_json::json!({
                "swarm_id": link.swarm_id, "claim_token": claim,
                "credential_hash": hex::encode(Sha256::digest(pending)),
            }))
            .send()
            .await
            .map_err(|_| "The account service is unavailable.")?
            .error_for_status()
            .map_err(|_| "The account service could not start registration.")?
            .json::<Enrollment>()
            .await
            .map_err(|_| "The account service returned an invalid response.")?;
        if response.token.len() != 64
            || !response.token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("The account service returned an invalid registration link.");
        }
        url.set_fragment(Some(&format!("enroll={}", response.token)));
        Ok(url.into())
    }

    async fn refresh(&self, core: &ServerCore, share_count: bool) -> Option<Option<Heartbeat>> {
        let _guard = self.op.lock().await;
        let path = core.data_dir.join(LINK_FILE);
        let Some((url, swarm_id)) = Self::server_origin(core).await else {
            self.registered.store(false, Ordering::Relaxed);
            return Some(None);
        };
        let mut link = match read(&path)
            .ok()
            .flatten()
            .filter(|link| link.origin == url.as_str() && link.swarm_id == swarm_id)
        {
            Some(link) => link,
            None => {
                self.registered.store(false, Ordering::Relaxed);
                return Some(None);
            }
        };
        for (pending, token) in [(true, link.pending.clone()), (false, link.active.clone())] {
            let Some(token) = token else { continue };
            let mut request = self
                .http
                .post(url.join("/api/platform/v1/heartbeat").unwrap())
                .bearer_auth(&token)
                .json(
                    &serde_json::json!({ "app_version": env!("CARGO_PKG_VERSION")
                    .split(['-', '+']).next().unwrap_or("0.0.0") }),
                );
            if !pending && share_count {
                request = request.header(
                    "x-swarm-quic-connections",
                    core.service.active_quic_connections().min(u16::MAX.into()),
                );
            }
            let response = request.send().await.ok()?;
            if response.status() == StatusCode::UNAUTHORIZED {
                continue;
            }
            let heartbeat: Heartbeat = response.error_for_status().ok()?.json().await.ok()?;
            if pending {
                link.active = Some(token);
                link.pending = None;
                if write(&path, &link).is_err() {
                    tracing::warn!("could not finalize platform credential rotation");
                }
            }
            self.registered.store(true, Ordering::Relaxed);
            return Some(Some(heartbeat));
        }
        self.registered.store(false, Ordering::Relaxed);
        Some(None)
    }

    async fn flush(&self, core: &ServerCore, events: &[Event]) -> bool {
        let (Some(link), Some((url, swarm_id))) = (
            read(&core.data_dir.join(LINK_FILE)).ok().flatten(),
            Self::server_origin(core).await,
        ) else {
            return true;
        };
        if link.origin != url.as_str() || link.swarm_id != swarm_id {
            return true;
        }
        let Some(token) = link.active else {
            return true;
        };
        let response = self
            .http
            .post(url.join("/api/platform/v1/telemetry").unwrap())
            .bearer_auth(token)
            .json(&serde_json::json!({ "events": events }))
            .send()
            .await;
        response.is_ok_and(|response| {
            response.status().is_success()
                || matches!(
                    response.status(),
                    StatusCode::UNAUTHORIZED
                        | StatusCode::FORBIDDEN
                        | StatusCode::BAD_REQUEST
                        | StatusCode::UNPROCESSABLE_ENTITY
                )
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn enroll_only_at_a_validated_origin() {
        assert!(super::origin("https://service.example").is_some());
        assert!(super::origin("http://127.0.0.1:8000").is_some());
        for url in [
            "http://service.example",
            "https://user@service.example",
            "https://service.example/path",
            "https://service.example/#secret",
        ] {
            assert!(super::origin(url).is_none(), "{url}");
        }
    }
}

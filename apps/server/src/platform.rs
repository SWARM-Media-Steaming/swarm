//! Background account registration, heartbeats and optional operational
//! metrics. This module is independent of playback authorization.

use crate::ServerCore;
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use swarm_core::rest::ConnectionReport;
use swarm_media::serve::QuicObservation;
use tokio::sync::{mpsc, watch, Mutex};

pub(crate) const LINK_FILE: &str = "platform-link";
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);
/// After someone opened the page that links this server, so the app notices
/// within seconds. Lasts as long as that page works.
const LINKING_INTERVAL: Duration = Duration::from_secs(5);
const LINKING_WINDOW: Duration = Duration::from_secs(15 * 60);
const ANALYTICS_LEASE: Duration = Duration::from_secs(150);

#[derive(Deserialize, Serialize)]
struct Link {
    origin: String,
    swarm_id: String,
    active: Option<String>,
    pending: Option<String>,
    /// The owner's choice, which the service has confirmed. Kept here too so
    /// this server refuses whatever the service says.
    #[serde(default = "on")]
    website_approval: bool,
}

fn on() -> bool {
    true
}

/// This server's registration, once the service has confirmed it and can ask
/// it about codes. See `website_pairing.rs`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Registration {
    pub origin: String,
    pub server_id: String,
}

#[derive(Deserialize)]
struct Enrollment {
    token: String,
}

#[derive(Deserialize)]
struct Heartbeat {
    server_id: String,
    analytics: bool,
    #[serde(default)]
    connection_reports: bool,
    /// `None` from a service that cannot approve devices on its website.
    #[serde(default)]
    website_approval: Option<bool>,
}

struct Observation {
    id: String,
    ended_at: u64,
    activity: QuicObservation,
}

#[derive(Serialize)]
struct Event<'a> {
    id: &'a str,
    ended_at: u64,
    duration_seconds: u64,
    transport: &'static str,
}

#[derive(Serialize)]
struct Batch<'a> {
    events: Vec<Event<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reports: Vec<ConnectionReport>,
}

fn batch(observations: &[Observation], include_reports: bool) -> Batch<'_> {
    let mut events = Vec::new();
    let mut reports = BTreeMap::new();
    for observation in observations {
        if let QuicObservation::Closed { duration, .. } = observation.activity {
            events.push(Event {
                id: &observation.id,
                ended_at: observation.ended_at,
                duration_seconds: duration.as_secs().min(86400),
                transport: "quic",
            });
        }
        if include_reports {
            let day = (observation.ended_at / 86400 * 86400) as i64;
            let report = reports.entry(day).or_insert_with(|| ConnectionReport {
                id: observation.id.clone(),
                day,
                ..Default::default()
            });
            match observation.activity {
                QuicObservation::Closed { bytes, .. } => {
                    // Both the listener and the hole-punch responder terminate direct QUIC.
                    report.direct += 1;
                    report.bytes += bytes.min(1 << 42);
                }
                QuicObservation::HandshakeFailed => report.handshake_failures += 1,
                QuicObservation::PunchFailed => report.punch_failures += 1,
                QuicObservation::StreamError => report.stream_errors += 1,
            }
        }
    }
    Batch {
        events,
        reports: reports.into_values().collect(),
    }
}

pub(crate) struct Platform {
    http: Client,
    op: Mutex<()>,
    registered: AtomicBool,
    analytics: Arc<AtomicBool>,
    registration: watch::Sender<Option<Registration>>,
    linking_since: std::sync::Mutex<Option<Instant>>,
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

pub(crate) fn origin(url: &str) -> Option<Url> {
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
            registration: watch::Sender::new(None),
            linking_since: Default::default(),
        }
    }

    pub(crate) fn registered(&self) -> bool {
        self.registered.load(Ordering::Relaxed)
    }

    fn heartbeat_interval(&self) -> Duration {
        let linking = *self.linking_since.lock().unwrap();
        if linking.is_some_and(|since| since.elapsed() < LINKING_WINDOW) {
            LINKING_INTERVAL
        } else {
            HEARTBEAT_INTERVAL
        }
    }

    pub(crate) fn start(core: &Arc<ServerCore>) {
        let (send, mut events) = mpsc::channel(128);
        let analytics = core.platform.analytics.clone();
        core.service
            .observe_quic_activity(Arc::new(move |activity| {
                if analytics.load(Ordering::Relaxed) {
                    let _ = send.try_send(Observation {
                        id: hex::encode(rand::random::<[u8; 16]>()),
                        ended_at: crate::unix_now(),
                        activity,
                    });
                }
            }));
        let weak = Arc::downgrade(core);
        tokio::spawn(async move {
            let mut last_heartbeat = None;
            let mut last_consent = None;
            let mut last_server = None;
            let mut include_reports = false;
            let mut pending = Vec::with_capacity(32);
            let mut retries = 0;
            let mut retry_at = Instant::now();
            loop {
                let Some(core) = weak.upgrade() else { return };
                // A stopped server (signed out of SWARM) reports nothing.
                if !core.is_serving() {
                    core.platform.analytics.store(false, Ordering::Relaxed);
                    drop(core);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
                let platform = &core.platform;
                if last_heartbeat
                    .is_none_or(|last: Instant| last.elapsed() >= platform.heartbeat_interval())
                {
                    last_heartbeat = Some(Instant::now());
                    let share_count =
                        last_consent.is_some_and(|at: Instant| at.elapsed() < ANALYTICS_LEASE);
                    if let Some(heartbeat) = platform.refresh(&core, share_count).await {
                        include_reports = heartbeat.as_ref().is_some_and(|h| h.connection_reports);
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
                    // Freeze the batch on retry so its daily counters and IDs stay paired.
                    while retries == 0 && pending.len() < 32 {
                        let Ok(event) = events.try_recv() else { break };
                        pending.push(event);
                    }
                    if !pending.is_empty() {
                        if platform.flush(&core, &pending, include_reports).await || retries == 4 {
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
        let saved = read(&path).map_err(|_| "Unable to read account registration.")?;
        // Linking again must not turn website approval back on.
        let website_approval = saved.as_ref().is_none_or(|link| link.website_approval);
        let mut link = saved
            .filter(|link| link.origin == url.as_str() && link.swarm_id == swarm_id)
            .unwrap_or_else(|| Link {
                origin: url.to_string(),
                swarm_id,
                active: None,
                pending: None,
                website_approval,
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
        *self.linking_since.lock().unwrap() = Some(Instant::now());
        Ok(url.into())
    }

    async fn refresh(&self, core: &ServerCore, share_count: bool) -> Option<Option<Heartbeat>> {
        let _guard = self.op.lock().await;
        let path = core.data_dir.join(LINK_FILE);
        let Some((url, swarm_id)) = Self::server_origin(core).await else {
            self.unregistered();
            return Some(None);
        };
        let mut link = match read(&path)
            .ok()
            .flatten()
            .filter(|link| link.origin == url.as_str() && link.swarm_id == swarm_id)
        {
            Some(link) => link,
            None => {
                self.unregistered();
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
                *self.linking_since.lock().unwrap() = None;
                if write(&path, &link).is_err() {
                    tracing::warn!("could not finalize platform credential rotation");
                }
            }
            self.agree_on_website_approval(&path, &url, &mut link, heartbeat.website_approval)
                .await;
            self.registered.store(true, Ordering::Relaxed);
            let registration = heartbeat.website_approval.map(|_| Registration {
                origin: url.to_string(),
                server_id: heartbeat.server_id.clone(),
            });
            self.registration.send_if_modified(|current| {
                let changed = *current != registration;
                *current = registration;
                changed
            });
            return Some(Some(heartbeat));
        }
        self.unregistered();
        Some(None)
    }

    fn unregistered(&self) {
        self.registered.store(false, Ordering::Relaxed);
        self.registration.send_replace(None);
    }

    /// The service and this server each keep the choice. Should they differ,
    /// for example because the server was linked again, off wins on both.
    async fn agree_on_website_approval(
        &self,
        path: &Path,
        url: &Url,
        link: &mut Link,
        service: Option<bool>,
    ) {
        match (link.website_approval, service) {
            (false, Some(true)) => {
                let token = link.active.as_deref().unwrap_or_default();
                if self.put_website_approval(url, token, false).await.is_err() {
                    tracing::warn!("could not turn website approval off at the SWARM service");
                }
            }
            (true, Some(false)) => {
                link.website_approval = false;
                if write(path, link).is_err() {
                    tracing::warn!("could not save that website approval is off");
                }
            }
            _ => {}
        }
    }

    async fn put_website_approval(
        &self,
        url: &Url,
        token: &str,
        enabled: bool,
    ) -> reqwest::Result<()> {
        self.http
            .put(url.join("/api/platform/v1/website-approval").unwrap())
            .bearer_auth(token)
            .json(&serde_json::json!({ "website_approval": enabled }))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    pub(crate) fn registration(&self) -> watch::Receiver<Option<Registration>> {
        self.registration.subscribe()
    }

    /// Whether the owner lets the website approve devices. Refuses when the
    /// choice cannot be read.
    pub(crate) fn website_approval_allowed(&self, core: &ServerCore) -> bool {
        read(&core.data_dir.join(LINK_FILE))
            .ok()
            .flatten()
            .is_some_and(|link| link.website_approval)
    }

    /// The switch in My Devices. `None` until the server is linked to an
    /// account and the service has answered.
    pub(crate) fn website_approval(&self, core: &ServerCore) -> Option<bool> {
        self.registration.borrow().as_ref()?;
        Some(self.website_approval_allowed(core))
    }

    /// Saves the choice at the service first. Nothing changes here unless the
    /// service has it.
    pub(crate) async fn set_website_approval(
        &self,
        core: &ServerCore,
        enabled: bool,
    ) -> Result<(), &'static str> {
        const NOT_LINKED: &str = "Link this server to your SWARM account first.";
        const NOT_SAVED: &str =
            "SWARM can't be reached, so the change was not saved. Try again in a moment.";
        let _guard = self.op.lock().await;
        let (url, swarm_id) = Self::server_origin(core).await.ok_or(NOT_LINKED)?;
        let path = core.data_dir.join(LINK_FILE);
        let mut link = read(&path)
            .map_err(|_| "Unable to read account registration.")?
            .filter(|link| link.origin == url.as_str() && link.swarm_id == swarm_id)
            .ok_or(NOT_LINKED)?;
        let token = link.active.clone().ok_or(NOT_LINKED)?;
        self.put_website_approval(&url, &token, enabled)
            .await
            .map_err(|error| match error.status() {
                Some(StatusCode::UNAUTHORIZED) => NOT_LINKED,
                _ => NOT_SAVED,
            })?;
        link.website_approval = enabled;
        write(&path, &link).map_err(|_| "The change could not be saved on this computer.")
    }

    async fn flush(
        &self,
        core: &ServerCore,
        observations: &[Observation],
        include_reports: bool,
    ) -> bool {
        let payload = batch(observations, include_reports);
        if payload.events.is_empty() && payload.reports.is_empty() {
            return true;
        }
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
            .json(&payload)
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
    use super::*;

    #[test]
    fn reports_batch_by_utc_day_and_preserve_legacy_events() {
        let inputs = [
            Observation {
                id: "a".into(),
                ended_at: 86399,
                activity: QuicObservation::HandshakeFailed,
            },
            Observation {
                id: "b".into(),
                ended_at: 86400,
                activity: QuicObservation::Closed {
                    duration: Duration::from_secs(9),
                    bytes: 1234,
                },
            },
            Observation {
                id: "c".into(),
                ended_at: 86401,
                activity: QuicObservation::PunchFailed,
            },
            Observation {
                id: "d".into(),
                ended_at: 86402,
                activity: QuicObservation::StreamError,
            },
        ];
        let payload = batch(&inputs, true);
        assert_eq!(payload.events.len(), 1);
        assert_eq!(payload.reports.len(), 2);
        assert_eq!(payload.reports[0].handshake_failures, 1);
        let day = &payload.reports[1];
        assert_eq!(
            (
                day.day,
                day.direct,
                day.bytes,
                day.punch_failures,
                day.stream_errors
            ),
            (86400, 1, 1234, 1, 1)
        );
        let legacy = serde_json::to_value(batch(&inputs, false)).unwrap();
        assert_eq!(
            legacy,
            serde_json::json!({"events": [{"id":"b","ended_at":86400,"duration_seconds":9,"transport":"quic"}]})
        );
    }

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

//! My Devices: every TV or player this server lets in, however it was
//! approved, and taking one off again.
//!
//! Each media server decides for itself who may use it. Removing a device
//! here never touches what another server approved.

use crate::state_db::client_key;
use crate::{ServerCore, ServerError, StunContext};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swarm_core::rest::DeviceType;
use swarm_p2p::pin::AllowedPeers;
use swarm_stun_client::StunClientError;
use tokio::sync::watch;

/// Marks an id that names an HTTP-only player instead of a certificate.
const HTTP_ID_PREFIX: &str = "http:";

const RECENT_WINDOW: Duration = Duration::from_secs(60);

/// How long a device waits before it may hand over another code. Every wrong
/// one counts against this server's own address at the SWARM service.
const HOME_APPROVAL_INTERVAL: Duration = Duration::from_secs(30);
const HOME_APPROVAL_TIMEOUT: Duration = Duration::from_secs(10);
const LINK_WAIT: Duration = Duration::from_secs(5);

/// Track exact activity in memory between the throttled writes for the
/// admin report. Only the monotonic clock determines whether a request
/// is recent, even if the system clock changes.
#[derive(Default)]
pub(crate) struct RecentActivity(Mutex<HashMap<String, Seen>>);

#[derive(Clone, Copy)]
struct Seen {
    timestamp: i64,
    activity: Instant,
    last_write: Instant,
}

impl RecentActivity {
    /// Returns whether a database write is due.
    pub(crate) fn record(&self, id: &str) -> bool {
        let mut entries = self.0.lock().unwrap();
        let now = Instant::now();
        let timestamp = crate::unix_now() as i64;
        if let Some(seen) = entries.get_mut(id) {
            seen.timestamp = timestamp;
            seen.activity = now;
            if seen.last_write.elapsed() < RECENT_WINDOW {
                return false;
            }
        }
        entries.insert(
            id.to_owned(),
            Seen {
                timestamp,
                activity: now,
                last_write: now,
            },
        );
        true
    }

    fn seen(&self, id: &str) -> Option<Seen> {
        self.0.lock().unwrap().get(id).copied()
    }
}

/// How a device was approved. One TV can hold more than one approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// With a code on the same network, as a SWARM TV app.
    Network,
    /// Through the SWARM service.
    Swarm,
    /// With a code on the same network, as a player that only speaks HTTP.
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MyDevice {
    /// Opaque handle for [`ServerCore::remove_my_device`].
    pub id: String,
    pub name: String,
    pub approvals: Vec<Approval>,
    /// Connected here, recently active over HTTP, or online in SWARM.
    pub online: bool,
    /// A claimed, active foreground playback session on this server.
    pub streaming: bool,
    pub streaming_title: Option<String>,
    /// When the SWARM service last heard from it (RFC 3339).
    pub last_seen_at: Option<String>,
    /// Latest activity on this server (Unix seconds).
    pub last_connected_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MyDevices {
    pub devices: Vec<MyDevice>,
    /// False when the SWARM service could not be asked, so devices approved
    /// through it are listed from memory.
    pub service_reachable: bool,
}

/// Lets a live connection notice that its device lost its approval. TLS only
/// checks the allowed set while a connection is being set up, so without
/// this a removed TV could keep playing until it disconnected by itself.
#[derive(Clone)]
pub(crate) struct ApprovalWatch {
    allowed: AllowedPeers,
    changed: watch::Receiver<u64>,
}

impl ApprovalWatch {
    pub(crate) fn new(allowed: AllowedPeers, changed: watch::Receiver<u64>) -> Self {
        Self { allowed, changed }
    }

    /// Resolves once the device behind `connection` is not approved, at once
    /// if it already is not: TLS looked at the allowed set part-way through the
    /// handshake, and the device may have been removed since. A connection
    /// admitted by a short-lived testing grant is not watched afterwards, as
    /// the grant governs admission only.
    pub(crate) async fn withdrawn(mut self, connection: &quinn::Connection) {
        let Some(fingerprint) = swarm_p2p::endpoint::peer_fingerprint(connection) else {
            return;
        };
        let watched = self.allowed.is_approved(&fingerprint);
        while self.allowed.contains(&fingerprint) {
            if !watched || self.changed.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

impl ServerCore {
    /// Gives a device paired at home the SWARM service's approval as well, so
    /// it also works away from home. Without a `code` this only says whether it
    /// could now, which spends none. `fingerprint` comes from the connection's
    /// own certificate, and the service approves the code only if it was made
    /// for that certificate.
    ///
    /// Answers with the peer protocol's status: 204 done (or ready), 403 never
    /// for this device, 429 asked too soon, 503 not now.
    pub(crate) async fn approve_home_peer(&self, fingerprint: &str, code: Option<&str>) -> u16 {
        if code.is_some() {
            {
                let mut attempts = self.peer_activations.lock().unwrap();
                attempts.retain(|_, last| last.elapsed() < HOME_APPROVAL_INTERVAL);
                if attempts.contains_key(fingerprint) {
                    return 429;
                }
                attempts.insert(fingerprint.to_owned(), Instant::now());
            }
            // A device on the service's list that asks to be put on it may just
            // have been taken off there, which the last sync couldn't know.
            let listed = match self.state_db.swarm_dependents().await {
                Ok(devices) => devices.iter().any(|(listed, _)| listed == fingerprint),
                Err(_) => return 503,
            };
            if listed && self.sync_roster().await.is_err() {
                return 503;
            }
        }
        // Held until the service answers: a removal waits for it, and then
        // finds the device on the service's list. A roster sync holds it too.
        let Ok(link) = tokio::time::timeout(LINK_WAIT, self.stun.lock()).await else {
            return 503;
        };
        if !self.allowed.contains(fingerprint) {
            return 403;
        }
        match self.state_db.may_join_service(fingerprint).await {
            Ok(true) => {}
            Ok(false) => return 403,
            Err(_) => return 503,
        }
        let Some(ctx) = link.as_ref() else { return 503 };
        if !self.is_serving() || !self.signaling_alive.load(Ordering::SeqCst) {
            return 503;
        }
        // Only the server that owns its list on the service can approve.
        let managed = self.state_db.load_managed_swarm_identity().await;
        let Ok(Some(managed)) = managed else {
            return 503;
        };
        if !ctx
            .link
            .swarms
            .iter()
            .any(|swarm| swarm.id == managed.swarm_id)
        {
            return 503;
        }
        let Some(code) = code else { return 204 };
        let approval = tokio::time::timeout(
            HOME_APPROVAL_TIMEOUT,
            ctx.client
                .approve_peer_activation(&ctx.access_token, code, fingerprint),
        )
        .await;
        match approval {
            Ok(Ok(_)) => {
                drop(link);
                // The service has it. The regular sync repeats a failed one.
                if let Err(err) = self.sync_roster().await {
                    tracing::debug!(%err, "could not refresh the device list after an approval");
                }
                204
            }
            Ok(Err(StunClientError::Api {
                status: 403 | 404, ..
            })) => 403,
            Ok(Err(StunClientError::Api { status: 429, .. })) => 429,
            _ => 503,
        }
    }

    /// Every device approved for this server.
    pub async fn my_devices(&self) -> Result<MyDevices, ServerError> {
        let mut by_fingerprint: BTreeMap<String, MyDevice> = BTreeMap::new();
        for peer in self.state_db.local_peers().await? {
            by_fingerprint.insert(
                peer.fingerprint.clone(),
                MyDevice {
                    id: peer.fingerprint,
                    name: peer.name,
                    approvals: vec![Approval::Network],
                    online: false,
                    streaming: false,
                    streaming_title: None,
                    last_seen_at: None,
                    last_connected_at: peer.last_seen_at,
                },
            );
        }

        let remembered = self.state_db.swarm_dependents().await?;
        let mut service_reachable = true;
        let mut through_swarm: BTreeMap<String, (String, bool, Option<String>)> = BTreeMap::new();
        // A stalled lookup or roster sync must not hold up local presence.
        let lookup = async {
            match self.stun.lock().await.as_ref() {
                Some(ctx) => {
                    for swarm in &ctx.link.swarms {
                        match ctx.client.swarm_devices(&ctx.access_token, &swarm.id).await {
                            Ok(roster) => {
                                for device in roster.devices {
                                    if device.device_type != DeviceType::Server {
                                        through_swarm.insert(
                                            device.cert_fingerprint,
                                            (device.name, device.online, device.last_seen_at),
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::debug!(%err, "could not load approved devices from the SWARM service");
                                service_reachable = false;
                            }
                        }
                    }
                }
                None => service_reachable = remembered.is_empty(),
            }
        };
        if tokio::time::timeout(Duration::from_secs(3), lookup)
            .await
            .is_err()
        {
            service_reachable = false;
        }
        if !service_reachable {
            for (fingerprint, name) in remembered {
                through_swarm
                    .entry(fingerprint)
                    .or_insert((name, false, None));
            }
        }
        let names = self.state_db.handed_over_names().await?;
        for (fingerprint, (name, online, last_seen_at)) in through_swarm {
            let name = names.get(&fingerprint).cloned().unwrap_or(name);
            let device = by_fingerprint
                .entry(fingerprint.clone())
                .or_insert_with(|| MyDevice {
                    id: fingerprint,
                    name: String::new(),
                    approvals: Vec::new(),
                    online: false,
                    streaming: false,
                    streaming_title: None,
                    last_seen_at: None,
                    last_connected_at: None,
                });
            device.name = name;
            device.online = online;
            device.last_seen_at = last_seen_at;
            device.approvals.push(Approval::Swarm);
        }

        let mut devices: Vec<MyDevice> = by_fingerprint.into_values().collect();
        for player in self.state_db.http_media_devices().await? {
            devices.push(MyDevice {
                id: format!("{HTTP_ID_PREFIX}{}", player.token_hash),
                name: player.name,
                approvals: vec![Approval::Http],
                online: false,
                streaming: false,
                streaming_title: None,
                last_seen_at: None,
                last_connected_at: player.last_seen_at,
            });
        }
        let playing = self.service.transcode_manager().streaming_entries();
        let now = crate::unix_now() as i64;
        for device in &mut devices {
            let http_id = device.id.strip_prefix(HTTP_ID_PREFIX);
            let owner = http_id.unwrap_or(&device.id);
            let connected = http_id.is_none() && self.service.peer_connected(owner);
            let request = self.http_media.requests().seen(owner);
            let http_active = request.is_some_and(|seen| seen.activity.elapsed() < RECENT_WINDOW);
            let entry_key = playing.get(owner);
            // A single progressive HTTP response can outlast the request
            // window. A disconnected QUIC peer may still have a retained plan.
            let http_streaming = request.is_some() && entry_key.is_some();
            let local = connected || http_active || http_streaming;
            device.online |= local;
            device.last_connected_at = if connected || http_streaming {
                Some(now)
            } else {
                device
                    .last_connected_at
                    .max(self.recent_peers.seen(owner).map(|seen| seen.timestamp))
                    .max(request.map(|seen| seen.timestamp))
            };
            if let Some(key) = entry_key.filter(|_| local) {
                device.streaming = true;
                if let Ok(Some(entry)) = self.library.get(key).await {
                    device.streaming_title = Some(
                        entry
                            .episode_title
                            .or(entry.scraped_title)
                            .unwrap_or(entry.title),
                    );
                }
            }
        }
        devices.sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
        Ok(MyDevices {
            devices,
            service_reachable,
        })
    }

    /// Take a device off this server: it is refused from now on and anything
    /// it is playing from here stops. Other servers that approved it are
    /// unaffected.
    ///
    /// A device approved through the SWARM service stays approved until the
    /// service has been told, because the next roster sync would otherwise
    /// let it straight back in. If the service cannot be reached nothing
    /// changes and the caller is told so.
    ///
    /// A Roku approved at home that got itself on the service's list goes from
    /// both, whichever of the two is removed.
    pub async fn remove_my_device(&self, id: &str) -> Result<(), ServerError> {
        // Roster syncs hold this lock throughout, so none can be halfway
        // through re-approving the device while it is removed.
        let link = self.stun.lock().await;
        let paired = id.strip_prefix(HTTP_ID_PREFIX);
        let both = self.state_db.handed_over(paired.unwrap_or(id)).await?;
        let id = match (&both, paired) {
            (Some(both), _) => both.fingerprint.as_str(),
            (None, None) => id,
            (None, Some(token_hash)) => {
                self.state_db.remove_http_media_device(token_hash).await?;
                return Ok(());
            }
        };
        let through_swarm = self
            .state_db
            .swarm_dependents()
            .await?
            .iter()
            .any(|(fingerprint, _)| fingerprint == id);
        let must_be_told = through_swarm || both.is_some();
        match link.as_ref() {
            Some(ctx) => self.take_off_list(ctx, id, must_be_told).await?,
            None if must_be_told => return Err(not_connected()),
            None => {}
        }
        if let Some(both) = &both {
            self.state_db.remove_handed_over(both).await?;
        }
        self.state_db.remove_local_peer(id).await?;
        self.state_db.remove_swarm_dependent(id).await?;
        self.allowed.revoke(id);
        self.note_approvals_changed();
        self.load_swarm_dependents().await;
        Ok(())
    }

    /// Tells the SWARM service that this server no longer lets a device in.
    /// `is_listed` when it is known to have it on its list.
    pub(crate) async fn take_off_list(
        &self,
        ctx: &StunContext,
        fingerprint: &str,
        is_listed: bool,
    ) -> Result<(), ServerError> {
        for swarm in &ctx.link.swarms {
            let roster = match ctx.client.swarm_devices(&ctx.access_token, &swarm.id).await {
                Ok(roster) => roster,
                Err(err) if is_listed => return Err(err.into()),
                Err(_) => continue,
            };
            for device in roster.devices {
                if device.cert_fingerprint == fingerprint
                    && device.device_type != DeviceType::Server
                {
                    ctx.client
                        .leave_swarm(&ctx.access_token, &swarm.id, &device.device_id)
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// The [`MyDevice::id`] of a device paired directly with this server, from
    /// the key the SWARM service knows it by.
    pub(crate) async fn my_device_by_key(&self, key: &str) -> Result<Option<String>, ServerError> {
        let peers = self.state_db.local_peers().await?;
        if let Some(peer) = peers
            .into_iter()
            .find(|peer| client_key("quic", &peer.fingerprint) == key)
        {
            return Ok(Some(peer.fingerprint));
        }
        let players = self.state_db.http_media_devices().await?;
        Ok(players
            .into_iter()
            .find(|player| client_key("http", &player.token_hash) == key)
            .map(|player| format!("{HTTP_ID_PREFIX}{}", player.token_hash)))
    }

    /// Makes every open connection re-check that its device is still approved.
    pub(crate) fn note_approvals_changed(&self) {
        self.approvals_changed.send_modify(|epoch| *epoch += 1);
    }
}

pub(crate) fn not_connected() -> ServerError {
    StunClientError::Network("not connected right now".into()).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ServerConfig, TokenStoreMode};
    use std::sync::Arc;
    use swarm_media::roots::MediaRoot;
    use swarm_p2p::identity::ensure_identity;

    /// A server whose SWARM service never answers.
    async fn offline_core(tag: &str) -> (Arc<ServerCore>, std::path::PathBuf) {
        let base =
            std::env::temp_dir().join(format!("swarm-my-devices-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let media = base.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let core = ServerCore::start(ServerConfig {
            media_roots: vec![MediaRoot {
                label: "local".into(),
                path: media,
                asset_type: Default::default(),
            }],
            scan_options: Default::default(),
            data_dir: base.join("data"),
            bind: "127.0.0.1:0".parse().unwrap(),
            http_media_bind: "127.0.0.1:0".parse().unwrap(),
            http_media_tls_bind: None,
            allowed_fingerprints: vec![],
            token_store_mode: TokenStoreMode::FileOnly,
            managed_rendezvous_url: Some("http://127.0.0.1:9".into()),
        })
        .await
        .unwrap();
        (core, base)
    }

    #[tokio::test]
    async fn a_lan_tv_can_be_removed_while_the_service_is_offline() {
        let (core, base) = offline_core("lan").await;
        let tv = ensure_identity(&base.join("tv")).unwrap();
        let other = ensure_identity(&base.join("other")).unwrap();
        for (identity, name) in [(&tv, "Den TV"), (&other, "Attic TV")] {
            core.state_db
                .save_local_peer(&identity.fingerprint, name)
                .await
                .unwrap();
            core.allowed.insert(&identity.fingerprint);
        }
        core.state_db
            .save_http_media_device("hash", "Basement Roku")
            .await
            .unwrap();
        let connect = |identity| {
            swarm_p2p::endpoint::connect(core.listen_addr, identity, &core.identity.fingerprint)
        };
        let removed_connection = connect(&tv).await.unwrap();
        let kept_connection = connect(&other).await.unwrap();
        let second_connection = connect(&other).await.unwrap();

        // The client handshake may finish before the server accepts it.
        let wait_for_connections = async |count| {
            tokio::time::timeout(Duration::from_secs(5), async {
                while core.media_service().active_quic_connections() != count {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        };
        wait_for_connections(3).await;

        let listed = core.my_devices().await.unwrap();
        assert!(listed.service_reachable, "nothing depends on the service");
        let names: Vec<_> = listed.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Attic TV", "Basement Roku", "Den TV"]);
        assert!(listed.devices[0].online);
        assert!(!listed.devices[1].online);
        assert!(listed.devices[2].online);
        let last_seen = listed.devices[0].last_connected_at.unwrap();

        second_connection.close(0u32.into(), b"done");
        wait_for_connections(2).await;
        assert!(core.my_devices().await.unwrap().devices[0].online);

        core.remove_my_device(&listed.devices[2].id).await.unwrap();
        core.remove_my_device(&listed.devices[1].id).await.unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            removed_connection.closed(),
        )
        .await
        .expect("the removed TV is disconnected");
        assert!(kept_connection.close_reason().is_none());
        assert!(!core.allowed.contains(&tv.fingerprint));
        let left = core.my_devices().await.unwrap().devices;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "Attic TV");
        assert_eq!(left[0].approvals, [Approval::Network]);
        kept_connection.close(0u32.into(), b"done");
        wait_for_connections(0).await;
        let offline = core.my_devices().await.unwrap();
        assert!(!offline.devices[0].online);
        assert!(offline.devices[0].last_connected_at.unwrap() >= last_seen);
    }

    #[tokio::test]
    async fn a_device_removed_as_its_handshake_finished_is_not_served() {
        let base = tempfile::tempdir().unwrap();
        let server = ensure_identity(&base.path().join("server")).unwrap();
        let tv = ensure_identity(&base.path().join("tv")).unwrap();
        let allowed = AllowedPeers::new();
        allowed.insert(&tv.fingerprint);
        let listener =
            swarm_p2p::endpoint::listen("127.0.0.1:0".parse().unwrap(), &server, allowed.clone())
                .unwrap();
        let (dialled, accepted) = tokio::join!(
            swarm_p2p::endpoint::connect(listener.local_addr().unwrap(), &tv, &server.fingerprint),
            async { listener.accept().await.unwrap().await.unwrap() },
        );
        let _dialled = dialled.unwrap();

        // Removed after TLS let it in and before anything watched it.
        allowed.revoke(&tv.fingerprint);
        let (_changes, changed) = watch::channel(0);
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            ApprovalWatch::new(allowed, changed).withdrawn(&accepted),
        )
        .await
        .expect("the connection is to be closed");
    }

    #[tokio::test]
    async fn a_swarm_tv_is_not_reported_removed_until_the_service_knows() {
        use sha2::{Digest, Sha256};

        let (core, _base) = offline_core("swarm").await;
        let token = "ab".repeat(32);
        let fingerprint = hex::encode(Sha256::digest(token.as_bytes()));
        core.state_db
            .replace_swarm_dependents(&[(fingerprint.clone(), "Den TV".into())])
            .await
            .unwrap();
        let listed = core.my_devices().await.unwrap();
        assert!(!listed.service_reachable);
        assert_eq!(listed.devices[0].name, "Den TV");
        assert_eq!(listed.devices[0].approvals, [Approval::Swarm]);
        assert!(!listed.devices[0].online);

        // A previously synced SWARM player can still use the home HTTP port
        // during an outage, with no separate HTTP pairing.
        core.allowed.replace_remote([(
            fingerprint.clone(),
            Instant::now() + Duration::from_secs(300),
        )]);
        let response = reqwest::Client::new()
            .get(format!(
                "http://{}/catalog/thumbprint",
                core.http_media_addr
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let listed = core.my_devices().await.unwrap();
        assert!(!listed.service_reachable);
        assert!(listed.devices[0].online);
        let last_seen = listed.devices[0].last_connected_at.unwrap();

        // Age the request without sleeping for a minute.
        core.http_media
            .requests()
            .0
            .lock()
            .unwrap()
            .get_mut(&fingerprint)
            .unwrap()
            .activity -= RECENT_WINDOW;
        let listed = core.my_devices().await.unwrap();
        assert!(!listed.devices[0].online);
        assert_eq!(listed.devices[0].last_connected_at, Some(last_seen));

        assert!(core.remove_my_device(&fingerprint).await.is_err());
        assert_eq!(core.my_devices().await.unwrap().devices.len(), 1);
    }
}

//! My Devices: every TV or player this server lets in, however it was
//! approved, and taking one off again.
//!
//! Each media server decides for itself who may use it. Removing a device
//! here never touches what another server approved.

use crate::{ServerCore, ServerError};
use std::collections::BTreeMap;
use swarm_core::rest::DeviceType;
use swarm_p2p::pin::AllowedPeers;
use swarm_stun_client::StunClientError;
use tokio::sync::watch;

/// Marks an id that names an HTTP-only player instead of a certificate.
const HTTP_ID_PREFIX: &str = "http:";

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
    /// Whether the SWARM service sees the device online right now.
    pub online: bool,
    /// When the SWARM service last heard from it (RFC 3339).
    pub last_seen_at: Option<String>,
    /// When it last connected on the local network (Unix seconds).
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
                    last_seen_at: None,
                    last_connected_at: peer.last_seen_at,
                },
            );
        }

        let remembered = self.state_db.swarm_dependents().await?;
        let mut service_reachable = true;
        let mut through_swarm: BTreeMap<String, (String, bool, Option<String>)> = BTreeMap::new();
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
        if !service_reachable {
            for (fingerprint, name) in remembered {
                through_swarm
                    .entry(fingerprint)
                    .or_insert((name, false, None));
            }
        }
        for (fingerprint, (name, online, last_seen_at)) in through_swarm {
            let device = by_fingerprint
                .entry(fingerprint.clone())
                .or_insert_with(|| MyDevice {
                    id: fingerprint,
                    name: String::new(),
                    approvals: Vec::new(),
                    online: false,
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
                last_seen_at: None,
                last_connected_at: player.last_seen_at,
            });
        }
        devices.sort_by(|a, b| {
            (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id))
        });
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
    pub async fn remove_my_device(&self, id: &str) -> Result<(), ServerError> {
        if let Some(token_hash) = id.strip_prefix(HTTP_ID_PREFIX) {
            self.state_db.remove_http_media_device(token_hash).await?;
            return Ok(());
        }
        // Roster syncs hold this lock throughout, so none can be halfway
        // through re-approving the device while it is removed.
        let link = self.stun.lock().await;
        let through_swarm = self
            .state_db
            .swarm_dependents()
            .await?
            .iter()
            .any(|(fingerprint, _)| fingerprint == id);
        match link.as_ref() {
            Some(ctx) => {
                for swarm in &ctx.link.swarms {
                    let roster = match ctx.client.swarm_devices(&ctx.access_token, &swarm.id).await
                    {
                        Ok(roster) => roster,
                        Err(err) if through_swarm => return Err(err.into()),
                        Err(_) => continue,
                    };
                    for device in roster.devices {
                        if device.cert_fingerprint == id && device.device_type != DeviceType::Server
                        {
                            ctx.client
                                .leave_swarm(&ctx.access_token, &swarm.id, &device.device_id)
                                .await?;
                        }
                    }
                }
            }
            None if through_swarm => {
                return Err(StunClientError::Network("not connected right now".into()).into())
            }
            None => {}
        }
        self.state_db.remove_local_peer(id).await?;
        self.state_db.remove_swarm_dependent(id).await?;
        self.allowed.revoke(id);
        self.note_approvals_changed();
        self.load_swarm_dependents().await;
        Ok(())
    }

    /// Makes every open connection re-check that its device is still approved.
    pub(crate) fn note_approvals_changed(&self) {
        self.approvals_changed.send_modify(|epoch| *epoch += 1);
    }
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

        let listed = core.my_devices().await.unwrap();
        assert!(listed.service_reachable, "nothing depends on the service");
        let names: Vec<_> = listed.devices.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Attic TV", "Basement Roku", "Den TV"]);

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
        let (core, _base) = offline_core("swarm").await;
        let fingerprint = "ab".repeat(32);
        core.state_db
            .replace_swarm_dependents(&[(fingerprint.clone(), "Den TV".into())])
            .await
            .unwrap();
        let listed = core.my_devices().await.unwrap();
        assert!(!listed.service_reachable);
        assert_eq!(listed.devices[0].name, "Den TV");
        assert_eq!(listed.devices[0].approvals, [Approval::Swarm]);

        assert!(core.remove_my_device(&fingerprint).await.is_err());
        assert_eq!(core.my_devices().await.unwrap().devices.len(), 1);
    }
}

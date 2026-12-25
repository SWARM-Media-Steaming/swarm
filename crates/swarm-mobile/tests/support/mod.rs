//! Real things for the library to talk to: the SWARM service with its
//! signaling and reflector, and a media server on a loopback QUIC socket.

// Each test file is a crate of its own and uses its own part of this.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use stun_server::config::Config as StunConfig;
use stun_server::db::ScratchDb;
use stun_server::security::AllocationLimiter;
use stun_server::state::AppState;
use swarm_connect::{respond_to_punch_offer, ReceivedOffer};
use swarm_core::rest::{DeviceRegistration, DeviceType, ProvisionManagedSwarmRequest};
use swarm_core::signal::{Candidate, SignalMessage, SignalPayload};
use swarm_media::scan::scan_root;
use swarm_media::serve::{serve_connection, MediaService};
use swarm_media::store::{ArtworkKind, Library};
use swarm_mobile::client::Identity;
use swarm_p2p::endpoint::listen;
use swarm_p2p::identity::{DeviceIdentity, IdentityPem};
use swarm_p2p::pin::AllowedPeers;
use swarm_stun_client::{random_token, SignalingClient, StunClient};
use tokio::net::UdpSocket;

/// The SWARM service, with one reflector port.
pub struct Service {
    pub url: String,
    pub reflector: SocketAddr,
    /// Kept open and never read when the reflector is to stay silent.
    _silent: Option<UdpSocket>,
    scratch: ScratchDb,
}

pub struct Account {
    pub device_id: String,
    pub token: String,
}

impl Service {
    pub async fn start(reflector_answers: bool) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let reflector = socket.local_addr().unwrap();
        let silent = if reflector_answers {
            tokio::spawn(stun_server::reflector::serve(socket));
            None
        } else {
            Some(socket)
        };
        let admin_url = std::env::var("SWARM_TEST_DATABASE_URL")
            .unwrap_or_else(|_| "postgres://postgres:postgres@localhost:5432/postgres".into());
        let (db, scratch) = stun_server::db::connect_scratch_db(&admin_url, "mobile")
            .await
            .unwrap();
        let limiter = || AllocationLimiter::new(100, Duration::from_secs(3600));
        let state = Arc::new(AppState {
            db,
            hub: stun_server::hub::Hub::new(),
            config: StunConfig {
                database_url: "scratch".into(),
                http_bind: "127.0.0.1:0".parse().unwrap(),
                reflector_ports: vec![reflector.port()],
                public_url: "http://test.invalid".into(),
                session_ttl_secs: 3600,
                join_code_ttl_secs: 900,
                activation_ttl_secs: 600,
                managed_swarm_lease_secs: 2_592_000,
                managed_swarm_max_clients: 20,
                demo: Default::default(),
                smtp: None,
                admin_emails: Vec::new(),
                secret_key: None,
            },
            blocker: stun_server::security::BruteForceBlocker::new(),
            demo_allocations: limiter(),
            activation_allocations: limiter(),
            managed_swarm_allocations: limiter(),
            desktop_auth_allocations: limiter(),
            mailer: stun_server::email::Mailer::from_config(None),
            http: reqwest::Client::new(),
        });
        let router = stun_server::routes::build_router(state, None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = router.into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            reflector,
            _silent: silent,
            scratch,
        }
    }

    /// Registers a media server in a swarm of its own.
    pub async fn add_server(&self, fingerprint: &str) -> Account {
        let request = ProvisionManagedSwarmRequest {
            swarm_id: random_token(),
            claim_token: random_token(),
            swarm_name: "Home".into(),
            device: registration(DeviceType::Server, fingerprint),
        };
        let created = StunClient::new(&self.url)
            .provision_managed_swarm(request)
            .await
            .unwrap();
        Account {
            device_id: created.device_id,
            token: created.access_token,
        }
    }

    /// Pairs a phone with `server`, the way a TV pairs.
    pub async fn add_phone(&self, server: &Account, fingerprint: &str) -> Account {
        let client = StunClient::new(&self.url);
        let device = registration(DeviceType::Client, fingerprint);
        let activation = client.create_activation(device, None).await.unwrap();
        client
            .lookup_activation(&server.token, &activation.code)
            .await
            .unwrap();
        let approved = client.approve_activation(&server.token, &activation.activation_id);
        let device_id = approved.await.unwrap().device_id.unwrap();
        Account {
            device_id,
            token: activation.access_token,
        }
    }

    pub async fn finish(self) {
        self.scratch.cleanup().await;
    }
}

fn registration(device_type: DeviceType, fingerprint: &str) -> DeviceRegistration {
    DeviceRegistration {
        name: "Test".into(),
        device_type,
        machine_id: random_token(),
        cert_fingerprint: fingerprint.into(),
        platform: "test".into(),
        app_version: "0.1.0".into(),
        metadata: Default::default(),
    }
}

/// How a server treats an offer.
#[derive(Clone)]
pub enum Answer {
    /// As the desktop server does.
    Punch,
    Nothing,
    /// With these candidates and this fingerprint, and then nothing more.
    With(Vec<Candidate>, String),
}

/// A media server with one film, listening on loopback.
pub struct Home {
    pub identity: Arc<DeviceIdentity>,
    pub allowed: AllowedPeers,
    pub address: SocketAddr,
    pub film: Vec<u8>,
    pub film_path: String,
    pub poster_path: String,
    serving: Serving,
    _files: tempfile::TempDir,
}

/// Every connection a server accepted, and what it serves on them.
#[derive(Clone)]
struct Serving {
    media: Arc<MediaService>,
    accepted: Arc<Mutex<Vec<quinn::Connection>>>,
}

impl Serving {
    fn serve(&self, connection: quinn::Connection) {
        self.accepted.lock().unwrap().push(connection.clone());
        tokio::spawn(serve_connection(connection, Arc::clone(&self.media)));
    }
}

impl Home {
    pub async fn start(film_bytes: usize) -> Self {
        let files = tempfile::tempdir().unwrap();
        let media: PathBuf = files.path().join("media");
        std::fs::create_dir_all(&media).unwrap();
        // Different everywhere, so a chunk in the wrong place shows.
        let film: Vec<u8> = (0..film_bytes / 4 + 1)
            .flat_map(|i| (i as u32).to_le_bytes())
            .collect();
        let film = film[..film_bytes].to_vec();
        std::fs::write(media.join("Film (2001).mp4"), &film).unwrap();
        let database = files.path().join("library.sqlite");
        let library = Arc::new(Library::open(database.to_str().unwrap()).await.unwrap());
        scan_root(&library, &media).await.unwrap();
        let film_key = library.list().await.unwrap()[0].entry_key.clone();
        std::fs::write(media.join("poster.jpg"), b"not really a picture").unwrap();
        library
            .set_artwork(&film_key, ArtworkKind::Poster, "poster.jpg")
            .await
            .unwrap();

        let serving = Serving {
            media: Arc::new(MediaService::new(library, media)),
            accepted: Arc::default(),
        };
        let identity = Arc::new(IdentityPem::generate().unwrap().load().unwrap());
        let allowed = AllowedPeers::new();
        let endpoint = listen("127.0.0.1:0".parse().unwrap(), &identity, allowed.clone()).unwrap();
        let address = endpoint.local_addr().unwrap();
        let lan = serving.clone();
        tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                if let Ok(connection) = incoming.await {
                    lan.serve(connection);
                }
            }
        });
        Self {
            address,
            identity,
            allowed,
            film,
            film_path: format!("/media/{film_key}"),
            poster_path: format!("/art/{film_key}/poster"),
            serving,
            _files: files,
        }
    }

    pub fn allow(&self, phone: &Identity) {
        self.allowed.replace([phone.fingerprint.clone()]);
    }

    pub fn connections_accepted(&self) -> usize {
        self.serving.accepted.lock().unwrap().len()
    }

    pub fn drop_connections(&self) {
        for connection in &*self.serving.accepted.lock().unwrap() {
            connection.close(0u32.into(), b"dropped");
        }
    }

    /// Goes online with the service, and answers offers.
    pub async fn go_online(&self, service: &Service, account: &Account, answer: Answer) {
        let connected =
            SignalingClient::connect(&service.url, &account.token, &account.device_id, None);
        let (signaling, mut inbound) = connected.await.unwrap();
        let (identity, allowed) = (Arc::clone(&self.identity), self.allowed.clone());
        let (serving, reflector) = (self.serving.clone(), service.reflector);
        tokio::spawn(async move {
            while let Some(message) = inbound.recv().await {
                let SignalMessage::Signal {
                    from: Some(from),
                    payload,
                    ..
                } = message
                else {
                    continue;
                };
                let SignalPayload::Offer {
                    punch_id,
                    candidates,
                    cert_fingerprint,
                } = payload
                else {
                    continue;
                };
                match &answer {
                    Answer::Nothing => {}
                    Answer::With(candidates, fingerprint) => {
                        let answer = SignalPayload::Answer {
                            punch_id,
                            candidates: candidates.clone(),
                            cert_fingerprint: fingerprint.clone(),
                        };
                        signaling.send_signal(&from, answer).unwrap();
                    }
                    Answer::Punch => {
                        let offer = ReceivedOffer {
                            from,
                            punch_id,
                            candidates,
                            cert_fingerprint,
                        };
                        let punched = respond_to_punch_offer(
                            &signaling,
                            &mut inbound,
                            reflector,
                            offer,
                            &identity,
                            allowed.clone(),
                            None,
                        );
                        if let Ok(connection) = punched.await {
                            serving.serve(connection);
                        }
                    }
                }
            }
        });
    }
}

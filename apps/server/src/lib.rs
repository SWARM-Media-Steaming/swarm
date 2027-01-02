//! Shared server core: identity → library → scan → pinned QUIC listener,
//! plus SWARM membership (register with a join code, keep the QUIC listener's
//! allowed-peer set synced with the swarm roster). The Tauri desktop app owns
//! this core for its entire process lifetime, including while hidden to tray.

pub mod ai;
pub mod backup;
pub mod demo_mode;
mod bandwidth;
mod handshake_gate;
mod http_media;
pub mod lan;
pub mod link;
mod my_devices;
mod platform;
pub mod roku_https;
pub use swarm_connect as punch_connect;
pub mod reorganize;
pub mod router_port;
pub mod server_move;
mod state_db;
mod subtitle_download;
pub mod transcode_activity;
pub mod credits_detect;
pub mod transcription;
mod website_pairing;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::time::Duration;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use swarm_core::peer::MediaKind;
use swarm_core::rest::{
    ActivationPreview, ActivationStatusResponse, DeviceRegistration, DeviceType,
    ProvisionManagedSwarmRequest, SwarmDevicesResponse, SwarmSummary,
};
use swarm_core::signal::{SignalMessage, SignalPayload};
use swarm_media::bandwidth::BandwidthSample;
use swarm_media::roots::{MediaRoot, RootResolver, SharedRootResolver};
use swarm_media::scan::{
    scan_roots_cancellable_with_options, scan_roots_scoped_with_options,
    scan_roots_with_options, ScanOptions, ScanProgressEvent, ScanReport,
};
use swarm_media::scrape::{
    run_bulk_scrape, scrape_one_album, scrape_one_track, scrape_one_video, BulkScrapeReport,
    ScrapeConfig, ScrapeOneError, ScrapeProgressEvent, TmdbOverride,
};
use swarm_media::serve::{serve_connection, MediaService, QuicObservation};
use swarm_media::store::Library;
use swarm_media::transcode::TranscodeConfig;
use swarm_p2p::identity::DeviceIdentity;
use swarm_p2p::pin::AllowedPeers;
use swarm_stun_client::{SignalingClient, StunClient, TokenStore};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio::sync::Mutex;

use crate::handshake_gate::{Entry, HandshakeGate};
use crate::link::{is_transient_address, AddressWatch, LinkPolicy, SwarmLinkState, SwarmLinkStatus};
use crate::my_devices::{not_connected, ApprovalWatch};
use crate::punch_connect::{respond_to_punch_offer, PunchConnectError, ReceivedOffer};
use crate::router_port::{RouterPort, RouterPortPolicy, RouterPortSettings, RouterPortState};
use crate::transcode_activity::{TranscodeActivityMeter, TranscodeActivitySample};
use crate::credits_detect::{CreditsDetectionManager, CreditsDetectionStatus};
use crate::transcription::{TranscriptionManager, TranscriptionStatus};

pub use my_devices::{Approval, MyDevice, MyDevices};
pub use state_db::{LocalPeerRecord, ManagedSwarmIdentity, StunLinkRecord};

/// How often a linked server re-fetches its swarms' rosters. Not push-based
/// yet (that lands with WSS presence in Phase 4) — polling is the Phase 2/3
/// stand-in, and it keeps AllowedPeers fresh even while the desktop window is
/// hidden and no GUI action can trigger a manual resync.
const ROSTER_SYNC_INTERVAL: Duration = Duration::from_secs(30);
const REMOTE_ROSTER_TTL: Duration = Duration::from_secs(24 * 3600);

/// Where the STUN access token is stored at rest. See
/// `swarm_stun_client::TokenStore`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenStoreMode {
    /// Try the OS keychain/credential manager first, falling back to a
    /// permission-restricted file only if no backend is available.
    #[default]
    PreferKeyring,
    /// Skip the keyring entirely — used by the desktop app so unsigned local
    /// rebuilds retain access, and by tests because keyring behavior varies
    /// too much across environments to assert on reliably.
    FileOnly,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// One or more library roots. A single root behaves exactly as before
    /// (its `label` is never written onto `relative_path`); 2+ roots are
    /// distinguished on-disk by a `{label}/` prefix — see
    /// `swarm_media::roots`.
    pub media_roots: Vec<MediaRoot>,
    pub scan_options: ScanOptions,
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    /// The plain-HTTP(S) pairing + media-playback surface (`http_media.rs`)
    /// for clients that can't speak the QUIC peer protocol — Roku-class
    /// devices. Runs unconditionally once the core starts, the same as
    /// `bind`'s QUIC listener, not gated behind a settings toggle.
    pub http_media_bind: SocketAddr,
    /// A second listener serving the exact same routes as `http_media_bind`
    /// over TLS, using a leaf certificate issued from this server's own
    /// long-lived HTTP CA (`swarm_p2p::http_tls`, deliberately not the QUIC
    /// peer identity — see that module's doc comment). `None` disables it
    /// (every test fixture that doesn't specifically exercise TLS). This is
    /// what lets an HTTP-only client reach the server off-LAN through the
    /// relay, which requires TLS end-to-end so the relay never sees
    /// plaintext.
    pub http_media_tls_bind: Option<SocketAddr>,
    /// Fingerprints allowed to connect regardless of STUN membership — for
    /// running without a STUN server at all (local testing, air-gapped use).
    /// A registered STUN link's roster is added on top of this set, never
    /// replacing it.
    pub allowed_fingerprints: Vec<String>,
    pub token_store_mode: TokenStoreMode,
    /// Public SWARM service used to create or renew the server-owned swarm.
    /// `None` preserves a legacy/manual link unless a managed identity was
    /// already created locally, in which case that identity is still renewed.
    pub managed_rendezvous_url: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ServerStatus {
    pub fingerprint: String,
    /// `"label: /absolute/path"` per configured root (single-root installs
    /// still get one entry here, just with no prefix applied on-disk).
    pub media_roots: Vec<String>,
    pub listen_addr: String,
    pub entry_count: u64,
    pub thumbprint: String,
    pub streaming_upload_budget_bps: u64,
    pub streaming_upload_budget_enabled: bool,
    pub active_playback_sessions: usize,
    /// True while a scan (initial, rescan, or a root change) is in
    /// progress — the library reflects whatever's been found so far either
    /// way, this is purely informational for a "still scanning…" indicator.
    pub scanning: bool,
    /// Live progress for the one background startup scan (issue #322) —
    /// `None` once it finishes, before it starts, or during a later rescan
    /// (those already have their own dedicated progress channel wired by
    /// whichever command started them). A large library's initial walk can
    /// take minutes, and without this the dashboard had nothing to show
    /// while it ran beyond a static "Loading…", which reads as a hang.
    pub scan_progress: Option<ScanProgressEvent>,
    /// True on the hidden public demo server; the dashboard shows a note.
    pub demo_mode: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeleteAssetReport {
    pub removed_files: u64,
    /// Companion cleanup is best-effort after the primary media file has
    /// been removed. Returning warnings keeps the catalog consistent while
    /// still telling the UI about a permission or transient storage issue.
    pub cleanup_warnings: Vec<String>,
}

/// Longest a single attempt to open the signaling WebSocket may take.
const SIGNALING_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Longest a handshake from outside the home network may take, when nobody else
/// needs its place earlier (see [`handshake_gate`]).
const OUTSIDE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a device's direct connection must stay open before its hole punch
/// is abandoned. Until then it may still prefer the punched one.
const DIRECT_SETTLE: Duration = Duration::from_secs(1);
/// How much longer than the hole punch a direct connection may take before
/// the device counts as unable to connect.
const DIRECT_GRACE: Duration = Duration::from_secs(3);
/// Why no signaling session is opened while the server is stopped (signed
/// out of SWARM; see [`ServerCore::stop_serving`]).
const SERVER_STOPPED: &str = "the media server is stopped";

/// How one pass of `connect_link` ended.
enum LinkOutcome {
    /// Registered and holding a live signaling session.
    Linked,
    /// A service is known but this attempt did not get a working link.
    Failed,
    /// Nothing is configured or saved, so there was nothing to attempt.
    NothingToLink,
}

enum RestoreOutcome {
    NothingSaved,
    Restored(String),
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct StunContext {
    client: StunClient,
    token_store: TokenStore,
    access_token: String,
    link: StunLinkRecord,
}

pub struct ServerCore {
    /// Hidden hosted-demo mode: browse and play only, fast roster sync, no
    /// background jobs. See [`demo_mode`].
    demo_mode: bool,
    /// The public HTTPS address of this demo server, published on its roster
    /// record. Set by [`ServerCore::start_demo_https_backend`].
    demo_public_url: std::sync::OnceLock<String>,
    pub identity: DeviceIdentity,
    pub library: Arc<Library>,
    pub media_roots: SharedRootResolver,
    pub allowed: AllowedPeers,
    pub listen_addr: SocketAddr,
    pub http_media_addr: SocketAddr,
    pub http_media_tls_addr: Option<SocketAddr>,
    http_ca: Option<Arc<swarm_p2p::http_tls::HttpCa>>,
    service: Arc<MediaService>,
    recent_peers: Arc<my_devices::RecentActivity>,
    peer_activations: std::sync::Mutex<HashMap<String, std::time::Instant>>,
    transcription: Arc<TranscriptionManager>,
    credits_detection: Arc<CreditsDetectionManager>,
    transcode_activity: Arc<TranscodeActivityMeter>,
    data_dir: PathBuf,
    state_db: Arc<state_db::StateDb>,
    lan_service: lan::LanService,
    http_media: http_media::HttpMediaService,
    platform: platform::Platform,
    /// Fingerprints from `ServerConfig::allowed_fingerprints` — kept
    /// separate so a roster sync can rebuild `allowed` as
    /// `static_fingerprints ∪ swarm_roster` without losing the static set.
    static_fingerprints: Vec<String>,
    token_store_mode: TokenStoreMode,
    stun: Mutex<Option<StunContext>>,
    /// Desktop account token from the app's SWARM sign-in, if signed in,
    /// with the service that issued it. Used to attach this server's managed
    /// swarm to that account, and only ever sent back to that same origin.
    account_token: std::sync::Mutex<Option<AccountToken>>,
    /// The account token whose claim already succeeded (or was refused for
    /// good), so the claim runs once per sign-in.
    account_claimed: std::sync::Mutex<Option<String>>,
    /// Fingerprint of the last LAN client report and when it was sent.
    last_lan_report: std::sync::Mutex<Option<(String, std::time::Instant)>>,
    /// Managed rendezvous URL from the environment/build, if any. Kept so the
    /// supervisor can re-resolve it on every attempt: it wins over anything
    /// saved, so fixing the environment fixes the link without a re-pair.
    configured_managed_url: Option<String>,
    /// Published on every transition; read by the GUI and `/health`.
    link_status: watch::Sender<SwarmLinkStatus>,
    link_policy: LinkPolicy,
    /// Woken to make the supervisor act now instead of at its next tick.
    link_wake: Arc<Notify>,
    /// Identifies the live signaling session. Bumping it retires the old
    /// session's dispatch loop (see `retire_signaling`).
    signaling_generation: AtomicU64,
    signaling_alive: AtomicBool,
    signaling_cancel: watch::Sender<u64>,
    /// Held while a new signaling session goes live and while one is
    /// retired, so a retirement (sign-out, a network change) can never land
    /// between an attempt's last check and its session going live.
    signaling_commit: std::sync::Mutex<()>,
    /// Why the last attempt to open a signaling session failed, for the
    /// status report.
    signaling_error: std::sync::Mutex<Option<String>>,
    /// Guards against stacking a second roster-sync loop each time the link
    /// is re-established.
    roster_loop_started: AtomicBool,
    /// Held for the whole of a supervisor connection attempt and of
    /// `forget_swarm_link`, so a forget can never land in the middle of an
    /// attempt that then re-creates the state it just deleted or overwrites
    /// its status.
    link_op: Mutex<()>,
    /// Set by the GUI's "Try again" button so the next supervisor pass ignores
    /// backoff and the minimum gap between attempts.
    retry_now: AtomicBool,
    scraping: AtomicBool,
    /// Serializes every full scan (the initial background one, `rescan`, and
    /// `update_media_roots`) — `scan_roots` snapshots known entries then
    /// walks and reconciles based on that snapshot, so two overlapping scans
    /// of the same root set could race each other's reconciliation and
    /// resurrect/delete entries incorrectly. A later caller simply waits its
    /// turn rather than being rejected.
    scan_lock: Arc<tokio::sync::Mutex<()>>,
    scan_active: Arc<AtomicBool>,
    scan_status: tokio::sync::watch::Sender<ScanState>,
    /// Published once the startup scan and its artwork reconciliation have
    /// finished. A maintenance request that arrives while this is still
    /// `None` joins that work instead of waiting for the scan lock and then
    /// immediately walking the same roots a second time.
    initial_scan_result: tokio::sync::watch::Sender<Option<Result<ScanReport, String>>>,
    /// Live progress for the startup scan spawned in [`Self::start`] only —
    /// see [`Self::scan_progress`] and issue #322. Not populated by a later
    /// rescan/root-update; those callers wire their own progress channel
    /// straight to the webview instead of through this field.
    scan_progress: tokio::sync::watch::Sender<Option<ScanProgressEvent>>,
    comprehensive_check: AtomicBool,
    scan_music_tracks: AtomicBool,
    /// `true` while this server serves anything at all. The desktop app turns
    /// it off when its SWARM sign-in ends (see [`Self::stop_serving`]); every
    /// listener (QUIC, HTTP media, LAN activation), the remote link and the
    /// platform heartbeat watch it.
    serving: watch::Sender<bool>,
    /// Keeps the QUIC port open on the home router.
    router_port: RouterPort,
    roku_https: roku_https::Remote,
    /// Announces every authenticated peer connection as it is made.
    arrivals: broadcast::Sender<Arrival>,
    /// Bumped whenever a device may have lost its approval, so connections
    /// it already holds are re-checked (see [`my_devices::ApprovalWatch`]).
    approvals_changed: watch::Sender<u64>,
    /// Set while this server is being handed to (or replaced by) another
    /// computer's: nothing may start serving until it is released. Holds
    /// whether the server should serve once it is.
    serving_hold: std::sync::Mutex<Option<bool>>,
}

/// The desktop app's SWARM account sign-in, as handed to the core.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountToken {
    pub token: String,
    /// The service that issued `token`. The token is never sent anywhere else.
    pub service_url: String,
}

impl std::fmt::Debug for AccountToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountToken")
            .field("token", &"<redacted>")
            .field("service_url", &self.service_url)
            .finish()
    }
}

/// Whether two service addresses share an origin (scheme, host and port).
/// Anything that does not parse as a URL never matches.
pub fn same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a.trim()), reqwest::Url::parse(b.trim())) {
        (Ok(a), Ok(b)) => {
            let (a, b) = (a.origin(), b.origin());
            a.is_tuple() && a == b
        }
        _ => false,
    }
}

/// Resolves once `serving` turns off. Never resolves if the core that owns
/// the sender is gone (nothing can stop serving any more).
async fn stopped_serving(serving: &mut watch::Receiver<bool>) {
    if serving.wait_for(|serving| !*serving).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// A device that just connected and proved who it is.
#[derive(Clone)]
struct Arrival {
    fingerprint: String,
    connection: quinn::Connection,
}

impl Arrival {
    fn announce(connection: &quinn::Connection, arrivals: &broadcast::Sender<Arrival>) {
        if let Some(fingerprint) = swarm_p2p::endpoint::peer_fingerprint(connection) {
            let connection = connection.clone();
            // Nobody listening is normal: only a hole punch under way is
            // interested.
            let _ = arrivals.send(Arrival {
                fingerprint,
                connection,
            });
        }
    }
}

/// The next connection from the device with this certificate.
async fn next_arrival(
    arrivals: &mut broadcast::Receiver<Arrival>,
    fingerprint: &str,
) -> quinn::Connection {
    loop {
        match arrivals.recv().await {
            Ok(arrival) if arrival.fingerprint == fingerprint => return arrival.connection,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Resolves once the device has settled on a connection it made by itself.
async fn settled_directly(mut arrivals: broadcast::Receiver<Arrival>, fingerprint: &str) {
    loop {
        let connection = next_arrival(&mut arrivals, fingerprint).await;
        let closed = tokio::time::timeout(DIRECT_SETTLE, connection.closed()).await;
        if closed.is_err() {
            return;
        }
    }
}

/// [`swarm_media::serve::accept_loop`] with the serving switch: while the
/// server is stopped a new connection is refused, and a connection already
/// open is closed the moment it stops. Strangers on the internet can reach
/// this listener through the router's port, so their handshakes are limited in
/// number and time. Devices at home are never counted.
async fn gated_accept_loop(
    endpoint: quinn::Endpoint,
    service: Arc<MediaService>,
    serving: watch::Receiver<bool>,
    approvals: ApprovalWatch,
    arrivals: broadcast::Sender<Arrival>,
) {
    let mut gate = HandshakeGate::default();
    while let Some(incoming) = endpoint.accept().await {
        if !*serving.borrow() {
            incoming.refuse();
            continue;
        }
        let ip = incoming.remote_address().ip();
        let place = if service.is_lan_peer(ip) {
            None
        } else {
            match gate.enter(ip, !incoming.may_retry(), std::time::Instant::now()) {
                Entry::Enter(place) => Some(place),
                Entry::ProveAddress => {
                    let _ = incoming.retry();
                    continue;
                }
                Entry::Wait => {
                    incoming.ignore();
                    continue;
                }
            }
        };
        let service = Arc::clone(&service);
        let serving = serving.clone();
        let approvals = approvals.clone();
        let arrivals = arrivals.clone();
        tokio::spawn(async move {
            let handshake = async {
                let Some(place) = place else {
                    return incoming.await;
                };
                tokio::select! {
                    finished = incoming => finished,
                    _ = place => Err(quinn::ConnectionError::TimedOut),
                    _ = tokio::time::sleep(OUTSIDE_HANDSHAKE_TIMEOUT) => {
                        Err(quinn::ConnectionError::TimedOut)
                    }
                }
            };
            let connection = match handshake.await {
                Ok(connection) => connection,
                Err(err) => {
                    tracing::debug!(error = %err, "connection handshake failed");
                    service.record_quic_activity(QuicObservation::HandshakeFailed);
                    return;
                }
            };
            Arrival::announce(&connection, &arrivals);
            serve_until_stopped(connection, service, serving, approvals).await;
        });
    }
}

/// Serves one QUIC connection until the peer closes it, the server stops
/// serving or the peer's approval is withdrawn, whichever comes first. Closing the connection ends every stream
/// on it, so playback over it stops at once.
async fn serve_until_stopped(
    connection: quinn::Connection,
    service: Arc<MediaService>,
    mut serving: watch::Receiver<bool>,
    approvals: ApprovalWatch,
) {
    if !*serving.borrow_and_update() {
        connection.close(quinn::VarInt::from_u32(0), b"server stopped");
        return;
    }
    let serve = serve_connection(connection.clone(), service);
    tokio::pin!(serve);
    // In this order, so that nothing is served to a device that lost its
    // approval while its handshake was finishing.
    let reason: &[u8] = tokio::select! {
        biased;
        _ = stopped_serving(&mut serving) => b"server stopped",
        _ = approvals.withdrawn(&connection) => b"device removed",
        _ = &mut serve => return,
    };
    connection.close(quinn::VarInt::from_u32(0), reason);
    // Let the per-connection bookkeeping finish now that accept_bi fails.
    serve.await;
}

struct ScanActivityGuard {
    active: Arc<AtomicBool>,
}

impl ScanActivityGuard {
    fn start(active: &Arc<AtomicBool>) -> Self {
        active.store(true, Ordering::Release);
        Self {
            active: Arc::clone(active),
        }
    }
}

impl Drop for ScanActivityGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

/// The current/last outcome of `ServerCore`'s background or on-demand
/// scanning — see [`ServerCore::start`]'s doc comment for why the initial
/// scan doesn't block startup, and [`ServerCore::wait_for_scan`] for how a
/// caller that specifically needs completion (tests, mainly) can get it.
#[derive(Debug, Clone, Default)]
pub enum ScanState {
    #[default]
    NotStarted,
    Scanning,
    Done(ScanReport),
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("identity error: {0}")]
    Identity(#[from] swarm_p2p::identity::IdentityError),
    #[error("library error: {0}")]
    Library(#[from] sqlx::Error),
    #[error("scan error: {0}")]
    Scan(#[from] swarm_media::scan::ScanError),
    #[error("p2p error: {0}")]
    P2p(#[from] swarm_p2p::endpoint::P2pError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("SWARM server error: {0}")]
    Stun(#[from] swarm_stun_client::StunClientError),
    #[error("token storage error: {0}")]
    TokenStore(#[from] swarm_stun_client::TokenStoreError),
    #[error("demo mode: background jobs such as metadata scraping are off")]
    DemoMode,
    #[error("a scrape is already running")]
    ScrapeInProgress,
    #[error("scrape error: {0}")]
    Scrape(#[from] ScrapeOneError),
    #[error("no library entry with that key")]
    EntryNotFound,
    #[error("at least one media root is required")]
    NoMediaRoots,
    #[error("no media root labeled \"{0}\" exists")]
    MediaRootNotFound(String),
    #[error("refusing to delete unsafe asset path \"{0}\"")]
    UnsafeAssetPath(String),
}

impl ServerCore {
    /// Establish identity, open the library, start serving peers, and
    /// restore any previously-established STUN link — all synchronously.
    /// The initial library scan is spawned in the background rather than
    /// awaited here: a real user's library can be tens of thousands of
    /// files on a network share, taking many minutes to walk, and every
    /// Tauri command touches this same `Arc<ServerCore>` — awaiting the scan
    /// inline meant the very first command after launch (and, since the GUI
    /// builds this core lazily behind a `OnceCell`, therefore *every*
    /// command from *every* tab) blocked on the entire scan before the app
    /// could respond to anything at all. Callers that specifically need the
    /// initial scan's result (mainly tests) can await [`Self::wait_for_scan`].
    pub async fn start(config: ServerConfig) -> Result<Arc<Self>, ServerError> {
        Self::start_with_local_credits_detection(config, true).await
    }

    /// Starts with explicit demo mode (see [`demo_mode`]): `SWARM_DEMO_MODE`
    /// in the environment also turns it on. The desktop app passes its
    /// settings-file flag here.
    pub async fn start_with_demo_mode(
        config: ServerConfig,
        local_credits_detection_enabled: bool,
        demo_mode: bool,
    ) -> Result<Arc<Self>, ServerError> {
        Self::start_inner(
            config,
            local_credits_detection_enabled,
            demo_mode,
            RouterPortPolicy::default(),
        )
        .await
    }

    /// Starts with a simulated home router, for tests.
    pub async fn start_with_router(
        config: ServerConfig,
        demo_mode: bool,
        router: RouterPortPolicy,
    ) -> Result<Arc<Self>, ServerError> {
        Self::start_inner(config, true, demo_mode, router).await
    }

    /// Starts the credits worker with the saved preference before it can claim work.
    pub async fn start_with_local_credits_detection(
        config: ServerConfig,
        local_credits_detection_enabled: bool,
    ) -> Result<Arc<Self>, ServerError> {
        Self::start_with_demo_mode(config, local_credits_detection_enabled, false).await
    }

    async fn start_inner(
        config: ServerConfig,
        local_credits_detection_enabled: bool,
        demo_mode: bool,
        router_policy: RouterPortPolicy,
    ) -> Result<Arc<Self>, ServerError> {
        let demo_mode = demo_mode || demo_mode::env_enabled();
        // Background queues that compete with streaming never start in demo mode.
        let local_credits_detection_enabled = local_credits_detection_enabled && !demo_mode;
        let configured_managed_url = config
            .managed_rendezvous_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.trim_end_matches('/').to_string());
        std::fs::create_dir_all(&config.data_dir)?;
        let identity = swarm_p2p::identity::ensure_identity(&config.data_dir)?;
        // Deliberately non-fatal, unlike the QUIC identity above: this CA
        // only backs the secondary HTTP-only-client TLS surface (see
        // swarm_p2p::http_tls's doc comment), and a failure here must never
        // take down QUIC/LAN connectivity for every other client. The
        // plain-HTTP listener still starts either way; only the TLS one is
        // skipped.
        let http_ca = match swarm_p2p::http_tls::ensure_http_ca(&config.data_dir.join("http_ca"))
        {
            Ok(ca) => Some(Arc::new(ca)),
            Err(err) => {
                tracing::warn!(
                    %err,
                    "could not establish the HTTP media TLS CA; only the plain-HTTP media surface will be available"
                );
                None
            }
        };
        let library = Arc::new(
            Library::open(
                config
                    .data_dir
                    .join("library.sqlite")
                    .to_str()
                    .unwrap_or_default(),
            )
            .await?,
        );
        let state_db = Arc::new(state_db::StateDb::open(&config.data_dir).await?);
        let media_roots = SharedRootResolver::new(RootResolver::new(config.media_roots));

        let static_fingerprints: Vec<String> = config
            .allowed_fingerprints
            .iter()
            .map(|f| f.trim().to_lowercase())
            .collect();
        let allowed = AllowedPeers::new();
        let local_peers = state_db.local_peers().await?;
        let local_fingerprints = local_peers.iter().map(|peer| peer.fingerprint.clone());
        allowed.replace(
            static_fingerprints
                .iter()
                .cloned()
                .chain(local_fingerprints),
        );
        let (serving, serving_rx) = watch::channel(true);
        let (approvals_changed, approvals_rx) = watch::channel(0);
        let arrivals = broadcast::Sender::new(64);
        let endpoint = swarm_p2p::endpoint::listen(config.bind, &identity, allowed.clone())?;
        let listen_addr = endpoint.local_addr()?;
        let lan_service = lan::LanService::start(
            lan::Claim {
                fingerprint: identity.fingerprint.clone(),
                claimed_at_ms: server_move::journal::claimed_at_ms(&config.data_dir),
            },
            listen_addr,
            allowed.clone(),
            Arc::clone(&state_db),
            // The *configured* port, not http_media's actual bound one —
            // http_media::start() hasn't run yet at this point in start(),
            // but for every real deployment (never ":0") the two are the
            // same value anyway, and advertising it doesn't need to block
            // on the listener actually being up.
            config.http_media_bind.port(),
            // Same reasoning, and `None` when TLS is disabled (or its CA
            // failed above) so nothing advertises a port nothing is
            // actually listening on.
            http_ca
                .as_ref()
                .and_then(|_| config.http_media_tls_bind.map(|addr| addr.port())),
            serving_rx.clone(),
            !demo_mode,
        )
        .await?;

        // Seed the streaming budget from the last real measurement (if
        // any) right at construction, so a restart doesn't fall back to
        // the static default for a full probe interval before its first
        // tick completes — see bandwidth.rs.
        let mut transcode_config = transcode_config_from_env(&config.data_dir);
        if let Some(measured_bps) = state_db.latest_bandwidth_measurement().await? {
            transcode_config.max_upload_bps = measured_bps;
        }
        // Transcoding competes with streaming on the small demo VM: demo
        // content is published direct-playable, and anything else is refused
        // (TranscodeError::Disabled) instead of starting FFmpeg.
        if demo_mode {
            transcode_config.enabled = false;
        }
        let ffmpeg_path = transcode_config.ffmpeg_path.clone();
        let credits_ffmpeg = ffmpeg_path.clone();
        let service = Arc::new(MediaService::with_roots_and_artwork_cache(
            Arc::clone(&library),
            media_roots.clone(),
            transcode_config,
            config.data_dir.join("artwork-cache"),
        ));
        service.set_demo_mode(demo_mode);
        service.replace_client_names(
            local_peers
                .into_iter()
                .map(|peer| (peer.fingerprint, peer.name)),
        );
        tokio::spawn(gated_accept_loop(
            endpoint,
            Arc::clone(&service),
            serving_rx.clone(),
            ApprovalWatch::new(allowed.clone(), approvals_rx),
            arrivals.clone(),
        ));
        tokio::spawn(bandwidth::run_periodic_probe(
            Arc::clone(&state_db),
            Arc::clone(service.transcode_manager()),
            bandwidth::interval_from_env(),
        ));
        // Always on, like the QUIC listener above — not gated behind a
        // settings toggle the way MCP is. See http_media.rs's module doc
        // comment for why it gets its own port rather than sharing bind's.
        let http_media_tls = match (&http_ca, config.http_media_tls_bind) {
            (Some(ca), Some(tls_bind)) => Some(http_media::HttpMediaTlsConfig {
                bind: tls_bind,
                ca: Arc::clone(ca),
                // The SANs a client at home might connect through. `detect_local_ipv4` is the same
                // zero-packet route-table probe `lan.rs`'s mDNS
                // advertisement already trusts for this server's LAN
                // address; loopback/localhost cover same-machine testing.
                sans: vec![
                    "127.0.0.1".to_string(),
                    "localhost".to_string(),
                    swarm_p2p::local_addr::detect_local_ipv4().to_string(),
                ],
            }),
            _ => None,
        };
        let (link_status, link_status_rx) = watch::channel(SwarmLinkStatus::not_linked());
        let roku_https = roku_https::Remote::new(
            router_policy.roku_port,
            RouterPort::start_roku_https(
                router_port_nonce(&config.data_dir, &identity, "roku-https")?,
                router_policy.clone(),
                serving_rx.clone(),
                link_status_rx.clone(),
            ),
        );
        let router_port = {
            let service = Arc::clone(&service);
            RouterPort::start(
                listen_addr.port(),
                router_port_nonce(&config.data_dir, &identity, "router-port")?,
                router_policy,
                serving_rx.clone(),
                link_status_rx.clone(),
                move |router| service.set_router_address(router),
            )
        };
        let http_media = http_media::start(
            Arc::clone(&service),
            Arc::clone(&state_db),
            config.http_media_bind,
            http_media_tls,
            link_status_rx,
            serving_rx,
            (!demo_mode).then(|| allowed.clone()),
            identity.fingerprint.clone(),
        )
        .await?;
        // Startup always schedules an initial scan below. Start in the active
        // state so the transcription task cannot win the spawn race and load
        // Whisper before that scan has acquired its serialization lock.
        let scan_active = Arc::new(AtomicBool::new(true));
        let transcription = TranscriptionManager::start(
            Arc::clone(&library),
            media_roots.clone(),
            Arc::clone(service.transcode_manager()),
            Arc::clone(&scan_active),
            &config.data_dir,
            ffmpeg_path,
        )
        .await?;
        let credits_detection = CreditsDetectionManager::start_with_enabled(
            Arc::clone(&library),
            media_roots.clone(),
            Arc::clone(service.transcode_manager()),
            Arc::clone(&scan_active),
            &config.data_dir,
            credits_ffmpeg,
            local_credits_detection_enabled,
        )
        .await?;

        let transcode_activity = TranscodeActivityMeter::start(
            Arc::downgrade(service.transcode_manager()),
            Arc::downgrade(&transcription),
        );

        let core = Arc::new(Self {
            identity,
            library,
            media_roots,
            allowed,
            listen_addr,
            http_media_addr: http_media.local_addr,
            http_media_tls_addr: http_media.tls_local_addr,
            http_ca,
            service,
            recent_peers: Default::default(),
            peer_activations: Default::default(),
            transcription,
            credits_detection,
            transcode_activity,
            data_dir: config.data_dir,
            state_db,
            lan_service,
            http_media,
            platform: platform::Platform::new(),
            static_fingerprints,
            token_store_mode: config.token_store_mode,
            stun: Mutex::new(None),
            account_token: std::sync::Mutex::new(None),
            account_claimed: std::sync::Mutex::new(None),
            last_lan_report: std::sync::Mutex::new(None),
            configured_managed_url,
            link_status,
            link_policy: LinkPolicy::from_env(),
            link_wake: Arc::new(Notify::new()),
            signaling_generation: AtomicU64::new(0),
            signaling_alive: AtomicBool::new(false),
            signaling_cancel: watch::channel(0).0,
            signaling_commit: std::sync::Mutex::new(()),
            signaling_error: std::sync::Mutex::new(None),
            roster_loop_started: AtomicBool::new(false),
            link_op: Mutex::new(()),
            retry_now: AtomicBool::new(false),
            scraping: AtomicBool::new(false),
            scan_lock: Arc::default(),
            scan_active,
            scan_status: tokio::sync::watch::Sender::new(ScanState::NotStarted),
            initial_scan_result: tokio::sync::watch::Sender::new(None),
            scan_progress: tokio::sync::watch::Sender::new(None),
            comprehensive_check: AtomicBool::new(config.scan_options.comprehensive_check),
            scan_music_tracks: AtomicBool::new(config.scan_options.scan_music_tracks),
            serving,
            demo_mode,
            demo_public_url: std::sync::OnceLock::new(),
            router_port,
            roku_https,
            arrivals,
            approvals_changed,
            serving_hold: std::sync::Mutex::new(None),
        });
        if !demo_mode {
            core.http_media.set_core(Arc::downgrade(&core));
            roku_https::keep(&core);
        }
        {
            // Record the first connection and final disconnect. Keep the
            // dashboard current even while a throttled write is pending.
            let db = Arc::clone(&core.state_db);
            let recent = Arc::clone(&core.recent_peers);
            core.service.set_peer_seen_hook(Arc::new(move |fingerprint: String| {
                if !recent.record(&fingerprint) {
                    return;
                }
                let db = Arc::clone(&db);
                tokio::spawn(async move {
                    if let Err(err) = db.touch_local_peer(&fingerprint).await {
                        tracing::debug!(%err, "could not record TV activity");
                    }
                });
            }));
        }
        if !demo_mode {
            let weak = Arc::downgrade(&core);
            core.service.set_peer_activation(Box::new(move |fingerprint, code| {
                let core = weak.upgrade();
                Box::pin(async move {
                    let Some(core) = core else { return 503 };
                    // In its own task: a device that hangs up must not stop an
                    // approval halfway, with a removal slipping in between.
                    tokio::spawn(async move {
                        core.approve_home_peer(&fingerprint, code.as_deref()).await
                    })
                    .await
                    .unwrap_or(503)
                })
            }));
        }
        // First attempt runs inline so a working link is in place by the time
        // `start` returns. A failure here is no longer final: the supervisor
        // keeps retrying and also notices later network changes.
        core.load_swarm_dependents().await;
        core.load_cached_remote_roster().await;
        if tokio::time::timeout(core.link_policy.startup_wait, core.connect_link())
            .await
            .is_err()
        {
            // Every GUI command waits on the core, so a service that does not
            // answer (a black-holed address takes minutes to time out) must
            // not hold startup. The supervisor carries on in the background.
            core.note_link_failure(None, "the SWARM service did not answer in time");
        }
        core.spawn_connectivity_supervisor();
        platform::Platform::start(&core);

        // Mark Scanning synchronously, before returning, so a caller that
        // calls wait_for_scan() immediately after start() can never observe
        // the pre-scan NotStarted default and return early.
        core.scan_status.send_modify(|s| *s = ScanState::Scanning);
        // Forward the startup scan's own progress into `scan_progress` so a
        // freshly-launched dashboard has something to show besides "Loading…"
        // for however long the initial walk takes (issue #322) — a plain
        // mpsc/forwarder pair, same shape `gui.rs`'s `rescan` command uses to
        // relay the same event type to the webview, just terminating in a
        // watch channel here instead since this crate has no Tauri emitter.
        let (progress_tx, mut progress_rx) = mpsc::channel(64);
        let progress_core = Arc::clone(&core);
        tokio::spawn(async move {
            while let Some(event) = progress_rx.recv().await {
                progress_core.scan_progress.send_replace(Some(event));
            }
        });
        let scan_core = Arc::clone(&core);
        tokio::spawn(async move {
            let roots = scan_core.media_roots.roots();
            let result = match scan_core.run_scan(&roots, Some(progress_tx)).await {
                Ok(report) => {
                    tracing::info!(
                        added = report.added,
                        updated = report.updated,
                        removed = report.removed,
                        unchanged = report.unchanged,
                        "initial library scan complete"
                    );
                    match swarm_media::scrape::artwork::reconcile_references(
                        &scan_core.library,
                        &scan_core.media_roots,
                    )
                    .await
                    {
                        Ok(repaired) if repaired.recovered > 0 || repaired.cleared > 0 => {
                            tracing::info!(
                                recovered = repaired.recovered,
                                cleared = repaired.cleared,
                                "reconciled artwork references after initial scan"
                            );
                        }
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(%error, "could not reconcile artwork references after initial scan");
                        }
                    }
                    Ok(report)
                }
                Err(err) => {
                    tracing::error!(%err, "initial library scan failed");
                    Err(err.to_string())
                }
            };
            // Clear rather than leave the last "processed X of Y" frame
            // sitting there forever once `scanning` has already gone false.
            scan_core.scan_progress.send_replace(None);
            scan_core.initial_scan_result.send_replace(Some(result));
        });

        Ok(core)
    }

    /// Runs one full scan, serialized against every other scan on this core
    /// (initial, rescan, or a root change) via `scan_lock` — see the lock's
    /// doc comment on `Self` for why concurrent scans of the same root set
    /// would be unsafe, not just wasteful. Updates `scan_status` throughout.
    async fn run_scan(
        &self,
        roots: &[MediaRoot],
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
    ) -> Result<ScanReport, ServerError> {
        self.run_scan_inner(roots, progress_tx, None).await
    }

    async fn run_scan_inner(
        &self,
        roots: &[MediaRoot],
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<ScanReport, ServerError> {
        let _guard = self.scan_lock.lock().await;
        let _scan_activity = ScanActivityGuard::start(&self.scan_active);
        self.scan_status.send_modify(|s| *s = ScanState::Scanning);
        let options = self.scan_options();
        let result = match cancel {
            Some(cancel) => scan_roots_cancellable_with_options(
                &self.library,
                roots,
                progress_tx,
                cancel,
                options,
            )
            .await,
            None => scan_roots_with_options(&self.library, roots, progress_tx, options).await,
        };
        match result {
            Ok(report) => {
                // A scan's unchanged-file fast path deliberately avoids
                // rebuilding full records. Follow every successful scan
                // with the cheap, path-only repair so classifier changes
                // (especially typed-root show extras) take effect for an
                // existing catalog without requiring files to be touched or
                // a separate maintenance action.
                let classifications = self.library.reclassify_all(&self.media_roots).await?;
                if classifications.changed > 0 {
                    tracing::info!(
                        changed = classifications.changed,
                        "repaired path-derived library classifications"
                    );
                }
                self.scan_status
                    .send_modify(|s| *s = ScanState::Done(report.clone()));
                Ok(report)
            }
            Err(err) => {
                self.scan_status
                    .send_modify(|s| *s = ScanState::Failed(err.to_string()));
                Err(err.into())
            }
        }
    }

    /// Reconcile only named roots while preserving the current full root
    /// namespace. Used by network recovery so a returning SMB share does not
    /// force unrelated local roots to make another complete filesystem walk.
    ///
    /// `pause_transcription` controls whether this scoped scan sets
    /// `scan_active` (which pauses local transcription and surfaces "Paused
    /// while the media library is being scanned."). An automatic, unattended
    /// background rescan — the periodic library watch, or a share recovering
    /// from an outage — should never show the user a message implying a scan
    /// they didn't start is stuck; that pause is reserved for the initial
    /// scan and a scan the user explicitly asked for (repairing an SMB root).
    /// A flaky share can otherwise put one of these scoped scans in flight
    /// often enough to starve transcription almost entirely (#230).
    pub async fn rescan_roots_by_label(
        &self,
        labels: &[String],
        pause_transcription: bool,
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
    ) -> Result<ScanReport, ServerError> {
        self.rescan_roots_by_label_with_options(
            labels,
            pause_transcription,
            progress_tx,
            self.scan_options(),
        )
        .await
    }

    /// Rescan roots after the reviewed AI reorganization has moved files.
    /// Reorganization supports music independently of the normal catalog
    /// music-scan preference, so its reconciliation pass must include music
    /// or the filesystem move would succeed while the old path-derived rows
    /// remain stale and playback would 404.
    pub async fn rescan_roots_by_label_for_reorganization(
        &self,
        labels: &[String],
        pause_transcription: bool,
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
    ) -> Result<ScanReport, ServerError> {
        let options = scan_options_for_reorganization(self.scan_options());
        self.rescan_roots_by_label_with_options(labels, pause_transcription, progress_tx, options)
            .await
    }

    async fn rescan_roots_by_label_with_options(
        &self,
        labels: &[String],
        pause_transcription: bool,
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
        options: ScanOptions,
    ) -> Result<ScanReport, ServerError> {
        let all_roots = self.media_roots.roots();
        let requested = labels.iter().map(String::as_str).collect::<HashSet<_>>();
        let selected = all_roots
            .iter()
            .filter(|root| requested.contains(root.label.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if let Some(missing) = labels
            .iter()
            .find(|label| !selected.iter().any(|root| root.label == label.as_str()))
        {
            return Err(ServerError::MediaRootNotFound(missing.clone()));
        }
        if selected.is_empty() {
            return Err(ServerError::NoMediaRoots);
        }

        let _guard = self.scan_lock.lock().await;
        let _scan_activity =
            pause_transcription.then(|| ScanActivityGuard::start(&self.scan_active));
        self.scan_status
            .send_modify(|state| *state = ScanState::Scanning);
        match scan_roots_scoped_with_options(
            &self.library,
            &selected,
            all_roots.len() > 1,
            progress_tx,
            options,
        )
        .await
        {
            Ok(report) => {
                self.scan_status
                    .send_modify(|state| *state = ScanState::Done(report.clone()));
                Ok(report)
            }
            Err(error) => {
                self.scan_status
                    .send_modify(|state| *state = ScanState::Failed(error.to_string()));
                Err(error.into())
            }
        }
    }

    /// Makes catalog rows hidden as unavailable (for example by an SMB outage
    /// during playback) visible again as soon as their file reads again.
    /// Only rows whose file is a readable regular file are restored, so this
    /// never resurrects a genuinely removed title. It is a cheap, targeted
    /// pass over the hidden rows only: a full rescan of a large share can
    /// take minutes, and without this the title stays hidden until it
    /// finishes. Returns how many rows were restored.
    pub async fn restore_reachable_unavailable_entries(&self) -> sqlx::Result<usize> {
        let paths = self.library.unavailable_relative_paths().await?;
        if paths.is_empty() {
            return Ok(0);
        }
        let roots = self.media_roots.clone();
        let readable = tokio::task::spawn_blocking(move || {
            paths
                .into_iter()
                .filter(|path| roots.resolve_existing(path).is_file())
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut restored = 0usize;
        for path in readable {
            if self.library.restore_available_by_path(&path).await? {
                restored += 1;
            }
        }
        Ok(restored)
    }

    /// The current/last scan outcome — see [`ScanState`].
    pub fn scan_status(&self) -> ScanState {
        self.scan_status.borrow().clone()
    }

    /// Blocks until the current or next scan to complete (or fail) finishes,
    /// returning its report. Mainly for tests that need deterministic
    /// post-scan assertions — regular callers should just read whatever the
    /// library currently has via `scan_status()`/`library.list()` and let it
    /// catch up live, the same way the scrape-progress UI already does.
    pub async fn wait_for_scan(&self) -> Result<ScanReport, String> {
        let mut rx = self.scan_status.subscribe();
        loop {
            match &*rx.borrow() {
                ScanState::Done(report) => return Ok(report.clone()),
                ScanState::Failed(err) => return Err(err.clone()),
                ScanState::NotStarted | ScanState::Scanning => {}
            }
            rx.changed()
                .await
                .expect("ServerCore dropped its own scan_status sender");
        }
    }

    /// Live progress of the startup scan — see [`ServerStatus::scan_progress`].
    pub fn scan_progress(&self) -> Option<ScanProgressEvent> {
        self.scan_progress.borrow().clone()
    }

    /// True only while the one startup scan is still running. This is
    /// separate from `scan_status`, which also represents later automatic
    /// and manual scans and therefore cannot identify reusable startup work.
    pub fn initial_scan_pending(&self) -> bool {
        self.initial_scan_result.borrow().is_none()
    }

    async fn join_initial_scan_if_pending(
        &self,
        cancel: &AtomicBool,
    ) -> Result<Option<ScanReport>, ServerError> {
        let mut result_rx = self.initial_scan_result.subscribe();
        if result_rx.borrow().is_some() {
            return Ok(None);
        }

        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(swarm_media::scan::ScanError::Cancelled.into());
            }
            tokio::select! {
                changed = result_rx.changed() => {
                    if changed.is_err() {
                        return Ok(None);
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
            }
            if let Some(result) = result_rx.borrow().clone() {
                // A failed startup attempt should not consume the user's
                // explicit retry; fall through to a fresh cancellable scan.
                return Ok(result.ok());
            }
        }
    }

    pub async fn rescan(
        &self,
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
    ) -> Result<ScanReport, ServerError> {
        let roots = self.media_roots.roots();
        self.run_scan(&roots, progress_tx).await
    }

    fn scan_options(&self) -> ScanOptions {
        ScanOptions {
            comprehensive_check: self.comprehensive_check.load(Ordering::Acquire),
            scan_music_tracks: self.scan_music_tracks.load(Ordering::Acquire),
        }
    }

    pub fn set_comprehensive_check(&self, enabled: bool) {
        self.comprehensive_check.store(enabled, Ordering::Release);
    }

    pub fn set_scan_music_tracks(&self, enabled: bool) {
        self.scan_music_tracks.store(enabled, Ordering::Release);
    }

    /// Manual full scan with cooperative cancellation. The ordinary
    /// background and root-management scans intentionally remain
    /// non-cancellable; this is reserved for a user-owned maintenance run.
    pub async fn rescan_cancellable(
        &self,
        progress_tx: Option<mpsc::Sender<ScanProgressEvent>>,
        cancel: Arc<AtomicBool>,
    ) -> Result<ScanReport, ServerError> {
        if let Some(report) = self.join_initial_scan_if_pending(&cancel).await? {
            return Ok(report);
        }
        let roots = self.media_roots.roots();
        self.run_scan_inner(&roots, progress_tx, Some(cancel)).await
    }

    /// Permanently delete one asset and every server-managed file attached
    /// to it. The scan lock prevents an overlapping reconciliation from
    /// rediscovering the file between filesystem and catalog deletion.
    /// Shared artwork is retained until its final referencing entry is
    /// deleted; entry-specific thumbnail cache files are never shared.
    pub async fn delete_asset(&self, entry_key: &str) -> Result<DeleteAssetReport, ServerError> {
        let _guard = self.scan_lock.lock().await;
        let manifest = self
            .library
            .asset_deletion_manifest(entry_key)
            .await?
            .ok_or(ServerError::EntryNotFound)?;
        let media_path = self.safe_media_path(&manifest.entry.relative_path)?;
        // Validate every database-sourced media-root path before deleting
        // the primary file. A corrupt/stale artwork path must never leave a
        // still-catalogued entry whose media file is already gone.
        let artwork_paths = manifest
            .artwork_paths
            .iter()
            .map(|path| self.safe_media_path(path))
            .collect::<Result<Vec<_>, _>>()?;
        let unshared_artwork_paths = manifest
            .unshared_artwork_paths
            .iter()
            .map(|path| self.safe_media_path(path))
            .collect::<Result<Vec<_>, _>>()?;

        let mut removed_files = u64::from(remove_file_if_exists(&media_path).await?);
        let mut cleanup_warnings = Vec::new();

        for track in &manifest.subtitle_tracks {
            let subtitle_path = PathBuf::from(&track.file_path);
            if !self.subtitle_path_is_managed(entry_key, &media_path, &subtitle_path) {
                cleanup_warnings.push(format!(
                    "Skipped unrecognized subtitle path: {}",
                    subtitle_path.display()
                ));
                continue;
            }
            match remove_file_if_exists(&subtitle_path).await {
                Ok(removed) => removed_files += u64::from(removed),
                Err(error) => cleanup_warnings.push(format!(
                    "Could not delete subtitle {}: {error}",
                    subtitle_path.display()
                )),
            }
        }

        let mut thumbnail_dirs = HashSet::new();
        for artwork_path in &artwork_paths {
            if let Some(parent) = artwork_path.parent() {
                thumbnail_dirs.insert(parent.join(".swarm-thumbnails"));
            }
        }
        for directory in &thumbnail_dirs {
            match remove_entry_thumbnails(directory, entry_key).await {
                Ok(count) => removed_files += count,
                Err(error) => cleanup_warnings.push(format!(
                    "Could not clean artwork thumbnails in {}: {error}",
                    directory.display()
                )),
            }
        }

        let mut artwork_dirs = HashSet::new();
        for artwork_path in &unshared_artwork_paths {
            if let Some(parent) = artwork_path.parent() {
                artwork_dirs.insert(parent.to_path_buf());
            }
            match remove_file_if_exists(artwork_path).await {
                Ok(removed) => removed_files += u64::from(removed),
                Err(error) => cleanup_warnings.push(format!(
                    "Could not delete artwork {}: {error}",
                    artwork_path.display()
                )),
            }
        }

        // These cache/images folders are server-created. Remove them only
        // when empty; a non-empty directory necessarily still belongs to a
        // sibling asset and is left untouched.
        for directory in thumbnail_dirs.into_iter().chain(artwork_dirs) {
            match tokio::fs::remove_dir(&directory).await {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(error) => cleanup_warnings.push(format!(
                    "Could not remove empty asset folder {}: {error}",
                    directory.display()
                )),
            }
        }

        self.library
            .remove_by_path(&manifest.entry.relative_path)
            .await?;
        Ok(DeleteAssetReport {
            removed_files,
            cleanup_warnings,
        })
    }

    fn safe_media_path(&self, relative_path: &str) -> Result<PathBuf, ServerError> {
        let (root, under_root) = self.media_roots.split(relative_path);
        let relative = Path::new(&under_root);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(ServerError::UnsafeAssetPath(relative_path.to_string()));
        }
        Ok(root.join(relative))
    }

    fn subtitle_path_is_managed(&self, entry_key: &str, media_path: &Path, path: &Path) -> bool {
        if path == transcription::whisper_subtitle_path(media_path) {
            return true;
        }
        let managed_dir = self.data_dir.join("subtitles");
        if path.parent() == Some(managed_dir.as_path())
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&format!("{entry_key}-")))
        {
            return true;
        }
        // A side-loaded (`source = "external"`) subtitle sidecar the scan
        // matched to this entry: a recognized subtitle file sitting in the
        // media file's own directory or a `Subs/` subfolder beneath it.
        // `media_path` is already root-validated, so anything under its
        // parent is inside a media root too.
        if let Some(media_dir) = media_path.parent() {
            let under_media_dir = path.starts_with(media_dir)
                && path.components().all(|component| {
                    matches!(
                        component,
                        Component::Normal(_) | Component::RootDir | Component::Prefix(_)
                    )
                });
            if under_media_dir
                && path
                    .to_str()
                    .and_then(swarm_media::subtitles::subtitle_extension)
                    .is_some()
            {
                return true;
            }
        }
        false
    }

    /// Live-swap the configured media roots and immediately reconcile the
    /// library against them — no restart required. Shared by every caller
    /// (`ServerCore`'s scan/scrape paths and `MediaService`'s P2P
    /// serving/artwork paths) all observe the new roots on their very next
    /// call, since they hold clones of the same [`SharedRootResolver`]
    /// handle rather than independent copies.
    ///
    /// Reconciliation reuses [`scan_roots`] unchanged: it snapshots every
    /// currently-known entry, walks only the roots passed in, and removes
    /// anything not seen during that walk. Pointing it at a different root
    /// set than the one that produced the current library state therefore
    /// already does the right thing — entries from a removed root are found
    /// nowhere during the walk and get removed exactly like a deleted file
    /// would, with no special-cased "root disappeared" handling needed.
    pub async fn update_media_roots(
        &self,
        roots: Vec<MediaRoot>,
    ) -> Result<ScanReport, ServerError> {
        if roots.is_empty() {
            return Err(ServerError::NoMediaRoots);
        }
        self.media_roots.replace(roots.clone());
        self.run_scan(&roots, None).await
    }

    pub async fn status(&self) -> Result<ServerStatus, ServerError> {
        // From the shared catalog cache: the dashboard polls this, and a
        // whole-table COUNT(*) per poll competed with TV requests for the pool.
        let (thumbprint, entry_count) = self.library.catalog_summary().await?;
        Ok(ServerStatus {
            fingerprint: self.identity.fingerprint.clone(),
            media_roots: self
                .media_roots
                .roots()
                .iter()
                .map(|root| format!("{}: {}", root.label, root.path.display()))
                .collect(),
            listen_addr: self.listen_addr.to_string(),
            entry_count,
            thumbprint,
            streaming_upload_budget_bps: self.service.transcode_manager().usable_upload_bps(),
            streaming_upload_budget_enabled: self
                .service
                .transcode_manager()
                .upload_budget_enabled(),
            active_playback_sessions: self.active_playback_sessions(),
            scanning: matches!(&*self.scan_status.borrow(), ScanState::Scanning),
            scan_progress: self.scan_progress(),
            demo_mode: self.demo_mode,
        })
    }

    /// How many clients are actively streaming/transcoding for the Metrics tab.
    pub fn active_playback_sessions(&self) -> usize {
        self.service.transcode_manager().active_sessions()
    }

    /// Up to the last 60 minutes of real streaming-bandwidth samples, one
    /// per 5-second bucket — see `swarm_media::bandwidth` — for the Metrics
    /// tab's live graph and "current" panel.
    pub fn bandwidth_history(&self) -> Vec<BandwidthSample> {
        self.service.bandwidth_meter().history()
    }

    /// Up to the last 60 minutes of transcoding/subtitle activity samples,
    /// one per 5-second bucket — see `crate::transcode_activity` — for the
    /// Metrics tab's live "Transcoding" graph.
    pub fn transcode_activity_history(&self) -> Vec<TranscodeActivitySample> {
        self.transcode_activity.history()
    }

    pub fn ffmpeg_path(&self) -> &Path {
        self.service.transcode_manager().ffmpeg_path()
    }

    /// Fingerprint of this server's HTTP-media TLS CA (`swarm_p2p::http_tls`
    /// — deliberately not the QUIC peer identity fingerprint), for
    /// dashboard/diagnostic display. `None` when the TLS listener never
    /// started (CA generation failed, or `http_media_tls_bind` was `None`).
    pub fn http_ca_fingerprint(&self) -> Option<&str> {
        self.http_ca.as_deref().map(|ca| ca.fingerprint.as_str())
    }

    pub async fn artwork_cache_snapshot(&self) -> swarm_media::artwork_cache::ArtworkCacheSnapshot {
        self.service.artwork_cache_snapshot().await
    }

    /// Starts the listener behind the public demo server's HTTPS front end,
    /// for TVs that cannot use QUIC (Roku). It only browses and plays, treats
    /// every caller as remote, and accepts a bearer token only while the
    /// token's SHA-256 is a client on the synced demo roster. `public_url` is
    /// the front end's `https://` address, published so those TVs can find it.
    ///
    /// Demo mode only, and loopback only: the front end is what faces the
    /// internet. Returns the bound address.
    pub async fn start_demo_https_backend(
        &self,
        bind: SocketAddr,
        public_url: &str,
    ) -> Result<SocketAddr, String> {
        if !self.demo_mode {
            return Err("the public demo backend needs demo mode".into());
        }
        if !bind.ip().is_loopback() {
            return Err("the public demo backend listens on loopback only".into());
        }
        let public_url = demo_mode::https_origin(public_url)
            .ok_or("the public demo address must look like https://host.example")?;
        if self.demo_public_url.get().is_some() {
            return Err("the public demo backend is already running".into());
        }
        let local_addr = self
            .http_media
            .start_demo_backend(bind, self.allowed.clone())
            .await
            .map_err(|error| error.to_string())?;
        let _ = self.demo_public_url.set(public_url);
        Ok(local_addr)
    }

    /// Whether this server is the hidden public demo (see [`demo_mode`]).
    pub fn is_demo_mode(&self) -> bool {
        self.demo_mode
    }

    /// Enables or pauses the durable local subtitle worker. Pausing is
    /// cooperative and preserves every completed ten-minute segment.
    pub fn set_local_transcription_enabled(&self, enabled: bool) {
        self.transcription.set_enabled(enabled && !self.demo_mode);
    }

    pub fn set_transcription_pause_while_streaming(&self, enabled: bool) {
        self.transcription.set_pause_while_streaming(enabled);
    }

    /// Bulk-generation preference: skip a movie/episode that already has any
    /// subtitle track instead of (re)generating one for it.
    pub fn set_transcription_skip_if_subtitles_exist(&self, enabled: bool) {
        self.transcription.set_skip_if_subtitles_exist(enabled);
    }

    pub async fn transcription_status(&self) -> Result<TranscriptionStatus, ServerError> {
        Ok(self.transcription.status().await?)
    }

    pub async fn credits_detection_status(&self) -> Result<CreditsDetectionStatus, ServerError> {
        Ok(self.credits_detection.status().await?)
    }

    pub fn set_local_credits_detection_enabled(&self, enabled: bool) {
        self.credits_detection.set_enabled(enabled && !self.demo_mode);
    }

    /// Targeted, user-triggered subtitle generation for one movie/episode —
    /// jumps the queue and (re)generates regardless of the bulk
    /// skip-if-exists preference or a previously completed job.
    pub async fn generate_subtitles_for_entry(&self, entry_key: &str) -> Result<(), String> {
        if self.demo_mode {
            return Err(demo_mode::BACKGROUND_JOBS_OFF.to_string());
        }
        self.transcription.enqueue_entry(entry_key).await
    }

    /// Download one subtitle from OpenSubtitles and register it in the same
    /// durable playback catalog used by generated subtitles.
    pub async fn download_subtitle(
        &self,
        api_key: &str,
        entry_key: &str,
        language: &str,
    ) -> Result<swarm_media::store::SubtitleRecord, String> {
        subtitle_download::download(&self.library, &self.data_dir, api_key, entry_key, language)
            .await
    }

    /// Live preference used by the desktop app. LAN connections always
    /// bypass the budget in `swarm_media::serve`, even when this is true.
    pub fn set_streaming_upload_budget_enabled(&self, enabled: bool) {
        self.service
            .transcode_manager()
            .set_upload_budget_enabled(enabled);
    }

    /// Live operator override for which H.264 encoder transcodes use.
    pub fn set_video_encoder_mode(&self, mode: swarm_media::transcode::VideoEncoderMode) {
        self.service.transcode_manager().set_video_encoder_mode(mode);
    }

    /// Live server-imposed cap on transcode output height (`0` = no cap).
    pub fn set_max_transcode_height(&self, height: u32) {
        self.service
            .transcode_manager()
            .set_max_transcode_height(height);
    }

    /// Live HLS segment length in seconds (clamped to >= 2). Affects sessions
    /// negotiated after the change.
    pub fn set_hls_segment_seconds(&self, seconds: u32) {
        self.service
            .transcode_manager()
            .set_hls_segment_seconds(seconds);
    }

    /// Live opt-in for the server-local artwork read-through cache.
    pub fn set_artwork_disk_cache_enabled(&self, enabled: bool) {
        self.service.set_artwork_disk_cache_enabled(enabled);
    }

    /// Points the adhoc TV-artwork-report refresh at the server's stored
    /// TMDb key (`None` disables provider re-scrapes; reports are still
    /// persisted for triage either way).
    pub fn set_adhoc_scrape_config(&self, config: Option<ScrapeConfig>) {
        // No provider lookups in demo mode (TV problem reports are refused anyway).
        self.service
            .set_adhoc_scrape_config(config.filter(|_| !self.demo_mode));
    }

    /// Scrape metadata/artwork for entries that don't have any yet. Rejects
    /// a concurrent call rather than racing two bulk jobs against the same
    /// library (the Drone's module-level-lock discipline). `progress_tx`,
    /// when given, receives one [`ScrapeProgressEvent`] per entry as it
    /// completes — entirely optional so this method still works exactly as
    /// before for any caller that doesn't need live updates.
    /// `force`: re-scrape and overwrite every entry, not just ones missing a
    /// scrape result — the UI's "redownload / override existing" checkbox.
    pub async fn run_scrape(
        &self,
        config: ScrapeConfig,
        progress_tx: Option<mpsc::UnboundedSender<ScrapeProgressEvent>>,
        force: bool,
    ) -> Result<BulkScrapeReport, ServerError> {
        self.run_scrape_inner(config, progress_tx, force, Arc::new(AtomicBool::new(false)))
            .await
    }

    /// Cancellable bulk scrape used by the desktop library-maintenance
    /// workflow. Work already written remains valid; cancellation stops
    /// before the next entry or lyric lookup.
    pub async fn run_scrape_cancellable(
        &self,
        config: ScrapeConfig,
        progress_tx: Option<mpsc::UnboundedSender<ScrapeProgressEvent>>,
        force: bool,
        cancel: Arc<AtomicBool>,
    ) -> Result<BulkScrapeReport, ServerError> {
        self.run_scrape_inner(config, progress_tx, force, cancel)
            .await
    }

    async fn run_scrape_inner(
        &self,
        config: ScrapeConfig,
        progress_tx: Option<mpsc::UnboundedSender<ScrapeProgressEvent>>,
        force: bool,
        cancel: Arc<AtomicBool>,
    ) -> Result<BulkScrapeReport, ServerError> {
        if self.demo_mode {
            return Err(ServerError::DemoMode);
        }
        if self.scraping.swap(true, Ordering::AcqRel) {
            return Err(ServerError::ScrapeInProgress);
        }
        let result = run_bulk_scrape(
            &self.library,
            &self.media_roots,
            &config,
            &cancel,
            progress_tx,
            force,
        )
        .await;
        self.scraping.store(false, Ordering::Release);
        Ok(result?)
    }

    /// Pinpoint rescrape of one entry — unlike [`Self::run_scrape`], this
    /// succeeds even on an already-scraped entry (correcting a wrong match
    /// is the whole point) and is not gated by the bulk-scrape-in-progress
    /// guard, since it's a single targeted lookup rather than a library-wide
    /// job. `tmdb_override` is ignored for music entries (no TMDb concept
    /// there); a track rescrape always re-syncs its whole (artist, album)
    /// group, matching bulk behavior.
    pub async fn rescrape_entry(
        &self,
        entry_key: &str,
        config: ScrapeConfig,
        tmdb_override: Option<TmdbOverride>,
    ) -> Result<(), ServerError> {
        let entry = self
            .library
            .get(entry_key)
            .await?
            .ok_or(ServerError::EntryNotFound)?;
        match entry.kind {
            MediaKind::Track => {
                scrape_one_track(&self.library, &self.media_roots, &config, &entry).await?;
            }
            MediaKind::Movie | MediaKind::Episode => {
                scrape_one_video(
                    &self.library,
                    &self.media_roots,
                    &config,
                    &entry,
                    tmdb_override,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Refresh only album-level metadata and artwork for a representative
    /// track. Unlike `rescrape_entry`, this deliberately skips lyrics.
    pub async fn rescrape_album(
        &self,
        entry_key: &str,
        config: ScrapeConfig,
    ) -> Result<(), ServerError> {
        let entry = self
            .library
            .get(entry_key)
            .await?
            .ok_or(ServerError::EntryNotFound)?;
        if entry.kind != MediaKind::Track {
            return Err(ScrapeOneError::NotMusic.into());
        }
        scrape_one_album(&self.library, &self.media_roots, &config, &entry).await?;
        Ok(())
    }

    fn token_store(&self) -> Result<TokenStore, ServerError> {
        let fallback_path = self.data_dir.join("stun-token");
        match self.token_store_mode {
            TokenStoreMode::FileOnly => Ok(TokenStore::file_only(fallback_path)),
            TokenStoreMode::PreferKeyring => Ok(TokenStore::new(
                "swarm-server",
                &self.identity.fingerprint,
                fallback_path,
            )?),
        }
    }

    pub fn platform_registered(&self) -> bool {
        self.platform.registered()
    }

    /// Whether the owner lets the account website approve devices. `None`
    /// until this server is linked to an account.
    pub fn website_approval(&self) -> Option<bool> {
        self.platform.website_approval(self)
    }

    pub async fn set_website_approval(&self, enabled: bool) -> Result<(), &'static str> {
        self.platform.set_website_approval(self, enabled).await
    }

    pub async fn platform_enrollment_url(&self) -> Result<String, &'static str> {
        self.platform.enrollment_url(self).await
    }

    fn managed_claim_store(&self) -> Result<TokenStore, ServerError> {
        let fallback_path = self.data_dir.join("managed-swarm-claim");
        match self.token_store_mode {
            TokenStoreMode::FileOnly => Ok(TokenStore::file_only(fallback_path)),
            TokenStoreMode::PreferKeyring => Ok(TokenStore::new(
                "swarm-server-managed-owner",
                &self.identity.fingerprint,
                fallback_path,
            )?),
        }
    }

    /// Where approved devices on the same network find this server, for the
    /// roster. A Roku uses the HTTP port, every other client the peer port.
    fn home_address(&self) -> BTreeMap<String, String> {
        let peer_addr = swarm_p2p::local_addr::detect_local_addr(self.listen_addr.port());
        BTreeMap::from([
            ("peer_addr".to_string(), peer_addr.to_string()),
            ("http_media_port".to_string(), self.http_media_addr.port().to_string()),
            // A Roku asks this server to prove itself before it trusts it.
            ("http_media_proof".to_string(), "1".to_string()),
        ])
    }

    fn server_registration(&self, device_name: &str, machine_id: String) -> DeviceRegistration {
        let mut metadata = self.home_address();
        if let Some(url) = self.demo_public_url.get() {
            metadata.insert(demo_mode::HTTP_URL_METADATA.to_string(), url.clone());
        }
        DeviceRegistration {
            name: device_name.to_string(),
            device_type: DeviceType::Server,
            machine_id,
            cert_fingerprint: self.identity.fingerprint.clone(),
            platform: std::env::consts::OS.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            metadata,
        }
    }

    /// Idempotently creates or renews the private swarm this media server
    /// owns. The claim secret lives in a separate OS credential entry (or a
    /// 0600 fallback file), never in SQLite.
    pub async fn provision_managed_swarm(
        self: Arc<Self>,
        base_url: &str,
        device_name: &str,
    ) -> Result<SwarmSummary, ServerError> {
        let base_url = base_url.trim_end_matches('/').to_string();
        let claim_store = self.managed_claim_store()?;
        let existing = self.state_db.load_managed_swarm_identity().await?;
        let (mut identity, claim_token) = match existing {
            Some(identity) => {
                let claim = claim_store.load()?.ok_or_else(|| {
                    ServerError::Stun(swarm_stun_client::StunClientError::Decode(
                        "managed swarm identity exists but its owner credential is missing".into(),
                    ))
                })?;
                (identity, claim)
            }
            None => {
                let identity = ManagedSwarmIdentity {
                    // A snapshot address (a LAN IP, loopback) is used for this
                    // run but never remembered as the service's home; see
                    // `is_transient_address` for the incident this prevents.
                    // The identity itself (swarm id + owner claim) is what
                    // must persist, so a later run can renew the same swarm.
                    base_url: if is_transient_address(&base_url) {
                        String::new()
                    } else {
                        base_url.clone()
                    },
                    swarm_id: swarm_stun_client::random_token(),
                };
                let claim = swarm_stun_client::random_token();
                claim_store.save(&claim)?;
                self.state_db.save_managed_swarm_identity(&identity).await?;
                (identity, claim)
            }
        };
        let machine_id = swarm_stun_client::machine_id::ensure_machine_id(&self.data_dir)?;
        let registration = self.server_registration(device_name, machine_id);
        let client = StunClient::new(base_url.clone());
        let response = client
            .provision_managed_swarm(ProvisionManagedSwarmRequest {
                swarm_id: identity.swarm_id.clone(),
                claim_token,
                swarm_name: format!("{}'s SWARM", device_name.trim()),
                device: registration,
            })
            .await?;
        // The configured endpoint is authoritative, but persist it only
        // after the existing swarm id + owner claim have been accepted by
        // that endpoint. This lets a service survive a hostname/IP change
        // (notably DHCP after a desktop restart) without silently trusting
        // an address that did not prove it owns the same managed swarm.
        if !is_transient_address(&base_url) && identity.base_url.trim_end_matches('/') != base_url {
            identity.base_url = base_url.clone();
            self.state_db.save_managed_swarm_identity(&identity).await?;
        }
        let token_store = self.token_store()?;
        token_store.save(&response.access_token)?;
        let link = StunLinkRecord {
            base_url,
            device_id: response.device_id.clone(),
            swarms: vec![response.swarm.clone()],
        };
        // Same rule as the identity above: a snapshot address is live for this
        // run only. Saving it is what made an installed app dial a developer's
        // old LAN address on every launch.
        if !is_transient_address(&link.base_url) {
            self.state_db.save_stun_link(&link).await?;
        }
        self.establish_signaling(&link.base_url, &response.access_token, &link.device_id)
            .await;
        *self.stun.lock().await = Some(StunContext {
            client,
            token_store,
            access_token: response.access_token,
            link,
        });
        Arc::clone(&self).spawn_roster_sync_loop();
        // Deliberately no `link_wake` here: the supervisor calls this, and
        // waking itself from inside an attempt turns every attempt into an
        // immediate next one, bypassing backoff.
        self.sync_roster().await?;
        Ok(response.swarm)
    }

    /// Redeem a join code against a STUN server, persist the link + token,
    /// and start keeping `allowed` synced with the swarm roster.
    pub async fn register_with_stun(
        self: &Arc<Self>,
        base_url: &str,
        code: &str,
        device_name: &str,
    ) -> Result<SwarmSummary, ServerError> {
        // Serialized with the supervisor and the other link mutations: a
        // supervisor pass rebuilds the in-memory link from the saved record,
        // and racing that against a change in flight can drop what was just
        // added.
        let _op = self.link_op.lock().await;
        let machine_id = swarm_stun_client::machine_id::ensure_machine_id(&self.data_dir)?;
        // Submitted immediately so a client checking the roster right after
        // this server joins doesn't have to wait for the first periodic
        // sync tick to learn where to dial it — see sync_roster for the
        // ongoing refresh.
        let registration = self.server_registration(device_name, machine_id);
        let base_url = base_url.trim_end_matches('/').to_string();
        let client = StunClient::new(base_url.clone());
        let response = client.register_device(code, registration).await?;

        let token_store = self.token_store()?;
        token_store.save(&response.access_token)?;
        let link = StunLinkRecord {
            base_url,
            device_id: response.device_id.clone(),
            swarms: vec![response.swarm.clone()],
        };
        let link_url = link.base_url.clone();
        self.state_db.save_stun_link(&link).await?;

        self.establish_signaling(&link.base_url, &response.access_token, &link.device_id)
            .await;
        *self.stun.lock().await = Some(StunContext {
            client,
            token_store,
            access_token: response.access_token,
            link,
        });
        Arc::clone(self).spawn_roster_sync_loop();
        // Publish the outcome directly rather than waking the supervisor: it
        // would immediately redo the restore and roster sync this call is about
        // to finish, and a registration that did not fully come up (no
        // signaling) is retried on the supervisor's normal schedule anyway.
        self.finish_link_attempt(&link_url);
        self.sync_roster().await?;
        Ok(response.swarm)
    }

    /// The currently-linked STUN server and swarms, if any.
    pub async fn stun_link(&self) -> Option<StunLinkRecord> {
        self.stun.lock().await.as_ref().map(|ctx| ctx.link.clone())
    }

    /// One joined swarm's device roster — a straight passthrough to the STUN
    /// server's own view, for display in a GUI. Unlike `sync_roster`, this
    /// never touches `allowed`; it's read-only from this device's
    /// perspective.
    pub async fn swarm_devices(&self, swarm_id: &str) -> Result<SwarmDevicesResponse, ServerError> {
        let guard = self.stun.lock().await;
        let ctx = guard.as_ref().ok_or(ServerError::Stun(
            swarm_stun_client::StunClientError::Network("not linked to a SWARM server yet".into()),
        ))?;
        Ok(ctx
            .client
            .swarm_devices(&ctx.access_token, swarm_id)
            .await?)
    }

    pub async fn lookup_activation(&self, code: &str) -> Result<ActivationPreview, ServerError> {
        let guard = self.stun.lock().await;
        let ctx = guard.as_ref().ok_or(ServerError::Stun(
            swarm_stun_client::StunClientError::Network("not linked to a SWARM service yet".into()),
        ))?;
        Ok(ctx
            .client
            .lookup_activation(&ctx.access_token, code)
            .await?)
    }

    pub async fn approve_activation(
        &self,
        activation_id: &str,
    ) -> Result<ActivationStatusResponse, ServerError> {
        let guard = self.stun.lock().await;
        let ctx = guard.as_ref().ok_or(ServerError::Stun(
            swarm_stun_client::StunClientError::Network("not linked to a SWARM service yet".into()),
        ))?;
        let result = ctx
            .client
            .approve_activation(&ctx.access_token, activation_id)
            .await?;
        drop(guard);
        self.sync_roster().await?;
        Ok(result)
    }

    /// Approves the code of a Roku that is paired with this server already, so
    /// that it also works away from home. False when the code is not a Roku's.
    ///
    /// The owner approved one device, and its token crosses the home network in
    /// the clear. So it is good for one device on the service's list at a time,
    /// which has the name the owner knows, goes when the owner removes either
    /// of the two, and is announced.
    async fn approve_paired_roku(&self, code: &str, token_hash: &str) -> Result<bool, ServerError> {
        let asking = self.lookup_activation(code).await?;
        if asking.platform != "roku" || asking.cert_fingerprint.is_empty() {
            return Ok(false);
        }
        let link = self.stun.lock().await;
        let ctx = link.as_ref().ok_or_else(not_connected)?;
        // The owner may have removed it just now.
        let Some(name) = self.state_db.http_media_device_name(token_hash).await? else {
            return Ok(false);
        };
        let earlier = self.state_db.handed_over(token_hash).await?;
        let earlier = earlier.map(|device| device.fingerprint);
        if earlier.as_ref() != Some(&asking.cert_fingerprint) {
            if self.allowed.is_approved(&asking.cert_fingerprint) {
                // Somebody else's.
                return Ok(false);
            }
            if let Some(earlier) = &earlier {
                self.take_off_list(ctx, earlier, true).await?;
                self.allowed.revoke(earlier);
            }
        }
        // Noted first: whatever goes wrong from here on, it is never on the
        // list without the owner being able to tell where it came from.
        self.state_db
            .save_handed_over(token_hash, &asking.cert_fingerprint, &name)
            .await?;
        ctx.client
            .approve_activation(&ctx.access_token, &asking.activation_id)
            .await?;
        drop(link);
        let message = format!(
            "{name}, which you approved at home, can now connect from anywhere. If you don't \
             know this device, remove it in My Devices."
        );
        if let Err(error) = self
            .library
            .record_server_notification("success", "A Roku now works away from home", &message)
            .await
        {
            tracing::warn!(%error, "could not save the notification about a Roku");
        }
        self.sync_roster().await?;
        Ok(true)
    }

    /// Manually trigger a roster re-sync (a GUI "Resync" button, or a test
    /// that doesn't want to wait for `ROSTER_SYNC_INTERVAL`). Also runs on
    /// that fixed schedule automatically while linked. Returns the number of
    /// distinct peer fingerprints now allowed.
    pub async fn resync(&self) -> Result<usize, ServerError> {
        self.sync_roster().await
    }

    /// Approves the short-lived code displayed by a TV on this LAN. The
    /// pending request is bound to that TV's certificate fingerprint; once
    /// approved, future mTLS reconnects do not require another code.
    pub async fn approve_lan_pairing(
        &self,
        code: &str,
    ) -> Result<lan::LanPairingApproval, lan::LanPairingError> {
        let approval = self.lan_service.approve_pairing_code(code).await?;
        self.service
            .set_client_name(approval.fingerprint.clone(), approval.name.clone());
        Ok(approval)
    }

    pub async fn local_peers(&self) -> Result<Vec<LocalPeerRecord>, ServerError> {
        Ok(self.state_db.local_peers().await?)
    }

    /// The same `MediaService`/`TranscodeManager` instance the QUIC accept
    /// loop drives — used by `http_media.rs` so an HTTP-served session
    /// shares one accounting system with QUIC-served ones, not a duplicate.
    pub fn media_service(&self) -> &Arc<MediaService> {
        &self.service
    }

    /// Approves the short-lived code displayed by an HTTP-only (Roku-class)
    /// device — see `http_media.rs`'s module doc comment for how this
    /// differs from `approve_lan_pairing`'s cert-based flow. Owner-only: from
    /// the app, or from the website through `website_pairing.rs`.
    pub async fn approve_http_media_pairing(
        &self,
        code: &str,
    ) -> Result<(String, String), &'static str> {
        self.http_media.approve(code).await
    }

    /// Brings the saved manual link (join-code registration) back up.
    /// `skip_url` is an address that was just tried and failed: dialing it a
    /// second time in the same attempt only doubles the wait on a dead host.
    async fn restore_stun_link(self: &Arc<Self>, skip_url: Option<&str>) -> RestoreOutcome {
        let Some(link) = self.state_db.load_stun_link().await.unwrap_or_else(|err| {
            tracing::warn!(%err, "could not read saved STUN link; starting unlinked");
            None
        }) else {
            return RestoreOutcome::NothingSaved;
        };
        if skip_url.is_some_and(|skip| skip.trim_end_matches('/') == link.base_url.trim_end_matches('/')) {
            return RestoreOutcome::NothingSaved;
        }
        let token_store = match self.token_store() {
            Ok(store) => store,
            Err(err) => {
                tracing::warn!(%err, "could not open token store; STUN link not restored");
                return RestoreOutcome::NothingSaved;
            }
        };
        let access_token = match token_store.load() {
            Ok(Some(token)) => token,
            Ok(None) => {
                tracing::warn!(
                    "stun-link.json present but no access token stored; re-registration required"
                );
                return RestoreOutcome::NothingSaved;
            }
            Err(err) => {
                tracing::warn!(%err, "could not read stored access token; re-registration required");
                return RestoreOutcome::NothingSaved;
            }
        };
        let client = StunClient::new(link.base_url.clone());
        self.establish_signaling(&link.base_url, &access_token, &link.device_id)
            .await;
        let base_url = link.base_url.clone();
        *self.stun.lock().await = Some(StunContext {
            client,
            token_store,
            access_token,
            link,
        });
        tracing::info!("restored STUN link, starting roster sync");
        Arc::clone(self).spawn_roster_sync_loop();
        if let Err(err) = self.sync_roster().await {
            tracing::debug!(%err, "initial roster sync after restore failed; will retry on schedule");
        }
        RestoreOutcome::Restored(base_url)
    }

    /// Opens a signaling session and, if that succeeds, resolves the
    /// reflector's address and starts the punch-dispatch loop. Best-effort
    /// and never fatal to the caller: a server with no working signaling
    /// session still serves LAN direct-play peers via `peer_addr` just
    /// fine, it just can't accept a connection from anyone off-LAN. The
    /// supervisor (`supervise_once`) is what retries.
    async fn establish_signaling(
        self: &Arc<Self>,
        base_url: &str,
        access_token: &str,
        device_id: &str,
    ) {
        if let Err(err) = self
            .try_establish_signaling(base_url, access_token, device_id)
            .await
        {
            // The first failure of an outage is worth a warning; the
            // supervisor's retries of the same outage are not.
            if self.link_status.borrow().attempts == 0 {
                tracing::warn!(%err, "could not open a signaling session; hole-punch connections unavailable on this link");
            } else {
                tracing::debug!(%err, "signaling session still unavailable");
            }
        }
    }

    async fn try_establish_signaling(
        self: &Arc<Self>,
        base_url: &str,
        access_token: &str,
        device_id: &str,
    ) -> Result<(), String> {
        // Retire whatever session came before: two live sessions for one
        // device would each receive (and fight over) punch offers.
        self.retire_signaling();
        let generation = self.signaling_generation.load(Ordering::SeqCst);
        // A link attempt that was already under way when the server stopped
        // (signed out of SWARM) must not bring this server online again.
        if !self.is_serving() {
            return Err(SERVER_STOPPED.to_string());
        }
        let result = self
            .open_signaling(base_url, access_token, device_id, generation)
            .await;
        *self.signaling_error.lock().unwrap_or_else(|p| p.into_inner()) = result.clone().err();
        result
    }

    async fn open_signaling(
        self: &Arc<Self>,
        base_url: &str,
        access_token: &str,
        device_id: &str,
        generation: u64,
    ) -> Result<(), String> {
        // `connect_async` has no deadline of its own, and a black-holed
        // address would otherwise hold this call for the OS connect timeout.
        let connect = SignalingClient::connect(base_url, access_token, device_id, None);
        let (signaling, signal_rx) = tokio::time::timeout(SIGNALING_CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| "timed out opening the signaling session".to_string())?
            .map_err(|err| err.to_string())?;
        let Some(reflector_addr) =
            resolve_reflector_addr(base_url, &signaling.reflector_ports).await
        else {
            return Err("could not resolve the reflector's address".to_string());
        };
        // Go live under the commit lock: `retire_signaling` takes it too, so
        // a stop or a newer session either happened before this check (and
        // the new session is dropped here, closing it) or comes after the
        // dispatch loop below is listening for it (and closes it there).
        let _commit = self.signaling_commit.lock().unwrap_or_else(|p| p.into_inner());
        if !self.is_serving() {
            // The server stopped while this session connected.
            return Err(SERVER_STOPPED.to_string());
        }
        if self.signaling_generation.load(Ordering::SeqCst) != generation {
            // A newer session was requested while this one connected.
            return Ok(());
        }
        self.signaling_alive.store(true, Ordering::SeqCst);
        self.update_link_status(|status| status.signaling = true);
        self.router_port.set_reflector(Some(reflector_addr));
        self.roku_https.set_reflector(Some(reflector_addr));
        let signal_rx = website_pairing::intercept(self, base_url, signaling.clone(), signal_rx);
        Arc::clone(self).spawn_punch_dispatch_loop(signaling, signal_rx, reflector_addr, generation);
        Ok(())
    }

    /// Ends the current signaling session, if any: its dispatch loop exits and
    /// drops the connection. Used before opening a replacement and when the
    /// machine's network address changes, because a socket opened on the old
    /// network can look healthy for minutes after it stopped working.
    fn retire_signaling(&self) {
        let _commit = self.signaling_commit.lock().unwrap_or_else(|p| p.into_inner());
        let generation = self.signaling_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.signaling_alive.store(false, Ordering::SeqCst);
        let _ = self.signaling_cancel.send(generation);
        self.update_link_status(|status| status.signaling = false);
    }

    /// Owns the signaling receiver for as long as this session lives: reacts to
    /// an incoming `Offer` from a swarm-mate by answering it, punching, and
    /// — once mutually confirmed — serving the resulting QUIC connection
    /// exactly like one accepted on the main listener. Everything else
    /// (presence, stray signals) is ignored; nothing else on this server
    /// reads from this receiver, so there's no contention to design around.
    ///
    /// When the session ends for any reason other than being retired, the
    /// supervisor is woken to reconnect.
    ///
    /// Known limitation, not solved here: only one punch negotiation runs
    /// at a time, since answering one offer borrows this receiver until
    /// that attempt finishes or times out (see `punch_connect`'s module
    /// doc). A second peer's offer arriving mid-negotiation sits in the
    /// channel until the first attempt is done, rather than being handled
    /// concurrently.
    fn spawn_punch_dispatch_loop(
        self: Arc<Self>,
        signaling: SignalingClient,
        mut signal_rx: mpsc::UnboundedReceiver<SignalMessage>,
        reflector_addr: SocketAddr,
        generation: u64,
    ) {
        let mut cancel = self.signaling_cancel.subscribe();
        tokio::spawn(async move {
            loop {
                let message = tokio::select! {
                    message = signal_rx.recv() => message,
                    _ = cancel.changed() => {
                        if *cancel.borrow() != generation {
                            // Retired: dropping `signaling` and `signal_rx`
                            // closes the connection.
                            return;
                        }
                        continue;
                    }
                };
                let Some(message) = message else {
                    tracing::debug!("signaling session closed; no longer accepting hole-punched connections");
                    self.note_signaling_lost(generation);
                    return;
                };
                let SignalMessage::Signal {
                    from: Some(from),
                    payload:
                        SignalPayload::Offer {
                            punch_id,
                            candidates,
                            cert_fingerprint,
                        },
                    ..
                } = message
                else {
                    continue;
                };
                let device = cert_fingerprint.clone();
                let offer = ReceivedOffer {
                    from: from.clone(),
                    punch_id,
                    candidates,
                    cert_fingerprint,
                };
                // Listening before the answer goes out: the device may dial
                // the forwarded port the moment it has it.
                let arrivals = self.arrivals.subscribe();
                // Only an approved device needs to know about the open port.
                let approved = self.allowed.contains(&device);
                let forwarded = self.router_port.forwarded().filter(|_| approved);
                let answered = tokio::select! {
                    answered = respond_to_punch_offer(
                        &signaling,
                        &mut signal_rx,
                        reflector_addr,
                        offer,
                        &self.identity,
                        self.allowed.clone(),
                        forwarded,
                    ) => answered,
                    _ = settled_directly(arrivals.resubscribe(), &device) => {
                        tracing::info!(peer = %from, "device connected directly");
                        continue;
                    }
                };
                match answered {
                    Ok(connection) => {
                        tracing::info!(peer = %from, "hole-punched connection established");
                        Arrival::announce(&connection, &self.arrivals);
                        tokio::spawn(serve_until_stopped(
                            connection,
                            Arc::clone(&self.service),
                            self.serving.subscribe(),
                            ApprovalWatch::new(
                                self.allowed.clone(),
                                self.approvals_changed.subscribe(),
                            ),
                        ));
                    }
                    Err(err) => {
                        tracing::debug!(peer = %from, %err, "hole-punch negotiation failed");
                        self.spawn_punch_failure(device, err, arrivals);
                    }
                }
            }
        });
    }

    /// Records a failed hole punch, unless the device gets through some other
    /// way in the next moments: its direct connection may take longer.
    fn spawn_punch_failure(
        self: &Arc<Self>,
        device: String,
        error: PunchConnectError,
        mut arrivals: broadcast::Receiver<Arrival>,
    ) {
        let core = Arc::downgrade(self);
        tokio::spawn(async move {
            let arrival = next_arrival(&mut arrivals, &device);
            if tokio::time::timeout(DIRECT_GRACE, arrival).await.is_ok() {
                return;
            }
            let Some(core) = core.upgrade() else { return };
            core.service.record_quic_activity(QuicObservation::PunchFailed);
            if error.blocked_by_network() {
                core.note_blocked_device(&device).await;
            }
        });
    }

    /// Tells the user, once a day for each device, that an approved device
    /// away from home could not connect.
    async fn note_blocked_device(&self, fingerprint: &str) {
        if self.demo_mode || !self.allowed.contains(fingerprint) {
            return;
        }
        let Some(name) = self.service.client_name(fingerprint) else {
            return;
        };
        let noted = match self.state_db.claim_blocked_notice(fingerprint).await {
            Ok(false) => return,
            Ok(true) => {
                let message = format!(
                    "{name} couldn't connect from outside your home because its network \
                     blocked the connection."
                );
                self.library
                    .record_server_notification("warning", "A device couldn't connect", &message)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = noted {
            tracing::warn!(%error, "could not save the blocked-device notification");
        }
    }

    /// Applies the user's choice about the home router. The public demo server
    /// never touches one.
    pub fn set_router_port(&self, settings: RouterPortSettings) {
        if !self.demo_mode {
            self.router_port.configure(settings);
        }
    }

    /// The same for the port a Roku away from home connects to. `automatic` is
    /// the one switch for both; the port forwarded by hand is another one.
    pub fn set_roku_port(&self, settings: RouterPortSettings) {
        if !self.demo_mode {
            self.roku_https.configure(settings);
        }
    }

    /// Whether a Roku can connect away from home.
    pub fn roku_access(&self) -> roku_https::RokuAccess {
        self.roku_https.state()
    }

    pub fn router_port_state(&self) -> RouterPortState {
        self.router_port.state()
    }

    /// Takes back what this server changed outside this computer. Call it
    /// before the app exits, with a time limit.
    pub async fn close_router_port(&self) {
        tokio::join!(self.router_port.shutdown(), self.roku_https.shutdown(self));
    }

    fn spawn_roster_sync_loop(self: Arc<Self>) {
        // One loop per core: re-establishing the link must not stack another.
        if self.roster_loop_started.swap(true, Ordering::SeqCst) {
            return;
        }
        tokio::spawn(async move {
            let period = if self.demo_mode {
                demo_mode::ROSTER_SYNC_INTERVAL
            } else {
                ROSTER_SYNC_INTERVAL
            };
            let mut interval = tokio::time::interval(period);
            interval.tick().await; // fires immediately; start()/register already did one sync
            loop {
                interval.tick().await;
                // A stopped server keeps nothing in sync with the service.
                if !self.is_serving() {
                    continue;
                }
                if let Err(err) = self.sync_roster().await {
                    tracing::debug!(%err, "swarm roster sync failed; will retry next tick");
                }
            }
        });
    }

    // ---------- link supervision ----------
    //
    // See `link.rs` for why this exists. The short version: the link used to
    // be attempted once at startup, so a service that was unreachable then
    // (or a network change later) left the server invisible to SWARM-paired
    // TVs until someone restarted it, with nothing in the UI saying so.

    /// The current state of the SWARM link, for the GUI.
    pub fn swarm_link_status(&self) -> SwarmLinkStatus {
        self.link_status.borrow().clone()
    }

    /// Applies `update` and publishes the result only if something changed, so
    /// subscribers are not woken by no-op refreshes.
    fn update_link_status(&self, update: impl FnOnce(&mut SwarmLinkStatus)) {
        self.link_status.send_if_modified(|status| {
            let before = status.clone();
            update(status);
            status.refresh_attention();
            *status != before
        });
    }

    fn note_not_linked(&self) {
        self.update_link_status(|status| {
            // Who depends on SWARM is remembered facts, not link state: it
            // must survive the link coming and going.
            let dependents = std::mem::take(&mut status.dependents);
            *status = SwarmLinkStatus::not_linked();
            status.dependents = dependents;
        });
    }

    fn note_link_attempt(&self, base_url: &str) {
        self.update_link_status(|status| {
            status.base_url = Some(base_url.to_string());
            if status.state == SwarmLinkState::NotLinked {
                status.state = SwarmLinkState::Connecting;
            }
        });
    }

    fn note_link_failure(&self, base_url: Option<&str>, error: &str) {
        self.update_link_status(|status| {
            status.state = SwarmLinkState::Unreachable;
            if let Some(url) = base_url {
                status.base_url = Some(url.to_string());
            }
            status.last_error = Some(error.to_string());
            status.failing_since.get_or_insert_with(unix_now);
            status.connected_since = None;
            status.signaling = false;
            status.attempts = status.attempts.saturating_add(1);
        });
        let status = self.swarm_link_status();
        // Warn when an outage starts and then only every 10th attempt, so a
        // long outage is visible in the log without filling it.
        if status.attempts == 1 || status.attempts.is_multiple_of(10) {
            if status.needs_attention {
                tracing::warn!(
                    url = status.base_url.as_deref().unwrap_or("(none)"),
                    attempts = status.attempts,
                    dependents = ?status.dependents,
                    %error,
                    "SWARM service unreachable; the devices paired through it cannot reach this server (LAN clients are unaffected). Retrying in the background"
                );
            } else {
                // Nothing is paired through SWARM, so nothing is affected.
                tracing::info!(
                    url = status.base_url.as_deref().unwrap_or("(none)"),
                    attempts = status.attempts,
                    %error,
                    "SWARM service unreachable, but nothing is paired through it. Retrying in the background"
                );
            }
        } else {
            tracing::debug!(attempts = status.attempts, %error, "SWARM service still unreachable");
        }
    }

    fn note_link_connected(&self, base_url: &str) {
        let before = self.swarm_link_status();
        self.update_link_status(|status| {
            if status.state != SwarmLinkState::Connected {
                status.connected_since = Some(unix_now());
            }
            status.state = SwarmLinkState::Connected;
            status.base_url = Some(base_url.to_string());
            status.last_error = None;
            status.failing_since = None;
            status.attempts = 0;
            status.signaling = true;
        });
        if before.state != SwarmLinkState::Connected {
            let outage_secs = before
                .failing_since
                .map(|since| unix_now().saturating_sub(since));
            tracing::info!(url = base_url, ?outage_secs, "connected to the SWARM service");
        }
    }

    /// Called by a signaling session's dispatch loop when the connection
    /// ended on its own (peer closed it, or the keepalive deadline passed).
    fn note_signaling_lost(&self, generation: u64) {
        if self.signaling_generation.load(Ordering::SeqCst) != generation {
            return; // that session was retired on purpose, not lost
        }
        self.signaling_alive.store(false, Ordering::SeqCst);
        self.update_link_status(|status| {
            status.signaling = false;
            if status.state == SwarmLinkState::Connected {
                status.state = SwarmLinkState::Unreachable;
                status.failing_since = Some(unix_now());
                status.connected_since = None;
                status.last_error = Some("the signaling session ended".to_string());
            }
        });
        tracing::warn!("SWARM signaling session lost; reconnecting");
        self.link_wake.notify_one();
    }

    async fn link_is_healthy(&self) -> bool {
        self.signaling_alive.load(Ordering::SeqCst) && self.stun.lock().await.is_some()
    }

    /// Whether there is anything to connect to: a configured service, a
    /// managed identity, or a saved link that can actually be used.
    async fn link_wanted(&self) -> bool {
        if self.stun.lock().await.is_some() || self.configured_managed_url.is_some() {
            return true;
        }
        // An identity with no saved address (see `provision_managed_swarm`)
        // has nothing to dial unless the environment supplies one.
        if matches!(
            self.state_db.load_managed_swarm_identity().await,
            Ok(Some(identity)) if !identity.base_url.is_empty()
        ) {
            return true;
        }
        // A saved manual link is only actionable while its token exists;
        // without one, re-registration is the only fix and retrying is noise.
        let has_link = matches!(self.state_db.load_stun_link().await, Ok(Some(_)));
        has_link
            && self
                .token_store()
                .ok()
                .is_some_and(|store| matches!(store.load(), Ok(Some(_))))
    }

    /// One attempt to bring the link up, publishing the outcome through
    /// [`Self::swarm_link_status`]. A configured or previously-created managed
    /// swarm takes precedence over an old manual link: the resulting token can
    /// browse a normal swarm but does not own a managed one, so TV activation
    /// lookup/approval would fail with 403.
    async fn connect_link(self: &Arc<Self>) -> LinkOutcome {
        let _op = self.link_op.lock().await;
        let stored_managed_url = self
            .state_db
            .load_managed_swarm_identity()
            .await
            .ok()
            .flatten()
            .map(|identity| identity.base_url)
            .filter(|url| !url.is_empty());
        let managed_url = self.configured_managed_url.clone().or(stored_managed_url);
        let mut managed_failure: Option<(String, String)> = None;
        if let Some(base_url) = &managed_url {
            self.note_link_attempt(base_url);
            let name =
                std::env::var("SWARM_DEVICE_NAME").unwrap_or_else(|_| "SWARM Media Server".into());
            match Arc::clone(self)
                .provision_managed_swarm(base_url, &name)
                .await
            {
                Ok(_) => return self.finish_link_attempt(base_url),
                // Provisioning can fail *after* it linked (its closing roster
                // sync), and the session is what matters.
                Err(_) if self.link_is_healthy().await => return self.finish_link_attempt(base_url),
                Err(err) => managed_failure = Some((base_url.clone(), err.to_string())),
            }
        }
        match self.restore_stun_link(managed_url.as_deref()).await {
            RestoreOutcome::Restored(url) => self.finish_link_attempt(&url),
            RestoreOutcome::NothingSaved => match managed_failure {
                Some((url, error)) => {
                    self.note_link_failure(Some(&url), &error);
                    LinkOutcome::Failed
                }
                None => {
                    self.note_not_linked();
                    LinkOutcome::NothingToLink
                }
            },
        }
    }

    /// The service answered the REST calls; the link is only *up* if the
    /// signaling session (what marks this server online) is too.
    fn finish_link_attempt(&self, base_url: &str) -> LinkOutcome {
        if !self.is_serving() {
            // Stopped while this attempt was in flight: it opened nothing
            // (see `open_signaling`), and it is no outage to report.
            // `resume_serving` asks for a fresh attempt.
            return LinkOutcome::Failed;
        }
        if self.signaling_alive.load(Ordering::SeqCst) {
            self.note_link_connected(base_url);
            LinkOutcome::Linked
        } else {
            let error = self
                .signaling_error
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
                .unwrap_or_else(|| "no signaling session".to_string());
            self.note_link_failure(Some(base_url), &error);
            LinkOutcome::Failed
        }
    }

    fn spawn_connectivity_supervisor(self: &Arc<Self>) {
        // Weak, so a dropped core (tests, shutdown) ends the task instead of
        // being kept alive by it.
        let weak = Arc::downgrade(self);
        let wake = Arc::clone(&self.link_wake);
        let mut watch = AddressWatch::new(swarm_p2p::local_addr::detect_local_ipv4());
        tokio::spawn(async move {
            let mut failures: u32 = 0;
            let mut last_attempt: Option<tokio::time::Instant> = None;
            let mut last_announce: Option<tokio::time::Instant> = None;
            let mut next_pass = tokio::time::Instant::now();
            loop {
                let wait = {
                    let Some(core) = weak.upgrade() else { return };
                    let now = tokio::time::Instant::now();
                    if now >= next_pass {
                        let delay = core
                            .supervise_once(
                                &mut watch,
                                &mut failures,
                                &mut last_attempt,
                                &mut last_announce,
                            )
                            .await;
                        next_pass = tokio::time::Instant::now() + delay;
                    } else {
                        // Woken early only to announce: the SWARM backoff
                        // (ten minutes once dormant) must not stretch the
                        // LAN re-announce interval, nor be shortened by it.
                        core.announce_if_due(&mut last_announce);
                    }
                    let announce_in = match last_announce {
                        Some(last) => lan::REANNOUNCE_INTERVAL.saturating_sub(last.elapsed()),
                        // Nothing was sent (not advertised, or the send
                        // failed): look again at the health cadence.
                        None => core.link_policy.health_interval,
                    }
                    // A stale clock (the send keeps failing) must not
                    // collapse the wait to zero and spin the loop.
                    .max(lan::REANNOUNCE_RETRY_MIN);
                    next_pass
                        .saturating_duration_since(tokio::time::Instant::now())
                        .min(announce_in)
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = wake.notified() => next_pass = tokio::time::Instant::now(),
                }
            }
        });
    }

    /// Announces the LAN advertisement again when `REANNOUNCE_INTERVAL` has
    /// passed, even though nothing changed, so a TV that dropped it while idle
    /// hears it without having to query. The clock is stamped only once a
    /// send happened, so a failed one is tried again on the next pass.
    fn announce_if_due(&self, last_announce: &mut Option<tokio::time::Instant>) {
        if last_announce.is_none_or(|last| last.elapsed() >= lan::REANNOUNCE_INTERVAL)
            && self.lan_service.reannounce().is_some()
        {
            *last_announce = Some(tokio::time::Instant::now());
        }
    }

    /// One pass of the supervisor. Returns how long to wait before the next.
    async fn supervise_once(
        self: &Arc<Self>,
        watch: &mut AddressWatch,
        failures: &mut u32,
        last_attempt: &mut Option<tokio::time::Instant>,
        last_announce: &mut Option<tokio::time::Instant>,
    ) -> std::time::Duration {
        let policy = self.link_policy;

        // A stopped server is invisible: no LAN announcements, no link.
        // `resume_serving` wakes this loop again.
        if !self.is_serving() {
            return policy.health_interval;
        }

        if self.retry_now.swap(false, Ordering::SeqCst) {
            *last_attempt = None;
            *failures = 0;
        }

        self.announce_if_due(last_announce);

        // A moved machine invalidates everything bound to its old address,
        // whether or not a SWARM service is configured: the LAN advertisement
        // must follow it, and the signaling socket is suspect.
        if let Some(address) = watch.observe(swarm_p2p::local_addr::detect_local_ipv4()) {
            tracing::info!(%address, "local network address changed");
            self.lan_service.refresh_advertisement();
            self.retire_signaling();
            self.router_port.wake();
            self.roku_https.network_changed();
            *failures = 0;
        }

        if !self.link_wanted().await {
            self.note_not_linked();
            return policy.health_interval;
        }
        if self.link_is_healthy().await {
            if let Some(url) = self.stun.lock().await.as_ref().map(|ctx| ctx.link.base_url.clone()) {
                self.note_link_connected(&url);
            }
            *failures = 0;
            return policy.health_interval;
        }
        // However the supervisor was woken, never attempt more often than the
        // first retry delay. A service that accepts a session and immediately
        // drops it would otherwise be redialed as fast as the network allows.
        if let Some(last) = *last_attempt {
            let since = last.elapsed();
            if since < policy.initial_retry {
                return policy.initial_retry - since;
            }
        }
        *last_attempt = Some(tokio::time::Instant::now());
        match tokio::time::timeout(policy.attempt_timeout, self.connect_link()).await {
            Ok(LinkOutcome::Linked | LinkOutcome::NothingToLink) => {
                *failures = 0;
                policy.health_interval
            }
            Ok(LinkOutcome::Failed) => {
                *failures = failures.saturating_add(1);
                self.next_retry_delay(*failures)
            }
            Err(_) => {
                self.note_link_failure(None, "the SWARM service did not answer in time");
                *failures = failures.saturating_add(1);
                self.next_retry_delay(*failures)
            }
        }
    }

    /// Backoff for the next attempt, slowed right down once the link has been
    /// down a long time and nothing uses it: still trying, so it recovers by
    /// itself, but not worth the network chatter.
    fn next_retry_delay(&self, failures: u32) -> std::time::Duration {
        let dormant = self
            .swarm_link_status()
            .is_dormant(self.link_policy.dormant_after, unix_now());
        self.link_policy.retry_delay_for(failures, dormant)
    }

    /// Makes the supervisor try again immediately, ignoring backoff — the
    /// GUI's "Try again now".
    pub fn retry_swarm_link_now(&self) {
        self.retry_now.store(true, Ordering::SeqCst);
        self.link_wake.notify_one();
    }

    /// Forgets the SWARM service entirely: the saved link, the managed
    /// identity and their credentials. For a server stuck pointing at an
    /// address that no longer exists. An address supplied through the
    /// environment is not saved state and will be used again.
    pub async fn forget_swarm_link(&self) -> Result<(), ServerError> {
        let _op = self.link_op.lock().await;
        self.retire_signaling();
        self.roku_https.withdraw(self).await;
        *self.stun.lock().await = None;
        self.state_db.clear_stun_link().await?;
        self.state_db.clear_managed_swarm_identity().await?;
        let token_cleanup = self.token_store().and_then(|store| Ok(store.delete()?));
        let claim_cleanup = self.managed_claim_store().and_then(|store| Ok(store.delete()?));
        // Nothing reaches this server through SWARM any more.
        self.state_db.replace_swarm_dependents(&[]).await?;
        self.allowed.replace_remote([]);
        // Rebuilds `allowed` without the swarm roster now that no link exists.
        self.sync_roster().await?;
        self.note_not_linked();
        self.router_port.set_reflector(None);
        self.roku_https.set_reflector(None);
        self.roku_https.allow();
        self.update_link_status(|status| status.dependents.clear());
        self.link_wake.notify_one();
        token_cleanup.and(claim_cleanup)
    }

    /// Rebuild `allowed` from everyone this server approved: the configured
    /// and locally paired certificates, plus the clients on its swarm roster.
    /// Other media servers on that roster are never let in: servers do not
    /// use or trust each other. On any fetch error the previous roster is left
    /// untouched — a transient STUN outage must never silently strand
    /// connected peers.
    async fn sync_roster(&self) -> Result<usize, ServerError> {
        let guard = self.stun.lock().await;
        let mut fingerprints: HashSet<String> = self.static_fingerprints.iter().cloned().collect();
        let local_peers = self.state_db.local_peers().await?;
        let mut client_names: HashMap<String, String> = local_peers
            .iter()
            .map(|peer| (peer.fingerprint.clone(), peer.name.clone()))
            .collect();
        fingerprints.extend(local_peers.into_iter().map(|peer| peer.fingerprint));
        // Before any network call, so local approvals never wait on the
        // SWARM service and a pairing made meanwhile is not undone.
        self.allowed.replace(fingerprints);
        let Some(ctx) = guard.as_ref() else {
            self.service.replace_client_names(client_names);
            self.note_approvals_changed();
            return Ok(self.allowed.len());
        };

        // Best-effort: keep the connectable address peers see on the STUN
        // roster fresh (DHCP renewal, wifi reconnect, ...). Never blocks or
        // fails the allowed-peer sync below — a stale address just means a
        // client's next connect attempt uses last-known-good info, same
        // spirit as the peer route memory the Kotlin/Rust P2P clients keep.
        let mut self_metadata = self.home_address();
        if self.demo_mode {
            // An empty value removes an address this server no longer serves.
            self_metadata.insert(
                demo_mode::HTTP_URL_METADATA.to_string(),
                self.demo_public_url.get().cloned().unwrap_or_default(),
            );
        }
        if let Err(err) = ctx
            .client
            .patch_metadata(&ctx.access_token, &ctx.link.device_id, self_metadata)
            .await
        {
            tracing::debug!(%err, "failed to self-report peer address this cycle");
        }

        self.report_lan_clients(ctx).await;
        self.claim_account(ctx).await;

        let mut remote = HashSet::new();
        // Devices (TVs) that reach this server through SWARM, as opposed to
        // just being on the LAN. Remembered so an outage can be judged by
        // whether it affects anyone.
        let mut dependents: BTreeMap<String, String> = BTreeMap::new();
        let names = self.state_db.handed_over_names().await?;
        for swarm in &ctx.link.swarms {
            match ctx.client.swarm_devices(&ctx.access_token, &swarm.id).await {
                Ok(roster) => {
                    for device in roster.devices {
                        if device.device_type == DeviceType::Server
                            || device.cert_fingerprint == self.identity.fingerprint
                        {
                            continue;
                        }
                        let name = names.get(&device.cert_fingerprint).cloned();
                        let name = name.unwrap_or(device.name);
                        dependents.insert(device.cert_fingerprint.clone(), name.clone());
                        client_names.insert(device.cert_fingerprint.clone(), name);
                        remote.insert(device.cert_fingerprint);
                    }
                }
                Err(err) if err.is_unauthorized() => {
                    tracing::warn!(swarm = %swarm.name, "STUN access token was rejected (revoked?); clearing it");
                    let _ = ctx.token_store.delete();
                    self.allowed.replace_remote([]);
                    let _ = self.state_db.replace_swarm_dependents(&[]).await;
                    return Err(err.into());
                }
                Err(err) => {
                    tracing::debug!(swarm = %swarm.name, %err, "roster fetch failed, keeping previous allowed-peer set");
                    return Err(err.into());
                }
            }
        }
        // Only reached when every roster was fetched, so a transient failure
        // never wipes what is known.
        self.record_swarm_dependents(dependents).await;
        self.state_db.sync_handed_over(&remote).await?;
        let deadline = std::time::Instant::now() + REMOTE_ROSTER_TTL;
        self.allowed.replace_remote(remote.into_iter().map(|fingerprint| (fingerprint, deadline)));
        self.note_approvals_changed();
        let count = self.allowed.len();
        self.service.replace_client_names(client_names);
        tracing::debug!(count, "allowed-peer set synced from swarm roster(s)");
        Ok(count)
    }

    /// Set (or clear) the desktop account token from the app's sign-in.
    ///
    /// The link is usually already up by now (`start` connects before the
    /// app can hand over a token), so its roster sync found nothing to claim
    /// with. Claim right away instead of leaving the account's dashboard
    /// empty until the next periodic sync.
    pub fn set_account_token(self: &Arc<Self>, token: Option<AccountToken>) {
        let signed_in = token.is_some();
        *self.account_token.lock().unwrap() = token;
        if signed_in {
            let core = Arc::clone(self);
            tokio::spawn(async move {
                let guard = core.stun.lock().await;
                if let Some(ctx) = guard.as_ref() {
                    core.claim_account(ctx).await;
                }
            });
        }
    }

    /// The TCP port other computers ask whether this server is running. It is
    /// the peer port's number only when that was free for TCP too.
    pub fn pairing_port(&self) -> u16 {
        self.lan_service.pairing_port()
    }

    /// Whether this server is serving media at all — see [`Self::stop_serving`].
    pub fn is_serving(&self) -> bool {
        *self.serving.borrow()
    }

    /// Stops everything this server serves, without tearing the core down:
    /// open QUIC connections (LAN, remote and hole-punched) are closed and new
    /// ones refused, HTTP media requests in flight are cut off and new ones
    /// answered `503`, every playback and transcode session ends and none
    /// can start (not even for a request that was already being handled when
    /// this ran), LAN activation stops answering, the LAN advertisement is
    /// withdrawn, and the SWARM link goes offline. The library, settings and
    /// saved link are kept so [`Self::resume_serving`] can bring everything
    /// back without a restart. Idempotent.
    pub fn stop_serving(&self) {
        let mut hold = self.serving_hold.lock().unwrap();
        if let Some(resume) = hold.as_mut() {
            *resume = false;
        }
        self.stop_serving_now();
    }

    fn stop_serving_now(&self) {
        if !self.serving.send_replace(false) {
            return;
        }
        self.roku_https.notice();
        let sessions = self.service.transcode_manager().stop();
        self.lan_service.suspend();
        self.retire_signaling();
        tracing::info!(sessions, "media server stopped serving");
    }

    /// Undoes [`Self::stop_serving`]: listeners accept again, the LAN
    /// advertisement is re-announced, and the SWARM link reconnects now
    /// rather than at the supervisor's next tick. Idempotent.
    pub fn resume_serving(&self) {
        let mut hold = self.serving_hold.lock().unwrap();
        if let Some(resume) = hold.as_mut() {
            // Another computer may be running as this server right now.
            *resume = true;
            return;
        }
        self.resume_serving_now();
    }

    fn resume_serving_now(&self) {
        if self.is_serving() {
            return;
        }
        // Admit playback before the listeners do, so the first request after
        // sign-in is not refused.
        self.service.transcode_manager().resume();
        if self.serving.send_replace(true) {
            return;
        }
        self.lan_service.resume();
        self.retry_swarm_link_now();
        tracing::info!("media server serving again");
    }

    /// Stops serving and keeps it stopped, whatever the account sign-in does
    /// meanwhile, until [`Self::release_serving`]. Used while another
    /// computer takes over as this server. Idempotent.
    pub fn hold_serving(&self) {
        let mut hold = self.serving_hold.lock().unwrap();
        if hold.is_none() {
            *hold = Some(self.is_serving());
        }
        self.stop_serving_now();
    }

    /// Undoes [`Self::hold_serving`], serving again if it would have been
    /// serving by now without the hold.
    pub fn release_serving(&self) {
        let mut hold = self.serving_hold.lock().unwrap();
        if hold.take() == Some(true) {
            self.resume_serving_now();
        }
    }

    pub fn is_serving_held(&self) -> bool {
        self.serving_hold.lock().unwrap().is_some()
    }

    /// Best-effort: tell the SWARM service which TVs are paired directly
    /// with this server, when the list changed or every 10 minutes.
    async fn report_lan_clients(&self, ctx: &StunContext) {
        const REFRESH: std::time::Duration = std::time::Duration::from_secs(600);
        let clients = match self.state_db.lan_client_report().await {
            Ok(clients) => clients,
            Err(err) => {
                tracing::debug!(%err, "could not read LAN clients");
                return;
            }
        };
        let fingerprint = serde_json::to_string(&clients).unwrap_or_default();
        if let Some((last, at)) = self.last_lan_report.lock().unwrap().as_ref() {
            if *last == fingerprint && at.elapsed() < REFRESH {
                return;
            }
        }
        match ctx
            .client
            .report_lan_clients(&ctx.access_token, &ctx.link.device_id, clients)
            .await
        {
            Ok(()) => {
                *self.last_lan_report.lock().unwrap() =
                    Some((fingerprint, std::time::Instant::now()));
            }
            Err(err) => tracing::debug!(%err, "could not report LAN clients this cycle"),
        }
    }

    /// Best-effort, once per sign-in: attach this server's managed swarm to
    /// the account the app is signed in with.
    async fn claim_account(&self, ctx: &StunContext) {
        let Some(account) = self.account_token.lock().unwrap().clone() else {
            return;
        };
        let token = account.token;
        if self.account_claimed.lock().unwrap().as_deref() == Some(token.as_str()) {
            return;
        }
        // The rendezvous address can come from the environment or a saved
        // link; the account token must only ever go back to its issuer.
        if !same_origin(ctx.client.base_url(), &account.service_url) {
            tracing::debug!("SWARM link is on a different service than the account; not attaching");
            return;
        }
        match ctx
            .client
            .claim_managed_swarm_account(&ctx.access_token, &token)
            .await
        {
            Ok(()) => {
                tracing::info!("attached this server's swarm to the signed-in account");
                *self.account_claimed.lock().unwrap() = Some(token);
            }
            // Not a managed-swarm owner, or the token was rejected: retrying
            // every cycle would not change the answer.
            Err(err @ swarm_stun_client::StunClientError::Api { status, .. }) if (400..500).contains(&status) => {
                tracing::warn!(%err, "the SWARM service refused to attach this server's swarm to the signed-in account");
                *self.account_claimed.lock().unwrap() = Some(token);
            }
            Err(err) => tracing::debug!(%err, "could not attach swarm to account this cycle"),
        }
    }

    async fn record_swarm_dependents(&self, dependents: BTreeMap<String, String>) {
        let devices: Vec<(String, String)> = dependents.into_iter().collect();
        if let Err(err) = self.state_db.save_service_roster(&devices).await {
            tracing::warn!(%err, "could not save which devices are paired through SWARM");
        }
        let mut names: Vec<String> = devices.into_iter().map(|(_, name)| name).collect();
        names.sort();
        names.dedup();
        self.update_link_status(|status| status.dependents = names);
    }

    async fn load_cached_remote_roster(&self) {
        // Only a still-configured SWARM identity can use an offline cache.
        if !self.link_wanted().await {
            return;
        }
        let ttl = REMOTE_ROSTER_TTL.as_secs() as i64;
        if let Ok(peers) = self.state_db.cached_swarm_dependents(ttl).await {
            let now = unix_now() as i64;
            let checked = std::time::Instant::now();
            self.allowed.replace_remote(peers.into_iter().filter_map(|(fingerprint, updated)| {
                let remaining = u64::try_from(updated + ttl - now).ok()?;
                (remaining <= ttl as u64).then(|| (fingerprint, checked + Duration::from_secs(remaining)))
            }));
        }
    }

    /// Loads the remembered dependents into the status at startup, before the
    /// first connection attempt, so even that attempt's failure is judged
    /// correctly.
    async fn load_swarm_dependents(&self) {
        let mut names: Vec<String> = self
            .state_db
            .swarm_dependents()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(_, name)| name)
            .collect();
        names.sort();
        names.dedup();
        self.update_link_status(|status| status.dependents = names);
    }
}

fn scan_options_for_reorganization(mut options: ScanOptions) -> ScanOptions {
    options.scan_music_tracks = true;
    options
}

async fn remove_file_if_exists(path: &Path) -> std::io::Result<bool> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

async fn remove_entry_thumbnails(directory: &Path, entry_key: &str) -> std::io::Result<u64> {
    let mut entries = match tokio::fs::read_dir(directory).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let prefix = format!("{entry_key}-");
    let mut removed = 0;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_name().to_string_lossy().starts_with(&prefix)
            && remove_file_if_exists(&entry.path()).await?
        {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Identifies this server's mapping to the router. The same on every start, so
/// a mapping left behind by a crash is taken over again, and not guessable by
/// another device on the network.
fn router_port_nonce(
    data_dir: &Path,
    identity: &DeviceIdentity,
    purpose: &str,
) -> std::io::Result<[u8; 12]> {
    use sha2::{Digest, Sha256};
    let machine_id = swarm_stun_client::machine_id::ensure_machine_id(data_dir)?;
    let digest = Sha256::digest(format!(
        "swarm-{purpose}/1:{machine_id}:{}",
        identity.fingerprint
    ));
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&digest[..12]);
    Ok(nonce)
}

/// The reflector runs inside the STUN server process (`docs/PROTOCOL.md`),
/// so its address is the STUN base URL's host plus whichever port
/// `hello_ack` advertised as live — resolved via DNS since the host in a
/// base URL is as likely to be a domain name as a literal IP.
async fn resolve_reflector_addr(base_url: &str, reflector_ports: &[u16]) -> Option<SocketAddr> {
    let port = *reflector_ports.first()?;
    let without_scheme = base_url
        .strip_prefix("https://")
        .or_else(|| base_url.strip_prefix("http://"))?;
    let host_and_port = without_scheme.split('/').next().unwrap_or(without_scheme);
    let host = host_and_port.split(':').next().unwrap_or(host_and_port);
    // Every socket that talks to the reflector is IPv4.
    let mut found = tokio::net::lookup_host((host, port)).await.ok()?;
    found.find(SocketAddr::is_ipv4)
}

/// Desktop-server transcode settings. The usable streaming budget is
/// `max_upload * (1 - reserve_percent)`; every negotiated playback session
/// reserves from that one aggregate pool.
pub fn transcode_config_from_env(data_dir: &std::path::Path) -> TranscodeConfig {
    let max_upload_mbps = std::env::var("SWARM_MAX_UPLOAD_MBPS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(10.0);
    let reserve_percent = std::env::var("SWARM_UPLOAD_RESERVE_PERCENT")
        .ok()
        .and_then(|value| value.parse::<u8>().ok())
        .unwrap_or(90)
        .min(90);
    let max_sessions = std::env::var("SWARM_MAX_STREAMS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(2);
    let disabled = std::env::var("SWARM_TRANSCODING_DISABLED")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false);
    let video_encoder_mode = std::env::var("SWARM_VIDEO_ENCODER")
        .ok()
        .map(|value| swarm_media::transcode::VideoEncoderMode::from_str_lenient(&value))
        .unwrap_or_default();
    let max_transcode_height = std::env::var("SWARM_MAX_TRANSCODE_HEIGHT")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    let segment_duration_secs = std::env::var("SWARM_HLS_SEGMENT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .map(|value| value.max(2))
        .unwrap_or(4);
    TranscodeConfig {
        enabled: !disabled,
        ffmpeg_path: swarm_media::probe::resolve_ffmpeg_path(),
        session_dir: data_dir.join("transcodes"),
        max_upload_bps: (max_upload_mbps * 1_000_000.0) as u64,
        reserve_percent,
        max_sessions,
        idle_timeout: std::time::Duration::from_secs(300),
        segment_duration_secs,
        video_encoder_mode,
        max_transcode_height,
    }
}

#[derive(serde::Serialize)]
pub struct MediaToolStatus {
    pub ffmpeg: FfmpegStatus,
    pub ffprobe: bool,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FfmpegStatus {
    Available,
    Unavailable,
    Incompatible,
}

/// Check the installed tools with the same paths and process setup as playback.
pub async fn check_media_tools(ffmpeg: &Path) -> MediaToolStatus {
    async fn run(path: &Path, args: &[&str]) -> Option<bool> {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            swarm_media::probe::media_command(path)
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .ok()?
        .ok()
        .map(|status| status.success())
    }

    let ffprobe = swarm_media::probe::ffprobe_path_for(ffmpeg);
    // A tiny encode exercises the software fallback and the same frame-time
    // option used for HLS. A version check alone misses reduced FFmpeg builds.
    let encode = [
        "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
        "color=size=64x64:rate=30", "-frames:v", "1", "-c:v", "libx264",
        "-fps_mode", "cfr", "-f", "null", "-",
    ];
    let (ffmpeg, ffprobe) = tokio::join!(run(ffmpeg, &encode), run(&ffprobe, &["-version"]));
    MediaToolStatus {
        ffmpeg: match ffmpeg {
            Some(true) => FfmpegStatus::Available,
            Some(false) => FfmpegStatus::Incompatible,
            None => FfmpegStatus::Unavailable,
        },
        ffprobe: ffprobe == Some(true),
    }
}

#[cfg(test)]
mod media_tool_tests {
    use super::*;

    #[tokio::test]
    async fn reports_missing_and_incompatible_ffmpeg_separately() {
        let directory = tempfile::tempdir().unwrap();
        let missing = check_media_tools(&directory.path().join("missing-ffmpeg")).await;
        assert_eq!(missing.ffmpeg, FfmpegStatus::Unavailable);

        let test_runner = std::env::current_exe().unwrap();
        let incompatible = check_media_tools(&test_runner).await;
        assert_eq!(incompatible.ffmpeg, FfmpegStatus::Incompatible);
    }
}

#[cfg(test)]
mod reorganization_scan_options_tests {
    use super::*;

    #[test]
    fn the_account_token_only_goes_back_to_its_issuing_origin() {
        assert!(same_origin("https://stun.swarm-media.tv", "https://stun.swarm-media.tv/"));
        assert!(same_origin("https://stun.swarm-media.tv:443/api", "https://STUN.swarm-media.tv"));
        assert!(!same_origin("https://stun.swarm-media.tv", "http://stun.swarm-media.tv"));
        assert!(!same_origin("https://stun.swarm-media.tv", "https://stun.swarm-media.tv:8443"));
        assert!(!same_origin("https://stun.swarm-media.tv", "https://stun.swarm-media.tv.evil.example"));
        assert!(!same_origin("https://stun.swarm-media.tv", "http://192.168.0.5:8080"));
        assert!(!same_origin("not a url", "not a url"));
        assert!(!same_origin("file:///tmp/a", "file:///tmp/a"));
    }

    #[test]
    fn the_account_token_is_redacted_from_debug_output() {
        let token = AccountToken {
            token: "secret-desktop-token".into(),
            service_url: "https://stun.swarm-media.tv".into(),
        };
        assert!(!format!("{token:?}").contains("secret-desktop-token"));
    }

    #[test]
    fn reorganization_scan_includes_music_without_changing_other_options() {
        let options = scan_options_for_reorganization(ScanOptions {
            comprehensive_check: true,
            scan_music_tracks: false,
        });

        assert_eq!(
            options,
            ScanOptions {
                comprehensive_check: true,
                scan_music_tracks: true,
            }
        );
    }
}

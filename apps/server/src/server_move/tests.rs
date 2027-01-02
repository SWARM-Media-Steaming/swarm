//! Two isolated servers on one machine, moving for real: a running
//! `ServerCore` as the source, an empty or occupied data directory as the
//! destination, a stand-in for the SWARM service, and a wire between them
//! that can be recorded, corrupted and cut.

use super::journal::{
    blocks_start, clear_out, commit_in, confirm_out, discard_in, finish_at_startup, standing,
    Standing,
};
use super::*;
use crate::backup::read_fingerprint;
use crate::{AccountToken, ServerConfig, ServerCore, TokenStoreMode};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use swarm_media::roots::MediaRoot;
use swarm_media::store::SubtitleRecord;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

const OLD_TOKEN: &str = "old-computer-account-token";
const NEW_TOKEN: &str = "new-computer-account-token";
const API_KEY: &str = "tmdb-api-key-fixture";
const SHARE_PASSWORD: &str = "share-password-fixture";
/// The model transcription looks for. Without it, the tests would download it.
const MODEL: &str = "models/whisper/ggml-base.en.bin";
const MEDIA: &str = "the movie itself, which must stay where it is";

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Answers `move-proof` like the SWARM service: `token=account` pairs.
async fn account_service(accounts: &[(&str, &str)]) -> String {
    use axum::{http::HeaderMap, http::StatusCode, routing::post, Json, Router};
    type Sides = Arc<Mutex<HashMap<(String, String), String>>>;
    let accounts: HashMap<String, String> = accounts
        .iter()
        .map(|(token, account)| (format!("Bearer {token}"), account.to_string()))
        .collect();
    let sides = Sides::default();
    let router = Router::new().route(
        "/api/v1/desktop-auth/move-proof",
        post(
            move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                let account = headers
                    .get("authorization")
                    .and_then(|value| accounts.get(value.to_str().ok()?).cloned());
                let sides = Arc::clone(&sides);
                async move {
                    let Some(account) = account else {
                        let error =
                            serde_json::json!({"code": "unauthorized", "message": "signed out"});
                        return (StatusCode::UNAUTHORIZED, Json(error));
                    };
                    let session = body["session"].as_str().unwrap().to_string();
                    let role = body["role"].as_str().unwrap().to_string();
                    let other = if role == "source" {
                        "destination"
                    } else {
                        "source"
                    };
                    let mut sides = sides.lock().unwrap();
                    sides.insert((session.clone(), role), account.clone());
                    let status = match sides.get(&(session, other.into())) {
                        None => "waiting",
                        Some(found) if *found == account => "matched",
                        Some(_) => "mismatched",
                    };
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({ "status": status })),
                    )
                }
            },
        ),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

/// The network between the two computers.
#[derive(Clone, Default)]
struct Wire {
    seen: Arc<Mutex<Vec<u8>>>,
    bytes: Arc<AtomicUsize>,
    cut: Arc<AtomicBool>,
    cutting: Arc<Notify>,
    corrupt_after: Arc<AtomicUsize>,
}

impl Wire {
    async fn start(&self, target: SocketAddr) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let wire = self.clone();
        tokio::spawn(async move {
            while let Ok((from, _)) = listener.accept().await {
                let Ok(to) = TcpStream::connect(target).await else {
                    continue;
                };
                let (from_read, from_write) = from.into_split();
                let (to_read, to_write) = to.into_split();
                tokio::spawn(wire.clone().carry(from_read, to_write));
                tokio::spawn(wire.clone().carry(to_read, from_write));
            }
        });
        address
    }

    async fn carry(self, mut from: impl AsyncReadExt + Unpin, mut to: impl AsyncWriteExt + Unpin) {
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            if self.cut.load(Ordering::SeqCst) {
                return;
            }
            let n = tokio::select! {
                () = self.cutting.notified() => return,
                read = from.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                },
            };
            let before = self.bytes.fetch_add(n, Ordering::SeqCst);
            let corrupt_after = self.corrupt_after.load(Ordering::SeqCst);
            if corrupt_after != 0 && before > corrupt_after {
                self.corrupt_after.store(0, Ordering::SeqCst);
                buffer[n / 2] ^= 1;
            }
            self.seen.lock().unwrap().extend_from_slice(&buffer[..n]);
            if to.write_all(&buffer[..n]).await.is_err() {
                return;
            }
        }
    }

    fn cut(&self) {
        self.cut.store(true, Ordering::SeqCst);
        self.cutting.notify_waiters();
    }

    fn carried(&self, text: &str) -> bool {
        let seen = self.seen.lock().unwrap();
        seen.windows(text.len())
            .any(|window| window == text.as_bytes())
    }
}

struct Computer {
    tmp: tempfile::TempDir,
    data: PathBuf,
}

impl Computer {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("app.swarm.server");
        std::fs::create_dir(&data).unwrap();
        Self { tmp, data }
    }

    /// Only ever signed in: no media folders, no server.
    fn fresh() -> Self {
        let computer = Self::new();
        computer.write("account-token", NEW_TOKEN);
        computer.write("logs/server.log", "this computer's log");
        computer
    }

    /// Already somebody's server.
    fn occupied() -> Self {
        let computer = Self::fresh();
        swarm_p2p::identity::ensure_identity(&computer.data).unwrap();
        computer.write(
            "settings.json",
            r#"{"media_roots":[{"label":"Mine","path":"/mine"}]}"#,
        );
        computer.write("precious.txt", "keep me");
        computer
    }

    fn path(&self, name: &str) -> PathBuf {
        self.data.join(name)
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.path(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// Every file on this computer, to prove that nothing changed.
    fn contents(&self) -> BTreeMap<PathBuf, String> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    out.insert(path.clone(), "directory".into());
                    walk(&path, out);
                } else {
                    out.insert(path.clone(), crate::backup::sha256_file(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.tmp.path(), &mut out);
        out
    }

    async fn start(&self, media: &Path) -> Arc<ServerCore> {
        self.start_on(media, "127.0.0.1:0".parse().unwrap()).await
    }

    async fn start_on(&self, media: &Path, bind: SocketAddr) -> Arc<ServerCore> {
        let core = ServerCore::start(ServerConfig {
            media_roots: vec![MediaRoot {
                label: "Movies".into(),
                path: media.into(),
                asset_type: Default::default(),
            }],
            scan_options: Default::default(),
            data_dir: self.data.clone(),
            bind,
            http_media_bind: "127.0.0.1:0".parse().unwrap(),
            http_media_tls_bind: None,
            allowed_fingerprints: vec![],
            token_store_mode: TokenStoreMode::FileOnly,
            managed_rendezvous_url: None,
        })
        .await
        .unwrap();
        core.wait_for_scan().await.unwrap();
        core
    }
}

/// A server with a library, history, paired devices and credentials.
struct Old {
    computer: Computer,
    media: PathBuf,
    core: Arc<ServerCore>,
    entry: String,
}

impl Old {
    async fn start() -> Self {
        Self::start_on("127.0.0.1:0".parse().unwrap()).await
    }

    async fn start_on(bind: SocketAddr) -> Self {
        let computer = Computer::new();
        let media = computer.tmp.path().join("Media Share");
        std::fs::create_dir(&media).unwrap();
        std::fs::write(media.join("Film.mp4"), MEDIA).unwrap();
        computer.write(
            "settings.json",
            &serde_json::json!({
                "media_roots": [{
                    "label": "Movies", "path": media, "asset_type": "movies",
                    "reconnect_url": format!("smb://ann:{SHARE_PASSWORD}@nas/media"),
                }],
                "tmdb_api_key": API_KEY,
                "example_setting": 42,
                "router_port_manual": 41000,
                "roku_port_manual": 41001,
            })
            .to_string(),
        );
        for (name, content) in [
            ("account-token", OLD_TOKEN),
            ("stun-token", "device-token-fixture"),
            ("managed-swarm-claim", "claim-fixture"),
            ("machine-id", "machine-id-fixture"),
            ("http_ca/ca.pem", "http-ca-fixture"),
            ("artwork-cache/ab/poster.jpg", "poster"),
            (MODEL, "model"),
            ("subtitles/film.en.vtt", "WEBVTT"),
            ("logs/server.log", "that computer's log"),
            ("transcodes/segment.ts", "transcode"),
        ] {
            computer.write(name, content);
        }
        let state = crate::state_db::StateDb::open(&computer.data)
            .await
            .unwrap();
        state
            .save_local_peer(&"ab".repeat(32), "Living room")
            .await
            .unwrap();
        state
            .save_http_media_device("roku-token-hash", "Bedroom")
            .await
            .unwrap();
        drop(state);
        let core = computer.start_on(&media, bind).await;
        let entry = core.library.list().await.unwrap()[0].entry_key.clone();
        let fingerprint = core.library.get(&entry).await.unwrap().unwrap().fingerprint;
        core.library
            .set_like(&entry, "viewer", "Viewer", true)
            .await
            .unwrap();
        for (id, source, path) in [
            (
                "downloaded",
                "opensubtitles",
                computer.path("subtitles/film.en.vtt"),
            ),
            ("sidecar", "whisper", media.join("Film.en.vtt")),
        ] {
            core.library
                .upsert_subtitle(&SubtitleRecord {
                    id: id.into(),
                    entry_key: entry.clone(),
                    language: "en".into(),
                    label: id.into(),
                    source: source.into(),
                    format: "vtt".into(),
                    file_path: path.to_str().unwrap().into(),
                    fingerprint: fingerprint.clone(),
                })
                .await
                .unwrap();
        }
        core.set_local_transcription_enabled(true);
        Self {
            computer,
            media,
            core,
            entry,
        }
    }

    /// Serving, with every background job free to run again.
    fn assert_running(&self) {
        assert!(self.core.is_serving());
        assert!(!self.core.is_serving_held());
        assert!(!self.core.scraping.load(Ordering::SeqCst));
        assert!(self.core.scan_lock.try_lock().is_ok());
        assert!(self.core.transcription.is_enabled());
        assert!(self.core.credits_detection.is_enabled());
        assert!(!blocks_start(&self.computer.data));
        assert!(!journal::out_dir(&self.computer.data).exists());
    }
}

fn quick() -> Tuning {
    Tuning {
        handshake: Duration::from_secs(5),
        keepalive: Duration::from_millis(100),
        silence: Duration::from_secs(2),
        account_wait: Duration::from_secs(3),
        account_poll: Duration::from_millis(20),
        commit_wait: Duration::from_secs(2),
        ..Default::default()
    }
}

/// A computer waiting to receive.
struct Waiting {
    status: Status,
    code: Code,
    cancel: watch::Sender<bool>,
    switch: mpsc::Sender<Switch>,
    task: JoinHandle<Result<Received, MoveError>>,
}

impl Waiting {
    async fn start(new: &Computer, service: &str, tuning: Tuning) -> Self {
        Self::with_core(new, service, tuning, None).await
    }

    async fn with_core(
        new: &Computer,
        service: &str,
        tuning: Tuning,
        own: Option<Arc<ServerCore>>,
    ) -> Self {
        let (cancel, cancelled) = watch::channel(false);
        let (switch, choices) = mpsc::channel(1);
        let status = Status::default();
        let options = ReceiveOptions {
            data_dir: new.data.clone(),
            name: "New computer".into(),
            account: AccountToken {
                token: NEW_TOKEN.into(),
                service_url: service.into(),
            },
            bind: "127.0.0.1:0".parse().unwrap(),
            own_core: Arc::new(move || own.clone()),
            tuning,
        };
        let shown = status.clone();
        let task = tokio::spawn(async move { receive(options, &shown, choices, cancelled).await });
        let code = Code(String::new());
        let mut waiting = Self {
            status,
            code,
            cancel,
            switch,
            task,
        };
        waiting.until(|s| s.code.is_some()).await;
        waiting.code = Code::parse(&waiting.status.get().code.unwrap()).unwrap();
        waiting
    }

    async fn until(&self, ready: impl FnMut(&MoveStatus) -> bool) {
        let mut status = self.status.subscribe();
        tokio::time::timeout(Duration::from_secs(20), status.wait_for(ready))
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "stuck at {:?}: {}",
                    self.status.get().phase,
                    self.status.get().message
                )
            })
            .unwrap();
    }

    fn code(&self) -> Code {
        self.code.clone()
    }

    fn address(&self) -> SocketAddr {
        parse_address(&self.status.get().addresses[0]).unwrap()
    }
}

struct Sending {
    cancel: watch::Sender<bool>,
    task: JoinHandle<Result<Sent, MoveError>>,
}

impl Sending {
    fn start(old: &Old, service: &str, target: SocketAddr, code: Code, tuning: Tuning) -> Self {
        let (cancel, cancelled) = watch::channel(false);
        let status = Status::default();
        let options = SendOptions {
            core: Arc::clone(&old.core),
            data_dir: old.computer.data.clone(),
            name: "Old computer".into(),
            account: AccountToken {
                token: OLD_TOKEN.into(),
                service_url: service.into(),
            },
            target,
            code,
            tuning,
        };
        let shown = status.clone();
        let task = tokio::spawn(async move { send(options, &shown, cancelled).await });
        Self { cancel, task }
    }
}

async fn one_account() -> String {
    account_service(&[(OLD_TOKEN, "ann"), (NEW_TOKEN, "ann")]).await
}

/// Two computers, connected and copying through `wire`.
async fn begin(
    old: &Old,
    new: &Computer,
    wire: &Wire,
    from: Tuning,
    to: Tuning,
) -> (Sending, Waiting) {
    let service = one_account().await;
    let waiting = Waiting::start(new, &service, to).await;
    let target = wire.start(waiting.address()).await;
    let sending = Sending::start(old, &service, target, waiting.code(), from);
    (sending, waiting)
}

/// The new computer found the media at `path`.
fn found_at(path: &Path) -> Switch {
    Switch {
        root_map: HashMap::from([("Movies".into(), path.to_string_lossy().into_owned())]),
    }
}

fn mode(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0o600
    }
}

// ---------------------------------------------------------------------------
// Moving
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_computer_takes_over_as_the_same_server() {
    // Something else holds the old server's TCP port, so it has to answer
    // "are you running?" on another one.
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let old = Old::start_on(SocketAddr::new("127.0.0.1".parse().unwrap(), port)).await;
    assert_ne!(old.core.pairing_port(), port);
    let new = Computer::fresh();
    let wire = Wire::default();
    let (sending, waiting) = begin(&old, &new, &wire, quick(), quick()).await;
    let code = waiting.code.clone();

    // Copied and waiting for the media folders. The old server still plays.
    waiting.until(|s| s.phase == Phase::Shares).await;
    let shown = waiting.status.get();
    assert_eq!(shown.roots[0].label, "Movies");
    assert_eq!(shown.roots[0].path, old.media.to_str().unwrap());
    assert_eq!(shown.roots[0].share.as_deref(), Some("smb://ann@nas/media"));
    assert_eq!(shown.peer_name.as_deref(), Some("Old computer"));
    assert!(!shown.keeps_safety_copy && shown.can_cancel && shown.code.is_none());
    assert!(old.core.is_serving());
    assert!(
        old.core.scan_lock.try_lock().is_err(),
        "scans wait for the move"
    );
    assert!(!old.core.transcription.is_enabled());
    // Watched while the copy was already done: it must still arrive.
    old.core
        .library
        .set_like(&old.entry, "late viewer", "Late", true)
        .await
        .unwrap();

    // Another computer mounts the share somewhere else.
    let mounted = new.tmp.path().join("mounted");
    std::fs::create_dir(&mounted).unwrap();
    std::fs::copy(old.media.join("Film.mp4"), mounted.join("Film.mp4")).unwrap();
    let untouched = std::fs::read_dir(&new.data).unwrap().count();
    waiting.switch.send(found_at(&mounted)).await.unwrap();
    assert_eq!(sending.task.await.unwrap().unwrap(), Sent::Moved);
    assert_eq!(waiting.task.await.unwrap().unwrap(), Received::Committed);
    assert_eq!(std::fs::read_dir(&new.data).unwrap().count(), untouched);

    // The old computer is off, even if the account sign-in wakes it, but
    // keeps everything.
    assert!(!old.core.is_serving());
    old.core.resume_serving();
    assert!(!old.core.is_serving());
    assert!(
        matches!(standing(&old.computer.data), Standing::MovedOut { name, .. } if name == "New computer")
    );
    assert!(
        old.computer.path("stun-token").exists() && old.computer.path("device-key.pem").exists()
    );

    // The new one installs at its next start.
    assert!(blocks_start(&new.data));
    let notice = finish_at_startup(&new.data).unwrap();
    assert!(notice.success, "{}", notice.message);
    assert!(finish_at_startup(&new.data).is_none());
    assert!(!blocks_start(&new.data) && !journal::in_dir(&new.data).exists());

    // It remembers whom to ask before starting this server another time.
    let peer = journal::twin(&new.data).unwrap().peer;
    assert_eq!(peer.name, "Old computer");
    // The new computer will ask where the old one actually answers.
    assert_eq!(peer.info_port, old.core.pairing_port());

    // It keeps its own sign-in, and nothing that should have stayed behind.
    assert_eq!(
        std::fs::read_to_string(new.path("account-token")).unwrap(),
        NEW_TOKEN
    );
    for absent in [
        "logs",
        "transcodes",
        "secrets.json",
        "move-out.json",
        "manifest.json",
    ] {
        assert!(!new.path(absent).exists(), "{absent}");
    }
    for (name, content) in [
        ("stun-token", "device-token-fixture"),
        ("managed-swarm-claim", "claim-fixture"),
        ("machine-id", "machine-id-fixture"),
        ("http_ca/ca.pem", "http-ca-fixture"),
        ("artwork-cache/ab/poster.jpg", "poster"),
        (MODEL, "model"),
        ("subtitles/film.en.vtt", "WEBVTT"),
    ] {
        assert_eq!(
            std::fs::read_to_string(new.path(name)).unwrap(),
            content,
            "{name}"
        );
    }
    for secret in [
        "account-token",
        "stun-token",
        "managed-swarm-claim",
        "device-key.pem",
        "settings.json",
    ] {
        assert_eq!(mode(&new.path(secret)), 0o600, "{secret}");
    }
    let settings = std::fs::read_to_string(new.path("settings.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(parsed["media_roots"][0]["path"], mounted.to_str().unwrap());
    assert_eq!(
        (&parsed["tmdb_api_key"], &parsed["example_setting"]),
        (&API_KEY.into(), &42.into())
    );
    assert!(!settings.contains(SHARE_PASSWORD) && !settings.contains("reconnect_url"));
    // The router still sends that port to the old computer.
    assert!(parsed.get("router_port_manual").is_none());
    assert!(parsed.get("roku_port_manual").is_none());

    // Same server: identity, paired devices, history, and paths that work here.
    // The standard port is free on the new computer. Use a separate UDP
    // address so both computers can keep their peer sockets open.
    drop(taken);
    let core = new
        .start_on(&mounted, (std::net::Ipv6Addr::LOCALHOST, port).into())
        .await;
    assert_eq!(core.identity.fingerprint, old.core.identity.fingerprint);
    let peer = journal::peer(&old.computer.data).unwrap();
    assert!(
        discovery::server_is_running(
            SocketAddr::new(peer.address, peer.info_port),
            &peer.fingerprint,
            Duration::from_secs(3),
        )
        .await,
        "the old computer must find the new one before restarting"
    );
    assert_eq!(core.local_peers().await.unwrap()[0].name, "Living room");
    assert_eq!(
        core.state_db.http_media_devices().await.unwrap()[0].name,
        "Bedroom"
    );
    for viewer in ["viewer", "late viewer"] {
        assert!(
            core.library
                .buzz_history(viewer, None)
                .await
                .unwrap()
                .liked
                .contains(&old.entry),
            "{viewer}"
        );
    }
    let tracks: BTreeMap<_, _> = core
        .library
        .subtitle_tracks(&old.entry)
        .await
        .unwrap()
        .into_iter()
        .map(|track| (track.id, PathBuf::from(track.file_path)))
        .collect();
    assert_eq!(tracks["downloaded"], new.path("subtitles/film.en.vtt"));
    assert_eq!(tracks["sidecar"], mounted.join("Film.en.vtt"));

    // Nothing readable crossed the network.
    for secret in [
        &code.0,
        &code.grouped(),
        OLD_TOKEN,
        NEW_TOKEN,
        API_KEY,
        SHARE_PASSWORD,
        MEDIA,
        "device-token-fixture",
        "claim-fixture",
        "PRIVATE KEY",
        "Old computer",
        "settings.json",
        "SQLite format",
    ] {
        assert!(!wire.carried(secret), "{secret}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_occupied_computer_keeps_its_previous_setup() {
    let old = Old::start().await;
    let new = Computer::occupied();
    let previous = read_fingerprint(&new.data);
    let wire = Wire::default();
    let (sending, waiting) = begin(&old, &new, &wire, quick(), quick()).await;
    waiting.until(|s| s.phase == Phase::Shares).await;
    assert!(waiting.status.get().keeps_safety_copy);
    waiting.switch.send(Switch::default()).await.unwrap();
    assert_eq!(sending.task.await.unwrap().unwrap(), Sent::Moved);
    assert_eq!(waiting.task.await.unwrap().unwrap(), Received::Committed);
    assert!(finish_at_startup(&new.data).unwrap().success);
    assert_eq!(read_fingerprint(&new.data), old.core.identity.fingerprint);
    let Standing::Clear {
        moved_in: Some(record),
    } = standing(&new.data)
    else {
        panic!()
    };
    assert_eq!(record.from, "Old computer");
    let kept = record.previous.unwrap();
    assert_eq!(
        std::fs::read_to_string(kept.join("precious.txt")).unwrap(),
        "keep me"
    );

    // Signing in again since then is not undone by going back.
    new.write("account-token", "newer-token");
    journal::schedule_undo(&new.data).unwrap();
    assert!(finish_at_startup(&new.data).unwrap().success);
    assert_eq!(read_fingerprint(&new.data), previous);
    assert_eq!(
        std::fs::read_to_string(new.path("precious.txt")).unwrap(),
        "keep me"
    );
    assert_eq!(
        std::fs::read_to_string(new.path("account-token")).unwrap(),
        "newer-token"
    );
    assert!(!kept.exists() && !blocks_start(&new.data));
    assert_eq!(standing(&new.data), Standing::Clear { moved_in: None });
    assert!(
        journal::schedule_undo(&new.data).is_err(),
        "nothing left to go back to"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_new_computers_own_server_stops_before_the_switch() {
    let old = Old::start().await;
    let new = Computer::occupied();
    let media = new.tmp.path().join("own-media");
    std::fs::create_dir(&media).unwrap();
    let own = new.start(&media).await;
    let service = one_account().await;
    // The old computer dies at the worst moment for the new one.
    let fatal = Tuning {
        kill_at: Some(Step::SourceBeforeCommit),
        ..quick()
    };
    let waiting = Waiting::with_core(&new, &service, quick(), Some(Arc::clone(&own))).await;
    let sending = Sending::start(&old, &service, waiting.address(), waiting.code(), fatal);
    waiting.until(|s| s.phase == Phase::Shares).await;
    assert!(own.is_serving(), "its own library plays during the copy");
    waiting.switch.send(Switch::default()).await.unwrap();
    assert!(matches!(
        sending.task.await.unwrap(),
        Err(MoveError::Killed)
    ));
    assert_eq!(waiting.task.await.unwrap().unwrap(), Received::InDoubt);
    assert!(!own.is_serving(), "off until the user chooses");

    // A move that stops before the switch hands it straight back.
    discard_in(&new.data).unwrap();
    own.release_serving();
    clear_out(&old.computer.data).unwrap();
    old.core.release_serving();
    let waiting = Waiting::with_core(&new, &service, quick(), Some(Arc::clone(&own))).await;
    let fatal = Tuning {
        kill_at: Some(Step::SourceBeforeJournal),
        ..quick()
    };
    let old = Old::start().await;
    let sending = Sending::start(&old, &service, waiting.address(), waiting.code(), fatal);
    waiting.until(|s| s.phase == Phase::Shares).await;
    waiting.switch.send(Switch::default()).await.unwrap();
    assert!(sending.task.await.unwrap().is_err());
    // Prepared but never told to go ahead, so it cannot know: stays off.
    assert_eq!(waiting.task.await.unwrap().unwrap(), Received::InDoubt);
    assert!(!own.is_serving());
}

// ---------------------------------------------------------------------------
// Getting in
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn wrong_codes_run_out_and_a_used_code_is_worthless() {
    let old = Old::start().await;
    let new = Computer::fresh();
    let before = new.contents();
    let service = one_account().await;
    let waiting = Waiting::start(&new, &service, quick()).await;
    let (address, right) = (waiting.address(), waiting.code());
    let wrong = Code::parse(if right == Code::parse("11111111").unwrap() {
        "22222222"
    } else {
        "1111-1111"
    })
    .unwrap();

    // Looking without guessing costs nothing.
    for _ in 0..20 {
        let mut probe = TcpStream::connect(address).await.unwrap();
        probe.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    }
    for left in (0..CODE_ATTEMPTS).rev() {
        let attempt = Sending::start(&old, &service, address, wrong.clone(), quick());
        match attempt.task.await.unwrap() {
            Err(MoveError::WrongCode { left: told }) => assert_eq!(told, left),
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        waiting.task.await.unwrap(),
        Err(MoveError::TooManyAttempts)
    ));
    // Now even the right code is refused: nobody is listening.
    let attempt = Sending::start(&old, &service, address, right, quick());
    assert!(attempt.task.await.unwrap().is_err());
    assert_eq!(new.contents(), before);
    old.assert_running();

    // One use: while it is being used, and afterwards.
    let waiting = Waiting::start(&new, &service, quick()).await;
    let (address, code) = (waiting.address(), waiting.code());
    let sending = Sending::start(&old, &service, address, code.clone(), quick());
    waiting.until(|s| s.phase == Phase::Shares).await;
    assert!(
        TcpStream::connect(address).await.is_err(),
        "stopped listening once connected"
    );
    sending.cancel.send_replace(true);
    assert!(matches!(
        sending.task.await.unwrap(),
        Err(MoveError::Cancelled)
    ));
    assert!(matches!(
        waiting.task.await.unwrap(),
        Err(MoveError::Stopped(_))
    ));
    assert!(TcpStream::connect(address).await.is_err());
    let again = Waiting::start(&new, &service, quick()).await;
    let reused = Sending::start(&old, &service, again.address(), code, quick());
    assert!(matches!(
        reused.task.await.unwrap(),
        Err(MoveError::WrongCode { .. })
    ));
    again.cancel.send_replace(true);
    assert!(matches!(
        again.task.await.unwrap(),
        Err(MoveError::Cancelled)
    ));

    // And not for long.
    let short = Tuning {
        code_lifetime: Duration::from_millis(50),
        ..quick()
    };
    let waiting = Waiting::start(&new, &service, short).await;
    let status = waiting.status.clone();
    assert!(matches!(
        waiting.task.await.unwrap(),
        Err(MoveError::Expired)
    ));
    assert!(status.get().code.is_none());
    assert_eq!(new.contents(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_account_is_refused_even_with_the_right_code() {
    let old = Old::start().await;
    let new = Computer::fresh();
    let before = new.contents();
    for accounts in [
        // Somebody else's computer.
        &[(OLD_TOKEN, "ann"), (NEW_TOKEN, "bob")][..],
        // Signed out on one end: the other cannot confirm anything.
        &[(OLD_TOKEN, "ann")][..],
        &[(NEW_TOKEN, "ann")][..],
    ] {
        let service = account_service(accounts).await;
        let tuning = Tuning {
            account_wait: Duration::from_millis(500),
            ..quick()
        };
        let waiting = Waiting::start(&new, &service, tuning.clone()).await;
        let sending = Sending::start(&old, &service, waiting.address(), waiting.code(), tuning);
        assert!(sending.task.await.unwrap().is_err());
        assert!(waiting.task.await.unwrap().is_err());
        assert_eq!(new.contents(), before);
        old.assert_running();
    }
    // A service that predates moving says so instead of failing oddly.
    let waiting = Waiting::start(
        &new,
        "http://127.0.0.1:9",
        Tuning {
            account_wait: Duration::from_millis(100),
            ..quick()
        },
    )
    .await;
    let sending = Sending::start(
        &old,
        "http://127.0.0.1:9",
        waiting.address(),
        waiting.code(),
        quick(),
    );
    assert!(waiting
        .task
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("same account"));
    assert!(sending.task.await.unwrap().is_err());
}

/// What somebody in the middle, or a stranger on the network, can do.
#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_learns_nothing_and_changes_nothing() {
    let old = Old::start().await;
    let new = Computer::fresh();
    let before = new.contents();

    // Only the local network, whatever is typed.
    for address in [
        "8.8.8.8",
        "1.2.3.4:8548",
        "example.com",
        "",
        "::ffff:8.8.8.8",
    ] {
        assert!(parse_address(address).is_err(), "{address}");
    }
    for address in [
        "192.168.1.20",
        " 10.0.0.2:9000 ",
        "fe80::1",
        "[fd00::1]:8548",
    ] {
        assert!(parse_address(address).is_ok(), "{address}");
    }

    // Altered in transit, early and late.
    for after in [200, 2_000, 60_000] {
        let wire = Wire::default();
        let (sending, waiting) = begin(&old, &new, &wire, quick(), quick()).await;
        wire.corrupt_after.store(after, Ordering::SeqCst);
        let sent = tokio::time::timeout(Duration::from_secs(30), sending.task);
        assert!(sent.await.unwrap().unwrap().is_err(), "{after}");
        // Damage before the code is proved only drops that connection.
        waiting.cancel.send_replace(true);
        assert!(waiting.task.await.unwrap().is_err());
        assert_eq!(new.contents(), before, "{after}");
        old.assert_running();
    }

    // Answering in the new computer's place without the code.
    let impostor = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = impostor.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = impostor.accept().await.unwrap();
        let mut guesses = 1;
        let guess = Code::parse("00000000").unwrap();
        let _ = channel::accept(stream, &guess, &mut guesses, &quick()).await;
    });
    let code = Code::parse("12345678").unwrap();
    let sending = Sending::start(&old, &one_account().await, address, code, quick());
    assert!(matches!(
        sending.task.await.unwrap(),
        Err(MoveError::WrongCode { .. })
    ));
    old.assert_running();
}

#[test]
fn codes_are_forgiving_to_type_and_never_shown_by_accident() {
    assert_eq!(Code::parse(" 1234 5678 "), Code::parse("12345678"));
    assert_eq!(Code::parse("1234-5678"), Code::parse("12345678"));
    for wrong in ["", "1234567", "123456789", "1234567a", "١٢٣٤٥٦٧٨"] {
        assert!(Code::parse(wrong).is_none(), "{wrong}");
    }
    let code = Code::generate();
    assert_eq!(code.grouped().len(), 9);
    assert!(Code::parse(&code.grouped()) == Some(code.clone()));
    let debug = format!("{code:?}");
    assert!(!debug.contains(&code.0), "{debug}");
    assert_ne!(Code::generate(), Code::generate());
}

// ---------------------------------------------------------------------------
// Stopping before the switch
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn stopping_before_the_switch_changes_nothing() {
    let old = Old::start().await;
    let new = Computer::occupied();
    let before = new.contents();
    for how in [
        "cancel old",
        "cancel new",
        "cut",
        "mid-copy",
        "no space",
        "power cut on new",
        "close new",
    ] {
        let wire = Wire::default();
        let mut from = quick();
        let mut to = quick();
        match how {
            "mid-copy" => from.kill_at = Some(Step::SourceMidCopy),
            "no space" => to.free_space = Some(1_000_000),
            "power cut on new" => to.kill_at = Some(Step::DestinationBeforePrepared),
            _ => {}
        }
        let (sending, mut waiting) = begin(&old, &new, &wire, from, to).await;
        if !matches!(how, "mid-copy" | "no space") {
            waiting.until(|s| s.phase == Phase::Shares).await;
        }
        match how {
            "cancel old" => drop(sending.cancel.send(true)),
            "cancel new" => drop(waiting.cancel.send(true)),
            "cut" => wire.cut(),
            "power cut on new" => waiting.switch.send(Switch::default()).await.unwrap(),
            // The app went away: nobody can say "switch" any more.
            "close new" => {
                let (gone, _) = mpsc::channel(1);
                drop(std::mem::replace(&mut waiting.switch, gone));
            }
            _ => {}
        }
        let (sent, received) = (sending.task.await.unwrap(), waiting.task.await.unwrap());
        let (sent, received) = (sent.unwrap_err(), received.unwrap_err());
        match how {
            "cancel old" => assert!(
                received.to_string().contains("cancelled on the other"),
                "{received}"
            ),
            "cancel new" => assert!(
                sent.to_string().contains("cancelled on the other"),
                "{sent}"
            ),
            "cut" => assert!(
                matches!((&sent, &received), (MoveError::Lost, MoveError::Lost)),
                "{sent} {received}"
            ),
            "no space" => {
                assert!(
                    received.to_string().contains("not enough free disk space"),
                    "{received}"
                );
                assert!(
                    sent.to_string().contains("not enough free disk space"),
                    "{sent}"
                );
            }
            _ => {}
        }
        old.assert_running();
        if how == "power cut on new" {
            // It comes back, notices, and clears up after itself.
            let notice = finish_at_startup(&new.data).unwrap();
            assert!(!notice.success && notice.message.contains("Nothing on this computer changed"));
        }
        assert_eq!(new.contents(), before, "{how}");
        assert!(finish_at_startup(&new.data).is_none(), "{how}");
    }

    // The old computer restarts mid-copy: nothing holds it back.
    std::fs::create_dir(journal::out_dir(&old.computer.data)).unwrap();
    assert!(finish_at_startup(&old.computer.data).is_none());
    old.assert_running();
}

/// A computer that proves the code and the account, then misbehaves.
#[tokio::test(flavor = "multi_thread")]
async fn unexpected_files_and_damage_are_refused() {
    use super::wire::{Message, Offer};
    let new = Computer::fresh();
    let before = new.contents();
    let service = one_account().await;
    let file = |name: &str| {
        vec![Message::File {
            name: name.into(),
            size: 1,
        }]
    };
    let cases: Vec<(&str, Vec<Message>)> = vec![
        ("escape", file("../evil")),
        ("absolute", file("/etc/passwd")),
        ("nested escape", file("models/../../evil")),
        ("drive", file("artwork-cache/C:evil")),
        ("backslash", file("subtitles\\..\\evil")),
        ("account", file("account-token")),
        ("journal", file("move-out.json")),
        ("log", file("logs/server.log")),
        ("unknown", file("evil.sh")),
        (
            "damage",
            vec![
                Message::File {
                    name: "settings.json".into(),
                    size: 0,
                },
                Message::FileEnd {
                    sha256: "00".repeat(32),
                },
            ],
        ),
        (
            "twice",
            vec![
                Message::File {
                    name: "machine-id".into(),
                    size: 0,
                },
                Message::FileEnd {
                    sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                        .into(),
                },
                Message::File {
                    name: "machine-id".into(),
                    size: 0,
                },
            ],
        ),
        ("nothing", vec![Message::CopyDone]),
        ("early commit", vec![Message::Commit]),
    ];
    for (what, messages) in cases {
        let waiting = Waiting::start(&new, &service, quick()).await;
        let stream = TcpStream::connect(waiting.address()).await.unwrap();
        let mut rogue = channel::connect(stream, &waiting.code(), &quick())
            .await
            .unwrap();
        let account = AccountToken {
            token: OLD_TOKEN.into(),
            service_url: service.clone(),
        };
        account::check_same_account(
            &account,
            &rogue.session,
            swarm_core::rest::MoveRole::Source,
            &quick(),
        )
        .await
        .unwrap();
        let offer = Offer {
            name: "Rogue".into(),
            version: "0.0.1".into(),
            os: "macos".into(),
            fingerprint: "ab".repeat(32),
            data_dir: "/old".into(),
            info_port: 1,
            total_bytes: 10,
            core_bytes: 10,
        };
        rogue.tx.message(&Message::Offer(offer)).await.unwrap();
        assert!(matches!(
            rogue.rx.message().await,
            Ok(Message::Accept { .. })
        ));
        for message in &messages {
            let _ = rogue.tx.message(message).await;
        }
        let refused = waiting.task.await.unwrap();
        assert!(
            matches!(refused, Err(MoveError::Failed(_))),
            "{what}: {refused:?}"
        );
        assert_eq!(new.contents(), before, "{what}");
        assert!(!new.tmp.path().join("evil").exists());
    }

    // A newer server's databases could not be opened here.
    let waiting = Waiting::start(&new, &service, quick()).await;
    let stream = TcpStream::connect(waiting.address()).await.unwrap();
    let rogue = channel::connect(stream, &waiting.code(), &quick())
        .await
        .unwrap();
    let account = AccountToken {
        token: OLD_TOKEN.into(),
        service_url: service.clone(),
    };
    account::check_same_account(
        &account,
        &rogue.session,
        swarm_core::rest::MoveRole::Source,
        &quick(),
    )
    .await
    .unwrap();
    let offer = Offer {
        name: "Newer".into(),
        version: "999.0.0".into(),
        os: "macos".into(),
        fingerprint: "ab".repeat(32),
        data_dir: "/old".into(),
        info_port: 1,
        total_bytes: 10,
        core_bytes: 10,
    };
    rogue.tx.message(&Message::Offer(offer)).await.unwrap();
    assert!(waiting
        .task
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .contains("older version"));
}

/// A media folder that cannot be right is asked about again, rather than
/// ending a move that has already copied everything.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_folder_choice_can_be_corrected() {
    let old = Old::start().await;
    let new = Computer::fresh();
    let wire = Wire::default();
    let (sending, waiting) = begin(&old, &new, &wire, quick(), quick()).await;
    waiting.until(|s| s.phase == Phase::Shares).await;
    waiting
        .switch
        .send(found_at(Path::new("  ")))
        .await
        .unwrap();
    waiting
        .until(|s| s.message.contains("media path is empty"))
        .await;
    assert_eq!(waiting.status.get().phase, Phase::Shares);
    waiting.switch.send(Switch::default()).await.unwrap();
    assert_eq!(sending.task.await.unwrap().unwrap(), Sent::Moved);
    assert_eq!(waiting.task.await.unwrap().unwrap(), Received::Committed);
}

// ---------------------------------------------------------------------------
// Failing during the switch
// ---------------------------------------------------------------------------

/// Power cuts at every point of the switch, on either computer. Whatever
/// happens, the two never both run, and the user can finish with either.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_switch_never_leaves_two_servers_running() {
    for (step, on_source) in [
        (Step::SourceBeforeJournal, true),
        (Step::SourceBeforeCommit, true),
        (Step::SourceAfterCommit, true),
        (Step::DestinationBeforePrepared, false),
        (Step::DestinationAfterPrepared, false),
        (Step::DestinationBeforeCommit, false),
        (Step::DestinationBeforeAck, false),
    ] {
        let old = Old::start().await;
        let new = Computer::occupied();
        let own = read_fingerprint(&new.data);
        let moved = old.core.identity.fingerprint.clone();
        let wire = Wire::default();
        let fatal = Tuning {
            kill_at: Some(step),
            ..quick()
        };
        let (from, to) = if on_source {
            (fatal, quick())
        } else {
            (quick(), fatal)
        };
        let (sending, waiting) = begin(&old, &new, &wire, from, to).await;
        waiting.until(|s| s.phase == Phase::Shares).await;
        waiting.switch.send(Switch::default()).await.unwrap();
        let (sent, received) = (sending.task.await.unwrap(), waiting.task.await.unwrap());

        // Both restart. Who may run the moved server by itself now?
        let notice = finish_at_startup(&new.data);
        assert!(finish_at_startup(&old.computer.data).is_none());
        let old_runs = !blocks_start(&old.computer.data);
        let new_runs = !blocks_start(&new.data) && read_fingerprint(&new.data) == moved;
        assert!(!(old_runs && new_runs), "{step:?}: {sent:?} {received:?}");
        assert_eq!(
            old_runs,
            old.core.is_serving(),
            "{step:?}: a live process agrees with its record"
        );

        // The new computer's user may yet choose it while the old one is out
        // of reach, so the old one must know to ask before it starts.
        if blocks_start(&new.data) || new_runs {
            let twin = journal::twin(&old.computer.data).unwrap();
            assert_eq!(twin.peer.fingerprint, moved, "{step:?}");
        }

        match step {
            // The old computer never reached the point of no return.
            Step::SourceBeforeJournal
            | Step::DestinationBeforePrepared
            | Step::DestinationAfterPrepared
                if old_runs => {}
            // The new computer knows it took over; only the old one wonders.
            Step::SourceAfterCommit | Step::DestinationBeforeAck => {
                assert!(new_runs && notice.unwrap().success, "{step:?}");
                assert!(!old_runs, "{step:?}");
                assert!(matches!(
                    standing(&old.computer.data),
                    Standing::SendInDoubt { .. }
                ));
                confirm_out(&old.computer.data).unwrap();
                assert!(matches!(
                    standing(&old.computer.data),
                    Standing::MovedOut { .. }
                ));
                assert!(blocks_start(&old.computer.data));
                // Going back to the old computer stays possible.
                clear_out(&old.computer.data).unwrap();
                old.core.release_serving();
                old.assert_running_again();
                continue;
            }
            // Neither knows: both stay off.
            _ => {
                assert!(!old_runs && !new_runs, "{step:?}: {sent:?} {received:?}");
                assert!(
                    matches!(standing(&old.computer.data), Standing::SendInDoubt { .. }),
                    "{step:?}"
                );
            }
        }
        if step == Step::DestinationBeforePrepared {
            assert!(!blocks_start(&new.data));
            assert_eq!(read_fingerprint(&new.data), own);
            continue;
        }

        // The new computer is waiting for its user either way.
        assert!(
            matches!(standing(&new.data), Standing::ReceiveInDoubt { .. }),
            "{step:?}"
        );
        assert!(notice.is_none());
        if matches!(step, Step::SourceBeforeCommit) {
            // Choice one: use the new computer.
            commit_in(&new.data).unwrap();
            assert!(finish_at_startup(&new.data).unwrap().success);
            assert_eq!(read_fingerprint(&new.data), moved);
        } else {
            // Choice two: keep the old one; the new one is as it was.
            discard_in(&new.data).unwrap();
            assert_eq!(read_fingerprint(&new.data), own);
            assert_eq!(
                std::fs::read_to_string(new.path("precious.txt")).unwrap(),
                "keep me"
            );
            clear_out(&old.computer.data).unwrap();
            old.core.release_serving();
            assert!(old.core.is_serving());
        }
        assert!(!blocks_start(&new.data));
    }
}

impl Old {
    fn assert_running_again(&self) {
        assert!(self.core.is_serving() && !blocks_start(&self.computer.data));
    }
}

/// The question "is the other computer still running this server?" that
/// guards every way of bringing one of the two back.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_twin_is_noticed() {
    let old = Old::start().await;
    let address = SocketAddr::new("127.0.0.1".parse().unwrap(), old.core.pairing_port());
    let wait = Duration::from_secs(2);
    let fingerprint = &old.core.identity.fingerprint;
    assert!(discovery::server_is_running(address, fingerprint, wait).await);
    assert!(!discovery::server_is_running(address, &"00".repeat(32), wait).await);
    assert_eq!(
        discovery::latest_claim(address, fingerprint, wait).await,
        Some(0)
    );
    old.core.hold_serving();
    assert!(!discovery::server_is_running(address, fingerprint, wait).await);
    assert_eq!(
        discovery::latest_claim(address, fingerprint, wait).await,
        None
    );
    old.core.release_serving();
    assert!(discovery::server_is_running(address, fingerprint, wait).await);
}

/// Signing out during a move wins over everything else.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_server_remembers_whether_it_should_serve() {
    let old = Old::start().await;
    old.core.hold_serving();
    old.core.hold_serving();
    old.core.stop_serving();
    old.core.release_serving();
    assert!(!old.core.is_serving(), "signed out while held");
    old.core.hold_serving();
    old.core.resume_serving();
    assert!(!old.core.is_serving(), "held");
    old.core.release_serving();
    assert!(old.core.is_serving(), "signed in while held");
    old.core.release_serving();
    assert!(old.core.is_serving());
}

/// A gigabyte passes through without ever being in memory.
/// `SWARM_MOVE_TEST_MB=1024` runs it at full size.
#[tokio::test(flavor = "multi_thread")]
async fn memory_stays_bounded_however_large_the_server() {
    let megabytes: u64 = std::env::var("SWARM_MOVE_TEST_MB")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(256);
    let old = Old::start().await;
    let model = std::fs::File::create(old.computer.path("models/whisper/large.bin")).unwrap();
    model.set_len(megabytes * 1024 * 1024).unwrap();
    let new = Computer::fresh();
    let pid = sysinfo::get_current_pid().unwrap();
    let mut system = sysinfo::System::new();
    let mut resident = move || {
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        system.process(pid).unwrap().memory()
    };
    let patient = Tuning {
        silence: Duration::from_secs(60),
        ..quick()
    };
    let service = one_account().await;
    let before = resident();
    let waiting = Waiting::start(&new, &service, patient.clone()).await;
    let sending = Sending::start(&old, &service, waiting.address(), waiting.code(), patient);
    let mut peak = before;
    while waiting.status.get().phase != Phase::Shares {
        assert!(!waiting.task.is_finished() && !sending.task.is_finished());
        peak = peak.max(resident());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let copied = waiting.status.get().done_bytes;
    assert!(copied >= megabytes * 1024 * 1024);
    let grown = peak.saturating_sub(before) / (1024 * 1024);
    println!("{megabytes} MB moved with {grown} MB of extra memory");
    // Other tests share the process, so this is generous, but holding the
    // file in memory on either side would be far beyond it.
    assert!(grown < 128, "{grown} MB of extra memory for {megabytes} MB");
    sending.cancel.send_replace(true);
    assert!(sending.task.await.unwrap().is_err());
    assert!(waiting.task.await.unwrap().is_err());
}

//! The computer handing its server over.

use super::account::check_same_account;
use super::channel::{self, unexpected, Channel, CHUNK};
use super::journal::{self, OutPhase, Peer};
use super::pause::Pause;
use super::wire::{Message, Offer};
use super::{cancelled, Cancel, Code, MoveError, Phase, Role, Status, Step, Tuning};
use crate::backup::{self, ALWAYS_FILES, OPTIONAL_DIRS};
use crate::{AccountToken, ServerCore};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use swarm_core::rest::MoveRole;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

pub struct SendOptions {
    /// The running server.
    pub core: Arc<ServerCore>,
    pub data_dir: PathBuf,
    /// This computer's name, shown on the other one.
    pub name: String,
    pub account: AccountToken,
    pub target: SocketAddr,
    pub code: Code,
    pub tuning: Tuning,
}

/// How a move that got as far as the switch ended on the source.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// The other computer is the server now.
    Moved,
    /// The connection dropped before the other computer confirmed. This one
    /// stays off until the user chooses; see [`journal::standing`].
    InDoubt,
}

/// Move this server to `options.target`. An error means that nothing was
/// switched over and this server is running as before.
pub async fn send(
    options: SendOptions,
    status: &Status,
    cancel: Cancel,
) -> Result<Sent, MoveError> {
    status.update(|s| {
        *s = super::MoveStatus {
            role: Some(Role::Send),
            phase: Phase::Connecting,
            message: "Connecting to the other computer.".into(),
            can_cancel: true,
            ..Default::default()
        }
    });
    let mut channel = tokio::select! {
        biased;
        () = cancelled(&cancel) => return Err(MoveError::Cancelled),
        channel = connect(&options) => channel?,
    };
    let tx = channel.tx.clone();
    let result = run(&options, &mut channel, status, &cancel).await;
    if let Err(error) = &result {
        if !matches!(
            error,
            MoveError::Lost | MoveError::Stopped(_) | MoveError::Killed
        ) {
            let reason = error.for_peer();
            let _ = tx.message(&Message::Abort { reason }).await;
        }
    }
    result
}

async fn connect(options: &SendOptions) -> Result<Channel, MoveError> {
    if !crate::lan::is_lan_address(options.target.ip()) {
        return Err(MoveError::failed(
            "The other computer must be on the same home network.",
        ));
    }
    let stream = tokio::time::timeout(options.tuning.handshake, TcpStream::connect(options.target));
    let Ok(Ok(stream)) = stream.await else {
        return Err(MoveError::failed(
            "The other computer could not be reached. Check that it is showing a code and that its firewall allows SWARM.",
        ));
    };
    channel::connect(stream, &options.code, &options.tuning).await
}

async fn run(
    options: &SendOptions,
    channel: &mut Channel,
    status: &Status,
    cancel: &Cancel,
) -> Result<Sent, MoveError> {
    let work = WorkDir::create(&options.data_dir)?;
    let (mut pause, sent, peer_name) = tokio::select! {
        biased;
        () = cancelled(cancel) => return Err(MoveError::Cancelled),
        copied = copy(options, channel, &work, status) => copied?,
    };
    status.update(|s| {
        s.phase = Phase::Switching;
        s.message = "Switching over. Keep both computers on.".into();
        s.can_cancel = false;
    });

    let peer = Peer {
        name: peer_name,
        address: options.target.ip(),
        // The destination normally answers on the shared peer port. Only
        // our own TCP listener had to fall back if that port was busy here.
        info_port: options.core.listen_addr.port(),
        fingerprint: options.core.identity.fingerprint.clone(),
    };
    journal::expect_twin(&options.data_dir, &peer)?;
    // Nothing is served from here on, so what is sent next is final.
    pause.stop_serving();
    let files = core_files(&options.data_dir, &work.0.join("snapshot")).await?;
    for file in &files {
        if sent.get(&file.name) != Some(&file.sha256().await?) {
            send_file(file, channel, |_| ()).await?;
        }
    }
    channel.tx.message(&Message::SyncDone).await?;
    let Message::Prepared = channel.rx.message().await? else {
        return Err(unexpected());
    };

    let tuning = &options.tuning;
    tuning.step(Step::SourceBeforeJournal)?;
    if let Err(error) = journal::record_out(&options.data_dir, OutPhase::HandingOver, peer.clone())
    {
        let _ = journal::clear_out(&options.data_dir);
        return Err(error.into());
    }
    // The other computer may take over at any moment from here, so nothing
    // short of its own word starts this server again.
    pause.set_resume(false);
    tuning.step(Step::SourceBeforeCommit)?;
    let answer = async {
        channel.tx.message(&Message::Commit).await?;
        tuning.step(Step::SourceAfterCommit)?;
        channel.rx.message().await
    };
    match tokio::time::timeout(tuning.commit_wait, answer).await {
        Ok(Ok(Message::Committed)) => {
            if let Err(error) = journal::record_out(&options.data_dir, OutPhase::Moved, peer) {
                // Still off, but the user will be asked what happened.
                tracing::error!(%error, "could not record that the server moved");
                return Ok(Sent::InDoubt);
            }
            Ok(Sent::Moved)
        }
        // It could not take over after all, and says so itself.
        Ok(Err(MoveError::Stopped(reason))) => {
            journal::clear_out(&options.data_dir)?;
            pause.set_resume(true);
            Err(MoveError::Stopped(reason))
        }
        Ok(Err(MoveError::Killed)) => Err(MoveError::Killed),
        _ => Ok(Sent::InDoubt),
    }
}

/// Everything up to the point where the user on the other computer asks for
/// the switch. Returns the held pause, what was sent, and who it was sent to.
async fn copy(
    options: &SendOptions,
    channel: &mut Channel,
    work: &WorkDir,
    status: &Status,
) -> Result<(Pause, HashMap<String, String>, String), MoveError> {
    status.phase(
        Phase::Checking,
        "Checking that both computers use the same SWARM account.",
    );
    check_same_account(
        &options.account,
        &channel.session,
        MoveRole::Source,
        &options.tuning,
    )
    .await?;

    status.phase(Phase::Preparing, "Pausing background work.");
    let pause = Pause::start(&options.core, status).await;
    status.phase(Phase::Preparing, "Preparing the copy.");
    let core = core_files(&options.data_dir, &work.0.join("snapshot")).await?;
    let trees = rebuildable_files(&options.data_dir)?;
    let size = |files: &[Item]| files.iter().map(|file| file.size).sum::<u64>();
    let core_bytes = size(&core);
    let total = core_bytes + size(&trees);
    channel
        .tx
        .message(&Message::Offer(Offer {
            name: options.name.clone(),
            version: env!("CARGO_PKG_VERSION").into(),
            os: std::env::consts::OS.into(),
            fingerprint: options.core.identity.fingerprint.clone(),
            data_dir: options.data_dir.to_string_lossy().into_owned(),
            info_port: options.core.pairing_port(),
            total_bytes: total,
            core_bytes,
        }))
        .await?;
    let Message::Accept { name } = channel.rx.message().await? else {
        return Err(unexpected());
    };
    status.update(|s| {
        s.phase = Phase::Copying;
        s.message = format!("Copying to {name}.");
        s.peer_name = Some(name.clone());
        s.total_bytes = total;
    });

    let mut sent = HashMap::new();
    let mut done = 0;
    for (index, file) in core.iter().chain(&trees).enumerate() {
        if index == 1 {
            options.tuning.step(Step::SourceMidCopy)?;
        }
        let hash = send_file(file, channel, |bytes| {
            done += bytes;
            status.update(|s| {
                s.done_bytes = done;
                s.total_bytes = s.total_bytes.max(done);
            });
        })
        .await?;
        sent.insert(file.name.clone(), hash);
    }
    channel.tx.message(&Message::CopyDone).await?;
    let Message::Copied = channel.rx.message().await? else {
        return Err(unexpected());
    };
    status.phase(Phase::Shares, format!("Copied. Continue on {name}."));
    let Message::SwitchRequest = channel.rx.message().await? else {
        return Err(unexpected());
    };
    Ok((pause, sent, name))
}

/// Streams one file and returns its checksum.
async fn send_file(
    file: &Item,
    channel: &mut Channel,
    mut sent: impl FnMut(u64),
) -> Result<String, MoveError> {
    let mut reader = file.open().await?;
    let begin = Message::File {
        name: file.name.clone(),
        size: file.size,
    };
    let mut hash = Sha256::new();
    let mut step = channel.tx.message(&begin).await;
    while step.is_ok() {
        let mut chunk = vec![0u8; CHUNK];
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            let sha256 = hex::encode(hash.finalize());
            step = channel
                .tx
                .message(&Message::FileEnd {
                    sha256: sha256.clone(),
                })
                .await;
            if step.is_ok() {
                return Ok(sha256);
            }
            break;
        }
        chunk.truncate(n);
        hash.update(&chunk);
        step = channel.tx.data(chunk).await;
        sent(n as u64);
    }
    // The connection is gone. If the other computer said why, pass that on.
    Err(match channel.rx.message().await {
        Err(error) => error,
        Ok(_) => MoveError::Lost,
    })
}

// ---------------------------------------------------------------------------
// What is sent
// ---------------------------------------------------------------------------

struct Item {
    /// Relative to the data directory, `/`-separated.
    name: String,
    content: Content,
    size: u64,
}

enum Content {
    File(PathBuf),
    /// Credentials, which are never written to disk on the way.
    Memory(Vec<u8>),
}

impl Item {
    fn file(name: String, path: PathBuf) -> std::io::Result<Self> {
        let size = std::fs::metadata(&path)?.len();
        Ok(Self {
            name,
            content: Content::File(path),
            size,
        })
    }

    fn memory(name: &str, bytes: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            size: bytes.len() as u64,
            content: Content::Memory(bytes),
        }
    }

    async fn open(&self) -> std::io::Result<Box<dyn tokio::io::AsyncRead + Send + Unpin + '_>> {
        Ok(match &self.content {
            Content::File(path) => Box::new(tokio::fs::File::open(path).await?),
            Content::Memory(bytes) => Box::new(&bytes[..]),
        })
    }

    async fn sha256(&self) -> std::io::Result<String> {
        let mut reader = self.open().await?;
        let mut hash = Sha256::new();
        let mut chunk = vec![0u8; CHUNK];
        loop {
            let n = reader.read(&mut chunk).await?;
            if n == 0 {
                return Ok(hex::encode(hash.finalize()));
            }
            hash.update(&chunk[..n]);
        }
    }
}

/// Everything that makes this server what it is, as of now: databases as
/// consistent snapshots in `snapshots`, settings, identity and credentials.
async fn core_files(data_dir: &Path, snapshots: &Path) -> Result<Vec<Item>, MoveError> {
    journal::create_private_dir(snapshots)?;
    let mut items = Vec::new();
    for name in ["library.sqlite", "server-state.sqlite"] {
        let snapshot = snapshots.join(name);
        backup::snapshot_db(&data_dir.join(name), &snapshot).await?;
        if snapshot.exists() {
            items.push(Item::file(name.into(), snapshot)?);
        }
    }
    for name in ALWAYS_FILES {
        let path = data_dir.join(name);
        if *name == "settings.json" {
            items.push(Item::memory(name, portable_settings(&path)?));
        } else if path.is_file() {
            items.push(Item::file(name.to_string(), path)?);
        }
    }
    items.push(Item::memory("secrets.json", secrets(data_dir)?));
    for dir in ["http_ca", "subtitles"] {
        items.extend(files_in(data_dir, dir)?);
    }
    Ok(items)
}

/// Large, and rebuilt by the server if anything is missing, so they are
/// copied once and not again at the switch.
fn rebuildable_files(data_dir: &Path) -> Result<Vec<Item>, MoveError> {
    let mut items = Vec::new();
    for dir in OPTIONAL_DIRS.iter().filter(|dir| **dir != "http_ca") {
        items.extend(files_in(data_dir, dir)?);
    }
    Ok(items)
}

fn files_in(data_dir: &Path, name: &str) -> Result<Vec<Item>, MoveError> {
    let dir = data_dir.join(name);
    let mut found = Vec::new();
    if dir.is_dir() && !dir.is_symlink() {
        backup::collect_dir(&dir, &format!("{name}/"), &mut found)?;
    }
    Ok(found
        .into_iter()
        .filter(|(_, file)| {
            let portable = backup::portable_entry_in(file, name);
            if !portable {
                tracing::warn!(
                    dir = name,
                    "leaving out a file whose name some systems cannot store"
                );
            }
            portable
        })
        // A cache entry may be evicted between listing and opening it.
        .filter_map(|(path, file)| Item::file(file, path).ok())
        .collect())
}

/// The same credentials a backup carries. The account sign-in is not among
/// them: the other computer has its own.
fn secrets(data_dir: &Path) -> Result<Vec<u8>, MoveError> {
    let secrets = backup::read_secrets(data_dir, "", true)?;
    Ok(serde_json::to_vec(&secrets).expect("credentials serialize"))
}

/// SWARM never stores a share password, but somebody may have put one into
/// an address by hand, and the move promises not to pass any on. A port
/// forwarded by hand stays behind too: the router still sends it here.
fn portable_settings(path: &Path) -> Result<Vec<u8>, MoveError> {
    let unreadable = |_| MoveError::failed("This server's settings could not be read.");
    let mut settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path)?).map_err(unreadable)?;
    for root in settings["media_roots"].as_array_mut().into_iter().flatten() {
        if let Some(url) = root.get_mut("reconnect_url") {
            if let Some(clean) = url.as_str().and_then(without_password) {
                *url = clean.into();
            }
        }
    }
    if let Some(settings) = settings.as_object_mut() {
        settings.remove("router_port_manual");
        settings.remove("roku_port_manual");
    }
    serde_json::to_vec_pretty(&settings).map_err(unreadable)
}

/// `smb://user:secret@nas/share` becomes `smb://user@nas/share`.
fn without_password(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("//")?;
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let (user, host) = authority.rsplit_once('@')?;
    let (user, _password) = user.split_once(':')?;
    Some(format!("{scheme}//{user}@{host}{path}"))
}

/// Snapshots on their way out, removed again whatever happens.
struct WorkDir(PathBuf);

impl WorkDir {
    fn create(data_dir: &Path) -> Result<Self, MoveError> {
        let dir = journal::out_dir(data_dir);
        journal::create_private_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        // Slow only when a huge database was snapshotted; never worth
        // holding up a switch for, and cleared at startup otherwise.
        for _ in 0..3 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::without_password;

    #[test]
    fn share_passwords_are_left_behind() {
        assert_eq!(
            without_password("smb://ann:p%40ss:w0rd@nas.local/media/x").as_deref(),
            Some("smb://ann@nas.local/media/x")
        );
        assert_eq!(
            without_password("smb://ann:a@b@nas/media").as_deref(),
            Some("smb://ann@nas/media")
        );
        // Nothing to remove.
        for url in [
            "smb://ann@nas/media",
            "smb://nas/a:b@c",
            "/Volumes/media",
            "",
        ] {
            assert_eq!(without_password(url), None, "{url}");
        }
    }
}

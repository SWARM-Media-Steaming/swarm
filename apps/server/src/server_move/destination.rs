//! The computer taking a server over.

use super::account::check_same_account;
use super::channel::{self, unexpected, Channel, Frame, Receiver};
use super::journal::{self, Peer};
use super::wire::{Message, Offer};
use super::{
    cancelled, discovery, now_ms, Cancel, Code, MoveError, MoveRoot, MoveStatus, Phase, Role,
    Status, Step, Tuning, CODE_ATTEMPTS,
};
use crate::backup::{self, BackupManifest, RestoreOptions, StagedRestore};
use crate::{AccountToken, ServerCore};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use swarm_core::rest::MoveRole;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// Kept free on top of what the move needs.
const DISK_RESERVE: u64 = 256 * 1024 * 1024;

/// Downloaded subtitles are part of a move (their location is rewritten),
/// though not of a backup file.
const SUBTITLES: &str = "subtitles";

/// Without these there is no server to take over.
const REQUIRED: &[&str] = &[
    "settings.json",
    "device-cert.pem",
    "device-key.pem",
    "library.sqlite",
    "server-state.sqlite",
    "secrets.json",
];

pub struct ReceiveOptions {
    pub data_dir: PathBuf,
    /// This computer's name, shown on the other one.
    pub name: String,
    pub account: AccountToken,
    /// Preferred address; another port is used if this one is taken.
    pub bind: SocketAddr,
    /// This computer's own server, if one is running by the time of the
    /// switch.
    pub own_core: Arc<dyn Fn() -> Option<Arc<ServerCore>> + Send + Sync>,
    pub tuning: Tuning,
}

/// The user's go-ahead from the list of media folders.
#[derive(Debug, Clone, Default)]
pub struct Switch {
    /// Media folder label to its path on this computer.
    pub root_map: HashMap<String, String>,
}

/// How a move that got as far as the switch ended on the destination.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// This computer is the server, from the next start.
    Committed,
    /// The connection dropped before the other computer confirmed. This one
    /// stays off until the user chooses; see [`journal::standing`].
    InDoubt,
}

/// Show a code and take over the server of whoever proves to know it. An
/// error means that nothing on this computer changed.
pub async fn receive(
    options: ReceiveOptions,
    status: &Status,
    mut switch: mpsc::Receiver<Switch>,
    cancel: Cancel,
) -> Result<Received, MoveError> {
    status.update(|s| {
        *s = MoveStatus {
            role: Some(Role::Receive),
            phase: Phase::Waiting,
            can_cancel: true,
            ..Default::default()
        }
    });
    let (mut channel, remote) = tokio::select! {
        biased;
        () = cancelled(&cancel) => return Err(MoveError::Cancelled),
        connected = listen(&options, status) => connected?,
    };
    let tx = channel.tx.clone();
    let result = run(&options, &mut channel, remote, status, &mut switch, &cancel).await;
    match &result {
        Err(MoveError::Killed) | Ok(_) => {}
        Err(error) => {
            // Discard first: the other computer may start serving the moment
            // it hears that this one will not.
            let discarded = journal::discard_in(&options.data_dir);
            if let Err(error) = &discarded {
                tracing::warn!(%error, "could not clean up after a move");
            }
            if discarded.is_ok() && !matches!(error, MoveError::Lost | MoveError::Stopped(_)) {
                let reason = error.for_peer();
                let _ = tx.message(&Message::Abort { reason }).await;
            }
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Connecting
// ---------------------------------------------------------------------------

/// Listens only until somebody proves the code, it expires, or the guesses
/// run out.
async fn listen(options: &ReceiveOptions, status: &Status) -> Result<(Channel, IpAddr), MoveError> {
    let tuning = &options.tuning;
    let listener = match TcpListener::bind(options.bind).await {
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((options.bind.ip(), 0)).await?
        }
        bound => bound?,
    };
    let address = listener.local_addr()?;
    let _announced = discovery::advertise(&options.name, address);
    let code = Code::generate();
    status.update(|s| {
        s.code = Some(code.grouped());
        s.code_expires_at_ms = Some(now_ms() + tuning.code_lifetime.as_millis() as i64);
        s.addresses = vec![shown_address(address)];
        s.message = "Waiting for the other computer.".into();
    });
    let connected = async {
        let mut attempts = CODE_ATTEMPTS;
        loop {
            let (stream, remote) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
            };
            if !crate::lan::is_lan_address(remote.ip()) {
                continue;
            }
            match admit(stream, &code, &mut attempts, tuning).await {
                Ok(channel) => return Ok((channel, remote.ip().to_canonical())),
                Err(MoveError::WrongCode { left: 0 } | MoveError::TooManyAttempts) => {
                    return Err(MoveError::TooManyAttempts)
                }
                Err(MoveError::WrongCode { left }) => status.update(|s| {
                    s.message = format!(
                        "A wrong code was entered. {left} {} left.",
                        if left == 1 { "try" } else { "tries" }
                    );
                }),
                Err(_) => {}
            }
        }
    };
    let result = tokio::time::timeout(tuning.code_lifetime, connected)
        .await
        .unwrap_or(Err(MoveError::Expired));
    // Used or not, this code is finished.
    status.update(|s| {
        s.code = None;
        s.code_expires_at_ms = None;
        s.addresses.clear();
    });
    result
}

async fn admit(
    stream: TcpStream,
    code: &Code,
    attempts: &mut u8,
    tuning: &Tuning,
) -> Result<Channel, MoveError> {
    channel::accept(stream, code, attempts, tuning).await
}

/// What to type on the other computer. The port only when it is unusual.
fn shown_address(listening: SocketAddr) -> String {
    let ip = if listening.ip().is_unspecified() {
        swarm_p2p::local_addr::detect_local_ipv4()
    } else {
        listening.ip()
    };
    if listening.port() == super::DEFAULT_PORT {
        ip.to_string()
    } else {
        SocketAddr::new(ip, listening.port()).to_string()
    }
}

// ---------------------------------------------------------------------------
// Copying and switching
// ---------------------------------------------------------------------------

async fn run(
    options: &ReceiveOptions,
    channel: &mut Channel,
    remote: IpAddr,
    status: &Status,
    switch: &mut mpsc::Receiver<Switch>,
    cancel: &Cancel,
) -> Result<Received, MoveError> {
    let (mut inbox, offer, choice) = tokio::select! {
        biased;
        () = cancelled(cancel) => return Err(MoveError::Cancelled),
        ready = copy(options, channel, status, switch) => ready?,
    };
    status.update(|s| {
        s.phase = Phase::Switching;
        s.message = format!(
            "Switching over from {}. Keep both computers on.",
            offer.name
        );
        s.can_cancel = false;
    });
    // From here until the switch is settled, this computer runs no server
    // either.
    let mut own = HeldCore::hold((options.own_core)());
    channel.tx.message(&Message::SwitchRequest).await?;
    loop {
        match channel.rx.message().await? {
            Message::File { name, .. } => inbox.file(&name, true, &mut channel.rx, |_| ()).await?,
            Message::SyncDone => break,
            _ => return Err(unexpected()),
        }
    }
    prepare(options, &offer, inbox, &choice).await?;

    let tuning = &options.tuning;
    tuning.step(Step::DestinationBeforePrepared)?;
    journal::record_prepared(
        &options.data_dir,
        Peer {
            name: offer.name,
            address: remote,
            info_port: offer.info_port,
            fingerprint: offer.fingerprint,
        },
    )?;
    let answer = async {
        channel.tx.message(&Message::Prepared).await?;
        tuning.step(Step::DestinationAfterPrepared)?;
        channel.rx.message().await
    };
    match answer.await {
        Ok(Message::Commit) => {}
        // It could not switch off after all, and says so itself.
        Err(error @ (MoveError::Stopped(_) | MoveError::Killed)) => return Err(error),
        _ => {
            own.keep();
            return Ok(Received::InDoubt);
        }
    }
    tuning.step(Step::DestinationBeforeCommit)?;
    // If this cannot be recorded, the error path discards everything and
    // tells the other computer to carry on.
    journal::commit_in(&options.data_dir)?;
    own.keep();
    tuning.step(Step::DestinationBeforeAck)?;
    // Committed either way; the other computer asks its user if it does not
    // hear about it.
    let _ = channel.tx.message(&Message::Committed).await;
    let _ = channel.tx.flush().await;
    Ok(Received::Committed)
}

/// Everything up to the user's go-ahead.
async fn copy(
    options: &ReceiveOptions,
    channel: &mut Channel,
    status: &Status,
    switch: &mut mpsc::Receiver<Switch>,
) -> Result<(Inbox, Offer, Switch), MoveError> {
    status.phase(
        Phase::Checking,
        "Checking that both computers use the same SWARM account.",
    );
    check_same_account(
        &options.account,
        &channel.session,
        MoveRole::Destination,
        &options.tuning,
    )
    .await?;
    let Message::Offer(offer) = channel.rx.message().await? else {
        return Err(unexpected());
    };
    if newer_version(&offer.version, env!("CARGO_PKG_VERSION")) {
        return Err(MoveError::failed(
            "The computer receiving the server has an older version of SWARM. Update it, then try again.",
        ));
    }
    check_free_space(options, &offer)?;
    journal::create_private_dir(&journal::in_dir(&options.data_dir))?;
    let mut inbox = Inbox::create(journal::incoming_dir(&options.data_dir), &offer)?;
    channel
        .tx
        .message(&Message::Accept {
            name: options.name.clone(),
        })
        .await?;
    status.update(|s| {
        s.phase = Phase::Copying;
        s.message = format!("Copying from {}.", offer.name);
        s.peer_name = Some(offer.name.clone());
        s.total_bytes = offer.total_bytes;
        s.keeps_safety_copy = journal::has_server(&options.data_dir);
    });
    let mut done = 0;
    loop {
        match channel.rx.message().await? {
            Message::File { name, .. } => {
                inbox
                    .file(&name, false, &mut channel.rx, |bytes| {
                        done += bytes;
                        status.update(|s| {
                            s.done_bytes = done;
                            s.total_bytes = s.total_bytes.max(done);
                        });
                    })
                    .await?;
            }
            Message::CopyDone => break,
            _ => return Err(unexpected()),
        }
    }
    let manifest = inbox.verify(&offer).await?;
    channel.tx.message(&Message::Copied).await?;

    let shares = share_addresses(&inbox.dir);
    status.update(|s| {
        s.phase = Phase::Shares;
        s.message = "Everything is copied. Connect each network share on this computer, then check that SWARM can read every folder.".into();
        s.roots = manifest
            .media_roots
            .iter()
            .map(|root| MoveRoot {
                label: root.label.clone(),
                path: root.path.clone(),
                asset_type: root.asset_type.clone(),
                share: shares.get(&root.label).cloned(),
            })
            .collect();
    });
    loop {
        tokio::select! {
            message = channel.rx.message() => {
                message?;
                return Err(unexpected());
            }
            choice = switch.recv() => {
                let choice = choice.ok_or(MoveError::Cancelled)?;
                // A folder that makes no sense is worth another try, not
                // the whole move.
                match backup::effective_roots(&manifest, &restore_options(&choice)) {
                    Ok(_) => return Ok((inbox, offer, choice)),
                    Err(error) => status.update(|s| s.message = error.to_string()),
                }
            }
        }
    }
}

/// Media folder label to the share it is on, where the old computer knew.
fn share_addresses(dir: &Path) -> HashMap<String, String> {
    let settings: serde_json::Value = std::fs::read(dir.join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    settings["media_roots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|root| {
            let text = |key: &str| root.get(key)?.as_str().map(str::to_string);
            Some((text("label")?, text("reconnect_url")?))
        })
        .collect()
}

fn restore_options(choice: &Switch) -> RestoreOptions {
    RestoreOptions {
        root_map: choice.root_map.clone(),
        // The desktop app keeps credentials in owner-only files.
        file_only_secrets: true,
        ..Default::default()
    }
}

/// Build the complete replacement next to the data directory.
async fn prepare(
    options: &ReceiveOptions,
    offer: &Offer,
    inbox: Inbox,
    choice: &Switch,
) -> Result<(), MoveError> {
    let manifest = inbox.verify(offer).await?;
    let ready = journal::ready_dir(&options.data_dir);
    journal::create_private_dir(&ready)?;
    // The source's separator, not this computer's.
    let separator = if offer.os == "windows" { '\\' } else { '/' };
    let moved = [(
        format!(
            "{}{separator}{SUBTITLES}",
            offer.data_dir.trim_end_matches(separator)
        ),
        options
            .data_dir
            .join(SUBTITLES)
            .to_string_lossy()
            .into_owned(),
    )];
    let staged = StagedRestore::received(&inbox.dir, manifest);
    backup::prepare_replacement(
        &staged,
        &ready,
        &restore_options(choice),
        &moved,
        true,
        None,
    )
    .await?;
    check_databases(&ready).await
}

/// This computer's own server, kept off while the switch is undecided.
struct HeldCore(Option<Arc<ServerCore>>);

impl HeldCore {
    fn hold(core: Option<Arc<ServerCore>>) -> Self {
        if let Some(core) = &core {
            core.hold_serving();
        }
        Self(core)
    }

    /// Stay off until the app restarts.
    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for HeldCore {
    fn drop(&mut self) {
        if let Some(core) = &self.0 {
            core.release_serving();
        }
    }
}

// ---------------------------------------------------------------------------
// Receiving files
// ---------------------------------------------------------------------------

/// Files written to the staging directory, each checked as it arrived.
struct Inbox {
    dir: PathBuf,
    /// Name to checksum.
    files: BTreeMap<String, String>,
    received: u64,
    limit: u64,
}

impl Inbox {
    fn create(dir: PathBuf, offer: &Offer) -> Result<Self, MoveError> {
        journal::create_private_dir(&dir)?;
        Ok(Self {
            dir,
            files: BTreeMap::new(),
            received: 0,
            // The library may grow while it is copied, within reason.
            limit: offer
                .total_bytes
                .saturating_add(offer.core_bytes.saturating_mul(2))
                .saturating_add(DISK_RESERVE),
        })
    }

    /// Receive the file just announced. `replace` allows a newer version of
    /// one that is already here.
    async fn file(
        &mut self,
        name: &str,
        replace: bool,
        rx: &mut Receiver,
        mut progress: impl FnMut(u64),
    ) -> Result<(), MoveError> {
        let allowed = backup::allowed_entry(name) || backup::portable_entry_in(name, SUBTITLES);
        if !allowed || (!replace && self.files.contains_key(name)) {
            return Err(MoveError::failed(
                "The other computer sent a file that does not belong to a SWARM server.",
            ));
        }
        let path = self.dir.join(name);
        let parent = path.parent().expect("inside the staging directory");
        tokio::fs::create_dir_all(parent).await?;
        if self.files.remove(name).is_some() {
            tokio::fs::remove_file(&path).await?;
        }
        let mut open = tokio::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        open.mode(0o600);
        let mut file = open.open(&path).await?;
        let mut hash = Sha256::new();
        loop {
            match rx.frame().await? {
                Frame::Data(data) => {
                    self.received += data.len() as u64;
                    if self.received > self.limit {
                        return Err(MoveError::failed(
                            "The other computer sent more than it said it would.",
                        ));
                    }
                    file.write_all(&data).await?;
                    hash.update(&data);
                    progress(data.len() as u64);
                }
                Frame::Message(Message::FileEnd { sha256 }) => {
                    file.flush().await?;
                    let actual = hex::encode(hash.finalize());
                    if actual != sha256 {
                        return Err(backup::BackupError::Auth.into());
                    }
                    self.files.insert(name.to_string(), actual);
                    return Ok(());
                }
                Frame::Message(_) => return Err(unexpected()),
            }
        }
    }

    /// Everything a server needs is here, and it is the server that was
    /// offered.
    async fn verify(&self, offer: &Offer) -> Result<BackupManifest, MoveError> {
        if let Some(missing) = REQUIRED
            .iter()
            .find(|name| !self.files.contains_key(**name))
        {
            return Err(MoveError::failed(format!(
                "The other computer did not send {missing}."
            )));
        }
        if backup::read_fingerprint(&self.dir) != offer.fingerprint {
            return Err(MoveError::failed(
                "The other computer sent a different server than it offered.",
            ));
        }
        check_databases(&self.dir).await?;
        Ok(BackupManifest {
            format_version: backup::BACKUP_FORMAT_VERSION,
            server_version: offer.version.clone(),
            source_os: offer.os.clone(),
            created_at_ms: now_ms(),
            identity_fingerprint: offer.fingerprint.clone(),
            media_roots: backup::read_media_roots_for_manifest(&self.dir),
            files: self.files.clone().into_iter().collect(),
        })
    }
}

async fn check_databases(dir: &Path) -> Result<(), MoveError> {
    use sqlx::Connection;
    for name in ["library.sqlite", "server-state.sqlite"] {
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(dir.join(name));
        let check = async {
            let mut db = sqlx::SqliteConnection::connect_with(&options).await?;
            let answer: String = sqlx::query_scalar("PRAGMA quick_check(1)")
                .fetch_one(&mut db)
                .await?;
            db.close().await?;
            Ok::<_, sqlx::Error>(answer == "ok")
        };
        if !matches!(check.await, Ok(true)) {
            return Err(MoveError::failed("A database arrived damaged."));
        }
    }
    Ok(())
}

/// Room for the copy, for rewriting the databases and, where the computer
/// already has a server, for keeping that aside. Setting it aside is a
/// rename on the same disk, so only what is added counts.
fn check_free_space(options: &ReceiveOptions, offer: &Offer) -> Result<(), MoveError> {
    let free = match options.tuning.free_space {
        Some(free) => free,
        None => fs4::available_space(backup::parent_dir(&options.data_dir))?,
    };
    let needed = offer
        .total_bytes
        .saturating_add(offer.core_bytes.saturating_mul(2))
        .saturating_add(DISK_RESERVE);
    if free < needed {
        return Err(MoveError::failed(format!(
            "There is not enough free disk space. The move needs {} and {} is free.",
            megabytes(needed),
            megabytes(free)
        )));
    }
    Ok(())
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// Whether `theirs` is a later release than `ours`. Databases only ever
/// upgrade, so an older app could not open a newer one's.
fn newer_version(theirs: &str, ours: &str) -> bool {
    let parse = |version: &str| -> Option<[u64; 3]> {
        let mut parts = version.split(['-', '+']).next()?.split('.');
        let mut next = || parts.next()?.parse().ok();
        Some([next()?, next()?, next()?])
    };
    matches!((parse(theirs), parse(ours)), (Some(theirs), Some(ours)) if theirs > ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_release_is_refused() {
        assert!(newer_version("0.3.0", "0.2.9"));
        assert!(newer_version("1.0.0", "0.9.9-beta.4"));
        for (theirs, ours) in [
            ("0.2.9", "0.3.0"),
            ("0.3.0", "0.3.0"),
            ("0.3.0-beta.1", "0.3.0"),
            ("dev", "0.3.0"),
        ] {
            assert!(!newer_version(theirs, ours), "{theirs} against {ours}");
        }
    }

    #[test]
    fn the_address_to_type_mentions_only_an_unusual_port() {
        let address = |text: &str| shown_address(text.parse().unwrap());
        assert_eq!(address("192.168.1.20:8548"), "192.168.1.20");
        assert_eq!(address("192.168.1.20:40000"), "192.168.1.20:40000");
        assert!(!address("0.0.0.0:8548").contains("0.0.0.0"));
    }
}

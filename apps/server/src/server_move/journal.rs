//! What each computer writes down about a move, so that one that restarts
//! halfway knows where it stands.
//!
//! The source's record is `move-out.json` in its data directory: from just
//! before it tells the destination to take over, it must not start again by
//! itself. The destination keeps everything in one sibling directory,
//! `<data dir>.move-in`, with `state.json` from the moment it is ready to
//! take over. Nothing else on either computer changes before the switch.
//!
//! From the switch on both computers hold a copy of the server, and one that is
//! off or out of reach cannot be told that the user went with the other.
//! `move-peer.json` is how either notices, when it starts and while it runs.

use super::{now_ms, MoveError};
use crate::backup::{install_replacement, parent_dir, restrict_owner_only, rollback_path};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

const ACCOUNT_TOKEN: &str = "account-token";
const READY: &str = "ready";
const INCOMING: &str = "incoming";

/// The other computer, as needed to check whether it is running the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Peer {
    pub name: String,
    pub address: IpAddr,
    pub info_port: u16,
    /// The server identity that moved.
    pub fingerprint: String,
}

/// The other computer that holds a copy of this one's server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Twin {
    #[serde(flatten)]
    pub peer: Peer,
    /// When the user last made this computer the server, or 0 if it has been
    /// all along. Should both ever run, the later choice stands.
    pub claimed_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutPhase {
    /// The destination may or may not have taken over.
    HandingOver,
    Moved,
}

/// Source: this server went to another computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MovedOut {
    pub phase: OutPhase,
    pub peer: Peer,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InPhase {
    /// Ready, but the source may still be the server.
    Prepared,
    /// This computer is the server; install at the next start.
    Committed,
    /// Put this computer's previous setup back at the next start.
    Undo,
}

/// Destination: a replacement waiting next to the data directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MovingIn {
    pub phase: InPhase,
    pub peer: Option<Peer>,
    pub at_ms: i64,
    /// The directory to install…
    pub install: PathBuf,
    /// …and where the one in place now is kept.
    pub aside: PathBuf,
}

/// Destination, after the move: where the server came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MovedIn {
    pub from: String,
    pub at_ms: i64,
    /// This computer's previous setup, when it had one.
    pub previous: Option<PathBuf>,
}

/// What stops this computer from running its server, if anything.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Standing {
    Clear {
        moved_in: Option<MovedIn>,
    },
    /// The server runs on another computer now.
    MovedOut {
        name: String,
        at_ms: i64,
    },
    /// The connection dropped mid-switch; only the user can tell which
    /// computer should run the server.
    SendInDoubt {
        name: String,
    },
    ReceiveInDoubt {
        name: String,
    },
    /// Taking over failed at startup and will be tried again.
    InstallPending {
        name: String,
    },
    /// Nothing on record stops the server here, but the other computer turned
    /// out to be running it. Never returned by [`standing`], which only knows
    /// what is on disk.
    RunningElsewhere {
        name: String,
    },
}

/// Outcome of finishing (or cleaning up after) a move at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupNotice {
    pub message: String,
    pub success: bool,
}

fn sibling(data_dir: &Path, suffix: &str) -> PathBuf {
    let mut name = data_dir.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    parent_dir(data_dir).join(name)
}

/// Destination: everything about a move in, until it is installed.
pub(super) fn in_dir(data_dir: &Path) -> PathBuf {
    sibling(data_dir, ".move-in")
}

pub(super) fn incoming_dir(data_dir: &Path) -> PathBuf {
    in_dir(data_dir).join(INCOMING)
}

pub(super) fn ready_dir(data_dir: &Path) -> PathBuf {
    in_dir(data_dir).join(READY)
}

/// Source: snapshots while they are being sent.
pub(super) fn out_dir(data_dir: &Path) -> PathBuf {
    sibling(data_dir, ".move-out")
}

fn out_path(data_dir: &Path) -> PathBuf {
    data_dir.join("move-out.json")
}

fn in_path(data_dir: &Path) -> PathBuf {
    in_dir(data_dir).join("state.json")
}

fn moved_in_path(data_dir: &Path) -> PathBuf {
    data_dir.join("moved-in.json")
}

fn twin_path(data_dir: &Path) -> PathBuf {
    data_dir.join("move-peer.json")
}

/// Create (or replace) a directory only this user can open.
pub(super) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    remove_dir(dir)?;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

fn remove_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(dir),
        Ok(_) => std::fs::remove_file(dir),
    }
}

/// Written so that a power cut leaves either the old file or the new one.
fn write_durably(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let dir = parent_dir(path);
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// `Ok(None)` when there is no such file; an unreadable one is an error, so
/// callers can treat it as a move that did not finish.
fn read<T: DeserializeOwned>(path: &Path) -> std::io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the media server must stay off: it moved away, or a switch to or
/// from this computer is unfinished.
pub fn blocks_start(data_dir: &Path) -> bool {
    out_path(data_dir).exists() || in_path(data_dir).exists()
}

pub fn standing(data_dir: &Path) -> Standing {
    let unknown = || "the other computer".to_string();
    match read::<MovingIn>(&in_path(data_dir)) {
        Ok(Some(state)) => {
            let name = state.peer.map(|peer| peer.name).unwrap_or_else(unknown);
            return match state.phase {
                InPhase::Prepared => Standing::ReceiveInDoubt { name },
                InPhase::Committed | InPhase::Undo => Standing::InstallPending { name },
            };
        }
        Ok(None) => {}
        Err(_) => return Standing::ReceiveInDoubt { name: unknown() },
    }
    match read::<MovedOut>(&out_path(data_dir)) {
        Ok(Some(MovedOut {
            phase: OutPhase::Moved,
            peer,
            at_ms,
        })) => Standing::MovedOut {
            name: peer.name,
            at_ms,
        },
        Ok(Some(state)) => Standing::SendInDoubt {
            name: state.peer.name,
        },
        Ok(None) => Standing::Clear {
            moved_in: moved_in(data_dir),
        },
        Err(_) => Standing::SendInDoubt { name: unknown() },
    }
}

/// Where this server came from, while its previous setup can be put back.
pub fn moved_in(data_dir: &Path) -> Option<MovedIn> {
    let mut record: MovedIn = read(&moved_in_path(data_dir)).ok()??;
    record.previous = record.previous.filter(|dir| dir.is_dir());
    Some(record)
}

/// The other computer in an unfinished or finished move, if known.
pub fn peer(data_dir: &Path) -> Option<Peer> {
    if let Ok(Some(state)) = read::<MovingIn>(&in_path(data_dir)) {
        return state.peer;
    }
    read::<MovedOut>(&out_path(data_dir))
        .ok()?
        .map(|state| state.peer)
}

/// The other computer that holds a copy of the server this one may run. Ask
/// whether it is running before starting.
pub fn twin(data_dir: &Path) -> Option<Twin> {
    read(&twin_path(data_dir)).ok().flatten()
}

/// See [`Twin::claimed_at_ms`].
pub fn claimed_at_ms(data_dir: &Path) -> i64 {
    twin(data_dir).map_or(0, |twin| twin.claimed_at_ms)
}

/// The user wants the server on this computer rather than on its twin.
pub fn claim(data_dir: &Path) -> std::io::Result<()> {
    match twin(data_dir) {
        Some(twin) => record_twin(data_dir, &twin.peer, now_ms()),
        None => Ok(()),
    }
}

fn record_twin(data_dir: &Path, peer: &Peer, claimed_at_ms: i64) -> std::io::Result<()> {
    let twin = Twin {
        peer: peer.clone(),
        claimed_at_ms,
    };
    write_durably(&twin_path(data_dir), &twin)
}

/// Whether `dir` holds a media server, rather than an app that was only
/// ever signed in.
pub(super) fn has_server(dir: &Path) -> bool {
    dir.join("device-cert.pem").exists() || dir.join("library.sqlite").exists()
}

// ---------------------------------------------------------------------------
// Source
// ---------------------------------------------------------------------------

pub(super) fn record_out(data_dir: &Path, phase: OutPhase, peer: Peer) -> std::io::Result<()> {
    write_durably(
        &out_path(data_dir),
        &MovedOut {
            phase,
            peer,
            at_ms: now_ms(),
        },
    )
}

/// From here on `peer` may become the server by its user's choice, even if
/// the connection drops and this computer carries on.
pub(super) fn expect_twin(data_dir: &Path, peer: &Peer) -> std::io::Result<()> {
    record_twin(data_dir, peer, claimed_at_ms(data_dir))
}

/// The user brings the server back to this computer.
pub fn take_back(data_dir: &Path) -> std::io::Result<()> {
    if let Ok(Some(state)) = read::<MovedOut>(&out_path(data_dir)) {
        record_twin(data_dir, &state.peer, now_ms())?;
    }
    clear_out(data_dir)
}

/// The server here turned out to be running on its twin, and the user leaves
/// it there.
pub fn leave_to_twin(data_dir: &Path) -> std::io::Result<()> {
    match twin(data_dir) {
        Some(twin) => record_out(data_dir, OutPhase::Moved, twin.peer),
        None => Ok(()),
    }
}

/// The server never left: let this computer run it again.
pub(super) fn clear_out(data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(out_path(data_dir)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(()) => sync_dir(data_dir),
    }
}

/// The user says the other computer has taken over.
pub fn confirm_out(data_dir: &Path) -> std::io::Result<()> {
    let Some(state) = read::<MovedOut>(&out_path(data_dir))? else {
        return Ok(());
    };
    record_out(data_dir, OutPhase::Moved, state.peer)
}

// ---------------------------------------------------------------------------
// Destination
// ---------------------------------------------------------------------------

/// The replacement in [`ready_dir`] is complete.
pub(super) fn record_prepared(data_dir: &Path, peer: Peer) -> Result<(), MoveError> {
    let state = MovingIn {
        phase: InPhase::Prepared,
        peer: Some(peer),
        at_ms: now_ms(),
        install: ready_dir(data_dir),
        aside: rollback_path(data_dir)?,
    };
    Ok(write_durably(&in_path(data_dir), &state)?)
}

/// This computer is the server. [`finish_at_startup`] does the rest.
pub fn commit_in(data_dir: &Path) -> std::io::Result<()> {
    let state = read::<MovingIn>(&in_path(data_dir))?
        .ok_or_else(|| std::io::Error::other("there is no move to finish"))?;
    write_durably(
        &in_path(data_dir),
        &MovingIn {
            phase: InPhase::Committed,
            at_ms: now_ms(),
            ..state
        },
    )
}

/// Forget a move in. This computer is as it was.
pub fn discard_in(data_dir: &Path) -> std::io::Result<()> {
    // The state file first: without it, what is left is only clutter.
    match std::fs::remove_file(in_path(data_dir)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    remove_dir(&in_dir(data_dir))
}

/// Put this computer's setup from before the move back at the next start.
pub fn schedule_undo(data_dir: &Path) -> Result<(), String> {
    let previous = moved_in(data_dir)
        .and_then(|record| record.previous)
        .ok_or("This computer's previous setup is no longer there.")?;
    let state = MovingIn {
        phase: InPhase::Undo,
        peer: None,
        at_ms: now_ms(),
        install: previous,
        aside: sibling(data_dir, &format!(".moved-{:032x}", rand::random::<u128>())),
    };
    create_private_dir(&in_dir(data_dir))
        .and_then(|()| write_durably(&in_path(data_dir), &state))
        .map_err(|error| error.to_string())
}

/// Finish whatever an earlier run left behind. Runs before anything in the
/// data directory is open: some systems cannot move it otherwise.
pub fn finish_at_startup(data_dir: &Path) -> Option<StartupNotice> {
    let _ = remove_dir(&out_dir(data_dir));
    let dir = in_dir(data_dir);
    if std::fs::symlink_metadata(&dir).is_err() {
        return None;
    }
    let state = match read::<MovingIn>(&in_path(data_dir)) {
        // Never got as far as changing anything.
        Ok(None) => {
            let _ = remove_dir(&dir);
            return Some(StartupNotice {
                message: "A move to this computer was interrupted before it finished. Nothing on this computer changed.".into(),
                success: false,
            });
        }
        Ok(Some(state)) if state.phase != InPhase::Prepared => state,
        // The user decides; see `standing`.
        _ => return None,
    };
    let undo = state.phase == InPhase::Undo;
    let from = state.peer.as_ref().map(|peer| peer.name.clone());
    let mut installed = install(data_dir, &state);
    // Windows moves nothing that is open, and the process that restarted the
    // app may take a moment to go.
    let mut retries = if cfg!(windows) { 10 } else { 0 };
    while installed.is_err() && retries > 0 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        installed = install(data_dir, &state);
        retries -= 1;
    }
    match installed {
        Ok(()) => {
            if let Err(error) = discard_in(data_dir) {
                eprintln!("Could not clean up after a move: {error}");
            }
            Some(StartupNotice {
                message: match (undo, from) {
                    (true, _) => "This computer's previous setup is back.".into(),
                    (false, Some(name)) => {
                        format!(
                            "Move complete. This computer is now the server, in place of {name}."
                        )
                    }
                    (false, None) => "Move complete. This computer is now the server.".into(),
                },
                success: true,
            })
        }
        Err(error) => Some(StartupNotice {
            message: format!("The move could not be finished. Restart SWARM to try again. {error}"),
            success: false,
        }),
    }
}

/// Safe to repeat after being interrupted at any point.
fn install(data_dir: &Path, state: &MovingIn) -> Result<(), MoveError> {
    // An earlier run got as far as setting this computer's setup aside. A data
    // directory that is there all the same was only made since.
    let set_aside = state.aside.exists();
    let kept = if set_aside { &state.aside } else { data_dir };
    if !state.install.exists() {
        // Installed by an earlier run that did not get to clean up.
        return if data_dir.exists() {
            Ok(())
        } else {
            Err(MoveError::failed("The moved files are missing."))
        };
    }
    // This computer stays signed in with its own account sign-in, which the
    // other computer's data never includes.
    let token = [data_dir, kept]
        .map(|dir| dir.join(ACCOUNT_TOKEN))
        .into_iter()
        .find(|token| token.is_file());
    if let Some(token) = token {
        let copy = state.install.join(ACCOUNT_TOKEN);
        std::fs::copy(token, &copy)?;
        restrict_owner_only(&copy)?;
    }
    if state.phase == InPhase::Committed {
        write_durably(
            &moved_in_path(&state.install),
            &MovedIn {
                from: state
                    .peer
                    .as_ref()
                    .map(|peer| peer.name.clone())
                    .unwrap_or_default(),
                at_ms: state.at_ms,
                previous: has_server(kept).then(|| state.aside.clone()),
            },
        )?;
        if let Some(peer) = &state.peer {
            record_twin(&state.install, peer, state.at_ms)?;
        }
    }
    let aside = if set_aside && data_dir.exists() {
        rollback_path(data_dir)?
    } else {
        state.aside.clone()
    };
    install_replacement(&state.install, data_dir, &aside)?;
    Ok(())
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;

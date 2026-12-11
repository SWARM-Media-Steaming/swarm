//! Move this media server to another computer on the same network (issue
//! #596), without a backup file. See `docs/reference/server-move.md`.
//!
//! The *source* (the computer running the server now) connects to the
//! *destination* (the computer taking over). [`channel`] turns the short code
//! shown on the destination into an encrypted connection, [`account`] has the
//! SWARM service confirm that both ends use one account, [`source`] and
//! [`destination`] copy the data and switch over, and [`journal`] records the
//! switch on disk, so that a crash or a lost connection never leaves both
//! computers running as the same server.

mod account;
mod channel;
mod destination;
pub mod discovery;
pub mod journal;
mod pause;
mod source;
mod wire;

#[cfg(test)]
mod tests;

pub use destination::{receive, ReceiveOptions, Received, Switch};
pub use source::{send, SendOptions, Sent};

use crate::backup::BackupError;
use serde::Serialize;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// TCP port a computer receives a server on while its receive screen is open.
pub const DEFAULT_PORT: u16 = 8548;

/// Guesses allowed before the code stops working.
const CODE_ATTEMPTS: u8 = 5;

/// The code shown on the destination and typed on the source. It is worth
/// 1 in 100 million per guess, and [`channel`] gives an eavesdropper nothing
/// to check guesses against, so short is enough. Never logged: there is
/// deliberately no `Display`, and `Debug` is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct Code(String);

impl Code {
    const DIGITS: usize = 8;

    pub fn generate() -> Self {
        use rand::Rng;
        let number = rand::rngs::OsRng.gen_range(0..10u32.pow(Self::DIGITS as u32));
        Self(format!("{number:0width$}", width = Self::DIGITS))
    }

    /// Accepts whatever spacing or dashes the person typed.
    pub fn parse(typed: &str) -> Option<Self> {
        let digits: String = typed
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{2013}' | '\u{2014}'))
            .collect();
        (digits.len() == Self::DIGITS && digits.bytes().all(|b| b.is_ascii_digit()))
            .then_some(Self(digits))
    }

    /// `1234 5678`, for the receive screen only.
    pub fn grouped(&self) -> String {
        format!("{} {}", &self.0[..4], &self.0[4..])
    }

    fn secret(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Code(<redacted>)")
    }
}

/// Every message is shown to the user as it is.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error("The move was cancelled.")]
    Cancelled,
    #[error("The connection to the other computer was lost.")]
    Lost,
    #[error("That code is not right. Check the code on the other computer and try again.")]
    WrongCode { left: u8 },
    #[error("The code expired. Show a new code and try again.")]
    Expired,
    #[error("The wrong code was entered too many times. Show a new code and try again.")]
    TooManyAttempts,
    /// The other computer stopped the move and said why.
    #[error("{0}")]
    Stopped(String),
    #[error("{0}")]
    Failed(String),
    /// A test asked for the process to die at this point.
    #[error("stopped by a test")]
    Killed,
}

impl MoveError {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    /// What to tell the other computer when this one gives up.
    fn for_peer(&self) -> String {
        match self {
            Self::Cancelled => "The move was cancelled on the other computer.".into(),
            Self::Failed(reason) => format!("The other computer reported: {reason}"),
            _ => "The other computer stopped the move.".into(),
        }
    }
}

impl From<std::io::Error> for MoveError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::StorageFull => Self::failed("There is not enough free disk space."),
            _ => Self::Failed(format!("A file could not be read or written: {error}")),
        }
    }
}

impl From<BackupError> for MoveError {
    fn from(error: BackupError) -> Self {
        match error {
            BackupError::Io(error) => error.into(),
            BackupError::Auth => Self::failed("The copied data did not match the original."),
            other => Self::Failed(other.to_string()),
        }
    }
}

impl From<sqlx::Error> for MoveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Failed(format!("A database could not be read: {error}"))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    /// Destination: showing a code.
    Waiting,
    /// Source: reaching the destination.
    Connecting,
    /// Confirming that both computers use the same account.
    Checking,
    /// Source: pausing background work and taking snapshots.
    Preparing,
    Copying,
    /// Everything is copied and verified; the destination is choosing folders.
    Shares,
    /// Past the point of cancelling.
    Switching,
    /// The destination has taken over.
    Done,
    /// The connection dropped mid-switch; both computers stay off.
    InDoubt,
    Failed,
    Cancelled,
}

impl Phase {
    /// Whether a move is under way in this process.
    pub fn is_active(self) -> bool {
        !matches!(
            self,
            Self::Idle | Self::Done | Self::InDoubt | Self::Failed | Self::Cancelled
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Send,
    Receive,
}

/// One of the source's media folders, as listed on the destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MoveRoot {
    pub label: String,
    pub path: String,
    pub asset_type: String,
    /// Address of the network share it is on, without any password.
    pub share: Option<String>,
}

/// What the dashboard shows. `code` is for the receive screen only.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
pub struct MoveStatus {
    pub role: Option<Role>,
    pub phase: Phase,
    pub message: String,
    pub peer_name: Option<String>,
    pub code: Option<String>,
    pub code_expires_at_ms: Option<i64>,
    /// Where the source can reach this computer by hand.
    pub addresses: Vec<String>,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub roots: Vec<MoveRoot>,
    /// This computer already has a server, which will be kept aside.
    pub keeps_safety_copy: bool,
    pub can_cancel: bool,
}

#[derive(Clone)]
pub struct Status(Arc<watch::Sender<MoveStatus>>);

impl Default for Status {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(MoveStatus::default())))
    }
}

impl Status {
    pub fn get(&self) -> MoveStatus {
        self.0.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<MoveStatus> {
        self.0.subscribe()
    }

    pub fn update(&self, change: impl FnOnce(&mut MoveStatus)) {
        self.0.send_modify(change);
    }

    fn phase(&self, phase: Phase, message: impl Into<String>) {
        self.update(|status| {
            status.phase = phase;
            status.message = message.into();
        });
    }
}

/// Set to `true` to cancel. Ignored once the switch has begun.
pub type Cancel = watch::Receiver<bool>;

async fn cancelled(cancel: &Cancel) {
    let mut cancel = cancel.clone();
    if cancel.wait_for(|cancelled| *cancelled).await.is_err() {
        // Nobody can cancel any more.
        std::future::pending::<()>().await;
    }
}

/// Points where a test can make a computer "lose power": the move stops dead,
/// without telling the other side or cleaning up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    SourceMidCopy,
    SourceBeforeJournal,
    SourceBeforeCommit,
    SourceAfterCommit,
    DestinationBeforePrepared,
    DestinationAfterPrepared,
    DestinationBeforeCommit,
    DestinationBeforeAck,
}

/// Time limits, adjustable so tests run quickly.
#[derive(Clone)]
pub struct Tuning {
    pub code_lifetime: Duration,
    pub handshake: Duration,
    /// A quiet connection sends a ping this often…
    pub keepalive: Duration,
    /// …and counts as lost after this long without one.
    pub silence: Duration,
    pub account_wait: Duration,
    pub account_poll: Duration,
    pub commit_wait: Duration,
    /// Free space to assume instead of asking the disk.
    #[doc(hidden)]
    pub free_space: Option<u64>,
    #[doc(hidden)]
    pub kill_at: Option<Step>,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            code_lifetime: Duration::from_secs(600),
            handshake: Duration::from_secs(10),
            keepalive: Duration::from_secs(5),
            silence: Duration::from_secs(30),
            account_wait: Duration::from_secs(60),
            account_poll: Duration::from_secs(2),
            commit_wait: Duration::from_secs(60),
            free_space: None,
            kill_at: None,
        }
    }
}

impl Tuning {
    fn step(&self, step: Step) -> Result<(), MoveError> {
        if self.kill_at == Some(step) {
            return Err(MoveError::Killed);
        }
        Ok(())
    }
}

/// Where the source should connect: `192.168.1.20` or `192.168.1.20:8548`.
pub fn parse_address(typed: &str) -> Result<SocketAddr, String> {
    let typed = typed.trim();
    let address = typed
        .parse::<SocketAddr>()
        .or_else(|_| {
            typed
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        })
        .map_err(|_| {
            "Enter the address shown on the other computer, such as 192.168.1.20.".to_string()
        })?;
    if !crate::lan::is_lan_address(address.ip()) {
        return Err("The other computer must be on the same home network.".into());
    }
    Ok(address)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

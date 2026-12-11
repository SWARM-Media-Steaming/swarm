//! What the two computers say to each other inside the encrypted connection.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Message {
    // Source to destination.
    Offer(Offer),
    /// The file's data follows, then [`Message::FileEnd`]. `size` is an
    /// estimate for progress only; the file may have changed since.
    File {
        name: String,
        size: u64,
    },
    FileEnd {
        sha256: String,
    },
    CopyDone,
    /// Everything that changed since `CopyDone` has been sent again.
    SyncDone,
    /// The source is off for good. Take over.
    Commit,

    // Destination to source.
    Accept {
        name: String,
    },
    /// Every file arrived intact.
    Copied,
    SwitchRequest,
    /// The replacement is complete and waiting on disk.
    Prepared,
    /// This computer has recorded that it is the server now.
    Committed,

    // Either way: nothing has been switched over, and nothing will be.
    Abort {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Offer {
    /// The source computer's name.
    pub name: String,
    pub version: String,
    pub os: String,
    /// The server identity being moved.
    pub fingerprint: String,
    pub data_dir: String,
    /// Port the source answers "which server are you?" on.
    pub info_port: u16,
    pub total_bytes: u64,
    /// The part of `total_bytes` sent again at the switch.
    pub core_bytes: u64,
}

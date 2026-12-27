//! The error codes an app explains to its user.

use quinn::ConnectionError;
use serde::Serialize;
use swarm_connect::{InitiateError, PunchConnectError};
use swarm_p2p::endpoint::P2pError;
use swarm_stun_client::SignalingError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// No usable network.
    Offline,
    /// The SWARM service cannot be reached.
    ServiceUnreachable,
    /// The server is known to be offline, or a home-only server did not answer.
    ServerOffline,
    /// Nothing came back from the server, which may well be running.
    NoAnswer,
    /// The reflector gave no answer.
    UdpBlocked,
    /// The server answered but no path worked.
    NetworkBlocked,
    /// The server or service refused this device.
    NotAuthorized,
    /// The server's certificate did not match. Never retry around this.
    IdentityMismatch,
    Cancelled,
    Internal,
}

/// Why an operation failed. The message is for a developer. It is always fixed
/// text, never one from a lower layer, because those quote addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: &'static str,
}

impl Failure {
    const fn new(code: ErrorCode, message: &'static str) -> Self {
        Self { code, message }
    }

    /// The app passed something this library cannot use.
    pub const fn invalid(message: &'static str) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub const OFFLINE: Self = Self::new(ErrorCode::Offline, "this device has no usable network");
    pub const SERVICE_UNREACHABLE: Self = Self::new(
        ErrorCode::ServiceUnreachable,
        "the SWARM service cannot be reached",
    );
    pub const SIGNALING_NOT_OPEN: Self = Self::new(
        ErrorCode::ServiceUnreachable,
        "signaling has not been opened",
    );
    pub const SERVER_OFFLINE: Self = Self::new(
        ErrorCode::ServerOffline,
        "the server is offline or did not answer",
    );
    pub const NO_ANSWER: Self = Self::new(ErrorCode::NoAnswer, "the server did not answer");
    pub const NOT_CONNECTED: Self =
        Self::new(ErrorCode::NoAnswer, "there is no connection to this server");
    pub const UDP_BLOCKED: Self =
        Self::new(ErrorCode::UdpBlocked, "this network appears to block UDP");
    pub const NETWORK_BLOCKED: Self = Self::new(
        ErrorCode::NetworkBlocked,
        "the server answered but no path to it worked",
    );
    pub const NOT_AUTHORIZED: Self = Self::new(ErrorCode::NotAuthorized, "this device was refused");
    pub const IDENTITY_MISMATCH: Self = Self::new(
        ErrorCode::IdentityMismatch,
        "the server's certificate is not the pinned one",
    );
    pub const CANCELLED: Self = Self::new(ErrorCode::Cancelled, "cancelled");
    pub const PANICKED: Self = Self::invalid("unexpected failure inside the library");

    /// The failures that a missing network explains better.
    fn is_about_reachability(self) -> bool {
        matches!(
            self.code,
            ErrorCode::ServiceUnreachable
                | ErrorCode::ServerOffline
                | ErrorCode::NoAnswer
                | ErrorCode::UdpBlocked
                | ErrorCode::NetworkBlocked
        )
    }

    pub(crate) fn or_offline(self, has_network: fn() -> bool) -> Self {
        if self.is_about_reachability() && !has_network() {
            Self::OFFLINE
        } else {
            self
        }
    }

    /// A failed dial that must end the whole attempt. `None` is a network
    /// reason, which leaves other routes worth trying.
    pub(crate) fn from_dial(error: &P2pError) -> Option<Self> {
        match error {
            P2pError::FingerprintMismatch => Some(Self::IDENTITY_MISMATCH),
            P2pError::Connect(reason) => Self::from_close(reason),
            _ => None,
        }
    }

    /// A server that does not know this device ends the handshake with a TLS
    /// alert (QUIC error 0x100 plus the alert). Because the client's half of a
    /// TLS 1.3 handshake finishes first, that can arrive after a dial that
    /// looked successful.
    pub(crate) fn from_close(reason: &ConnectionError) -> Option<Self> {
        const NO_APPLICATION_PROTOCOL: u64 = 0x100 + 120;
        match reason {
            ConnectionError::ConnectionClosed(close) => {
                let code = u64::from(close.error_code);
                ((0x100..0x200).contains(&code) && code != NO_APPLICATION_PROTOCOL)
                    .then_some(Self::NOT_AUTHORIZED)
            }
            _ => None,
        }
    }
}

impl From<&InitiateError> for Failure {
    fn from(failure: &InitiateError) -> Self {
        let no_path = if failure.reflector_answered {
            Self::NETWORK_BLOCKED
        } else {
            Self::UDP_BLOCKED
        };
        match &failure.error {
            PunchConnectError::Signaling(_) | PunchConnectError::SignalingClosed => {
                Self::SERVICE_UNREACHABLE
            }
            PunchConnectError::AnswerTimeout => Self::NO_ANSWER,
            PunchConnectError::PeerError { code, .. } => match code.as_str() {
                "peer_offline" => Self::SERVER_OFFLINE,
                "not_swarm_mates" | "unauthorized" => Self::NOT_AUTHORIZED,
                _ => Self::invalid("the SWARM service rejected a message"),
            },
            PunchConnectError::FingerprintMismatch { .. } => Self::IDENTITY_MISMATCH,
            PunchConnectError::Quic(error) => Self::from_dial(error).unwrap_or(no_path),
            PunchConnectError::Io(_)
            | PunchConnectError::Reflector(_)
            | PunchConnectError::ConfirmationTimeout
            | PunchConnectError::AcceptTimeout
            | PunchConnectError::NoCandidates
            | PunchConnectError::Punch(_)
            | PunchConnectError::SameNetwork(_) => no_path,
        }
    }
}

impl From<&SignalingError> for Failure {
    fn from(error: &SignalingError) -> Self {
        match error {
            SignalingError::Rejected { code, .. } if code == "unauthorized" => Self::NOT_AUTHORIZED,
            SignalingError::Rejected { code, .. } if code == "protocol_version" => {
                Self::invalid("the SWARM service needs a newer version of this app")
            }
            SignalingError::InvalidBaseUrl(_) => Self::invalid("invalid service URL"),
            _ => Self::SERVICE_UNREACHABLE,
        }
    }
}

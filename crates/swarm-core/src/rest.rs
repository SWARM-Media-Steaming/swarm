//! Device ↔ STUN REST contracts.
//!
//! Contract discipline (the `overmind_contract.py` lesson from the Batocera
//! federation): requests are strict (`deny_unknown_fields`) so a typo'd field
//! fails loudly at the boundary; responses are extensible (no
//! `deny_unknown_fields`) so an older device tolerates new response fields.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Locally aggregated optional metrics for one batch and UTC day. Error
/// counters are closed categories; the wire format has no diagnostic text.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionReport {
    pub id: String,
    pub day: i64,
    pub direct: u32,
    pub relayed: u32,
    pub handshake_failures: u32,
    pub punch_failures: u32,
    pub stream_errors: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DeviceType {
    /// Only requests streams from servers.
    Client,
    /// Only streams to clients.
    Server,
    /// Can do both.
    Both,
}

/// `POST /api/v1/devices/register` — redeem a single-use, swarm-scoped join
/// code. The cert fingerprint submitted here is the TOFU trust anchor for all
/// later peer connections.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct RegisterDeviceRequest {
    /// 8-digit join code generated in the STUN web UI, scoped to one swarm.
    pub code: String,
    pub device: DeviceRegistration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct DeviceRegistration {
    pub name: String,
    pub device_type: DeviceType,
    /// Stable machine identity (persisted NIC-MAC-derived id), so
    /// re-registration updates the existing device row instead of duplicating.
    pub machine_id: String,
    /// Lowercase hex SHA-256 of the device's self-signed certificate (DER).
    pub cert_fingerprint: String,
    /// e.g. "macos-aarch64", "firetv-api25".
    pub platform: String,
    pub app_version: String,
    /// Arbitrary user-visible key/value metadata (hostname, cpu, disk, ...).
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RegisterDeviceResponse {
    /// Opaque bearer token; store encrypted at rest on-device.
    pub access_token: String,
    pub device_id: String,
    pub swarm: SwarmSummary,
}

/// `GET /api/v1/demo` — whether the public demo is accepting new members.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DemoAvailabilityResponse {
    pub available: bool,
}

/// `POST /api/v1/demo/join` — join or refresh a demo membership.
/// Success returns [RegisterDeviceResponse].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct DemoJoinRequest {
    pub device: DeviceRegistration,
}

/// `POST /api/v1/managed-swarms/provision` — idempotently create or renew
/// the private swarm owned by a media server. `swarm_id` and `claim_token`
/// are generated and retained by that server, so the rendezvous service
/// never becomes the authority for inviting clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct ProvisionManagedSwarmRequest {
    pub swarm_id: String,
    pub claim_token: String,
    pub swarm_name: String,
    pub device: DeviceRegistration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ProvisionManagedSwarmResponse {
    pub access_token: String,
    pub device_id: String,
    pub swarm: SwarmSummary,
    pub lease_expires_at: String,
}

/// A TV starts this flow and shows `code` to the user. The access token is a
/// pre-authorized random credential whose hash alone is stored by the
/// service; it is unusable until the media server approves the activation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct CreateActivationRequest {
    pub device: DeviceRegistration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateActivationResponse {
    pub activation_id: String,
    pub code: String,
    pub poll_token: String,
    pub access_token: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct LookupActivationRequest {
    pub code: String,
    /// A desktop acting for a LAN peer can only look up that peer's own code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ActivationPreview {
    pub activation_id: String,
    pub device_name: String,
    pub platform: String,
    pub expires_at: String,
    /// What the device will be known by once it is approved. Empty from a
    /// service that does not say.
    #[serde(default)]
    pub cert_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ActivationStatus {
    Pending,
    Approved,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ActivationStatusResponse {
    pub status: ActivationStatus,
    pub device_id: Option<String>,
    pub swarm: Option<SwarmSummary>,
    pub expires_at: String,
}

/// `POST /api/v1/swarms/join` — add an already-registered device (Bearer auth)
/// to another swarm with a fresh join code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct JoinSwarmRequest {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SwarmSummary {
    pub id: String,
    pub name: String,
}

/// One row of `GET /api/v1/swarms/{id}/devices` — everything a peer needs to
/// decide whether and how to connect. `cert_fingerprint` is the pin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SwarmDevice {
    pub device_id: String,
    pub name: String,
    pub device_type: DeviceType,
    pub cert_fingerprint: String,
    pub online: bool,
    /// RFC 3339; None until first seen.
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SwarmDevicesResponse {
    pub swarm: SwarmSummary,
    pub devices: Vec<SwarmDevice>,
}

/// `PATCH /api/v1/devices/{device_id}/metadata` — a device updating its own
/// arbitrary key/value metadata (e.g. a server self-reporting the address
/// peers should dial: `{"peer_addr": "192.168.1.50:8543"}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct MetadataPatchRequest {
    /// Keys set to an empty string are removed; others upserted.
    pub metadata: BTreeMap<String, String>,
}

/// `POST /api/v1/devices/roku-address` — a media server asks the service to
/// check from outside that it answers over HTTPS at `address`, and to tell its
/// approved devices if it does. Without an address, the one the service has is
/// withdrawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct RokuAddressRequest {
    /// Must be the public IPv4 address the request comes from.
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, example = "203.0.113.5:8548"))]
    #[serde(default)]
    pub address: Option<std::net::SocketAddrV4>,
    /// The one certificate authority the server's certificate must come from.
    /// That certificate also has to carry [`roku_certificate_name`].
    #[serde(default)]
    pub ca_pem: Option<String>,
    /// Strangers are taking up the server's connections, so a check that fails
    /// does not mean that the address stopped working.
    #[serde(default)]
    pub crowded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RokuAddressResponse {
    /// The address is on the device list: it worked from outside just now or,
    /// for a crowded server, in the last few minutes.
    pub verified: bool,
}

/// A name in the certificate a server presents to Rokus. It says for which
/// device of the service the server answers, so that nobody else behind the
/// same router can have that address and authority listed as their own.
pub fn roku_certificate_name(device_id: &str) -> String {
    format!("{device_id}.roku.invalid")
}

/// [`SwarmDevice::metadata`] keys the service itself fills in for a media
/// server whose address it has checked: where a Roku reaches it away from home,
/// and the certificate authority to trust there and nowhere else.
pub const ROKU_URL_METADATA: &str = "roku_url";
pub const ROKU_CA_METADATA: &str = "roku_ca";

/// Uniform error body for every non-2xx REST response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_contract_fixtures() {
        for available in [true, false] {
            let response = DemoAvailabilityResponse { available };
            let json = serde_json::to_string(&response).unwrap();
            assert_eq!(json, format!(r#"{{"available":{available}}}"#));
            assert_eq!(
                serde_json::from_str::<DemoAvailabilityResponse>(&json).unwrap(),
                response
            );
        }

        let request = DemoJoinRequest {
            device: DeviceRegistration {
                name: "Living Room TV".into(),
                device_type: DeviceType::Client,
                machine_id: "a1b2c3".into(),
                cert_fingerprint: "ab".repeat(32),
                platform: "firetv-api25".into(),
                app_version: "0.1.0".into(),
                metadata: BTreeMap::new(),
            },
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"device":{"name":"Living Room TV","device_type":"client","machine_id":"a1b2c3","cert_fingerprint":"abababababababababababababababababababababababababababababababab","platform":"firetv-api25","app_version":"0.1.0","metadata":{}}}"#
        );
        assert_eq!(
            serde_json::from_str::<DemoJoinRequest>(&json).unwrap(),
            request
        );
        let mut unknown = serde_json::to_value(&request).unwrap();
        unknown["extra"] = true.into();
        assert!(serde_json::from_value::<DemoJoinRequest>(unknown).is_err());

        let response = RegisterDeviceResponse {
            access_token: "example-token".into(),
            device_id: "dev-1".into(),
            swarm: SwarmSummary {
                id: "sw-1".into(),
                name: "SWARM Demo".into(),
            },
        };
        assert_eq!(
            serde_json::to_string(&response).unwrap(),
            r#"{"access_token":"example-token","device_id":"dev-1","swarm":{"id":"sw-1","name":"SWARM Demo"}}"#
        );
    }

    #[test]
    fn register_request_roundtrip() {
        let req = RegisterDeviceRequest {
            code: "12345678".into(),
            device: DeviceRegistration {
                name: "Living Room TV".into(),
                device_type: DeviceType::Client,
                machine_id: "a1b2c3".into(),
                cert_fingerprint: "ab".repeat(32),
                platform: "firetv-api25".into(),
                app_version: "0.1.0".into(),
                metadata: BTreeMap::from([("model".into(), "AFTKA".into())]),
            },
        };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            serde_json::from_str::<RegisterDeviceRequest>(&json).unwrap(),
            req
        );
    }

    #[test]
    fn requests_reject_unknown_fields() {
        let json = r#"{"code":"12345678","extra":true,"device":{}}"#;
        assert!(serde_json::from_str::<RegisterDeviceRequest>(json).is_err());
    }

    #[test]
    fn responses_tolerate_unknown_fields() {
        let json = r#"{"access_token":"t","device_id":"d","swarm":{"id":"s","name":"Home"},"new_field":1}"#;
        let resp: RegisterDeviceResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.swarm.name, "Home");
    }

    #[test]
    fn device_type_wire_format_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&DeviceType::Both).unwrap(),
            r#""both""#
        );
    }
}

/// `POST /api/v1/desktop-auth/start` — the desktop media server begins a
/// browser sign-in. `code_challenge` is base64url(SHA-256(verifier)) with
/// no padding; only the app knows the verifier, so only it can redeem the
/// approved flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct DesktopAuthStartRequest {
    pub device_name: String,
    pub machine_id: String,
    pub platform: String,
    pub app_version: String,
    pub code_challenge: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DesktopAuthStartResponse {
    pub flow_id: String,
    /// Shown in the app and on the approval page so the person can confirm
    /// they are approving this computer.
    pub user_code: String,
    /// Open this in the system browser.
    pub verification_url: String,
    pub expires_in_seconds: u64,
    pub poll_interval_seconds: u64,
}

/// `POST /api/v1/desktop-auth/token`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct DesktopAuthTokenRequest {
    pub flow_id: String,
    pub code_verifier: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DesktopAuthStatus {
    Pending,
    Approved,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DesktopAuthTokenResponse {
    pub status: DesktopAuthStatus,
    /// Present only when approved: the desktop account token, returned once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<DesktopAccount>,
}

/// `GET /api/v1/desktop-auth/whoami` (Bearer desktop token).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DesktopAccount {
    pub email: String,
    pub is_admin: bool,
}

/// Which side of a move between two media servers a computer is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MoveRole {
    Source,
    Destination,
}

/// `POST /api/v1/desktop-auth/move-proof` (Bearer desktop token): asks
/// whether the computer on the other end of an encrypted session is signed in
/// to the same account. `session` is 64 hexadecimal characters both computers
/// derive from that session; it is not a credential.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct MoveProofRequest {
    pub session: String,
    pub role: MoveRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum MoveProofStatus {
    /// The other computer has not asked yet.
    Waiting,
    /// Both computers are signed in to the same account.
    Matched,
    Mismatched,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MoveProofResponse {
    pub status: MoveProofStatus,
}

/// One TV or other client paired directly with a media server on the local
/// network, as that server reports it. `client_key` is an opaque, stable
/// identifier derived by the server (never a credential).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct LanClientReport {
    pub client_key: String,
    pub name: String,
    /// `quic` (SWARM TV app) or `http` (HTTP-only clients such as Roku).
    pub transport: String,
    pub platform: String,
    /// Unix seconds.
    pub paired_at: i64,
    /// Unix seconds of the last request from this client, if any.
    #[serde(default)]
    pub last_seen_at: Option<i64>,
}

/// `PUT /api/v1/devices/{device_id}/lan-clients` — replaces the server's
/// whole LAN client list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct LanClientsReport {
    pub clients: Vec<LanClientReport>,
}

/// `POST /api/v1/managed-swarms/account` (Bearer owner device token):
/// attach the media server's managed swarm to the signed-in account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct ClaimManagedSwarmAccountRequest {
    pub desktop_token: String,
}

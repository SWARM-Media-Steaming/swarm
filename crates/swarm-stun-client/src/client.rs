//! Device-side REST client for the SWARM STUN server: register a device with
//! a join code, join additional swarms, and fetch a swarm's device roster.
//! (WSS signaling is a separate concern, landing with the hole-punch work in
//! a later phase — this crate covers the REST half of Phase 1's contract.)

use std::collections::BTreeMap;
use swarm_core::rest::{
    ActivationPreview, ActivationStatusResponse, ApiError, CreateActivationRequest,
    CreateActivationResponse, DeviceRegistration, LookupActivationRequest,
    MetadataPatchRequest, ProvisionManagedSwarmRequest, ProvisionManagedSwarmResponse,
    RegisterDeviceRequest, RegisterDeviceResponse, RokuAddressRequest,
    RokuAddressResponse, SwarmDevicesResponse,
};

#[derive(Debug, thiserror::Error)]
pub enum StunClientError {
    #[error("could not reach SWARM server: {0}")]
    Network(String),
    #[error("SWARM server rejected the request ({status}, {code}): {message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    #[error("could not parse SWARM server response: {0}")]
    Decode(String),
}

impl StunClientError {
    /// True for a 401 — the caller's cue to drop the stored token and
    /// prompt for a fresh join code (the recovered Overmind's
    /// 401-then-re-register pattern).
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, StunClientError::Api { status: 401, .. })
    }
}

#[derive(Clone)]
pub struct StunClient {
    http: reqwest::Client,
    base_url: String,
}

impl StunClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    /// The service address every request from this client goes to (without
    /// a trailing slash). Lets a caller check which origin a credential
    /// would be sent to before handing it over.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Redeem a single-use join code, submitting device metadata and the
    /// device's certificate fingerprint (the TOFU trust anchor for every
    /// later peer connection).
    pub async fn register_device(
        &self,
        code: &str,
        device: DeviceRegistration,
    ) -> Result<RegisterDeviceResponse, StunClientError> {
        let request = RegisterDeviceRequest {
            code: code.to_string(),
            device,
        };
        self.post_json("/api/v1/devices/register", &request, None)
            .await
    }

    pub async fn provision_managed_swarm(
        &self,
        request: ProvisionManagedSwarmRequest,
    ) -> Result<ProvisionManagedSwarmResponse, StunClientError> {
        self.post_json("/api/v1/managed-swarms/provision", &request, None)
            .await
    }

    pub async fn create_activation(
        &self,
        device: DeviceRegistration,
        access_token: Option<&str>,
    ) -> Result<CreateActivationResponse, StunClientError> {
        self.post_json(
            "/api/v1/activations",
            &CreateActivationRequest { device },
            access_token,
        )
        .await
    }

    /// Asks the service to check from outside that this server answers at
    /// `address` with a certificate from `ca_pem`, and to tell the approved
    /// devices if it does. No address withdraws the one it has. When `crowded`,
    /// a failed check leaves a confirmed address listed until it lapses.
    pub async fn publish_roku_address(
        &self,
        access_token: &str,
        address: Option<std::net::SocketAddrV4>,
        ca_pem: Option<&str>,
        crowded: bool,
    ) -> Result<bool, StunClientError> {
        let request = RokuAddressRequest {
            address,
            ca_pem: ca_pem.filter(|_| address.is_some()).map(str::to_string),
            crowded,
        };
        let path = "/api/v1/devices/roku-address";
        let answer: RokuAddressResponse =
            self.post_json(path, &request, Some(access_token)).await?;
        Ok(answer.verified)
    }

    pub async fn lookup_activation(
        &self,
        access_token: &str,
        code: &str,
    ) -> Result<ActivationPreview, StunClientError> {
        self.lookup_code(access_token, code, None).await
    }

    async fn lookup_code(
        &self,
        access_token: &str,
        code: &str,
        expected_fingerprint: Option<String>,
    ) -> Result<ActivationPreview, StunClientError> {
        self.post_json(
            "/api/v1/activations/lookup",
            &LookupActivationRequest {
                code: code.to_string(),
                expected_fingerprint,
            },
            Some(access_token),
        )
        .await
    }

    pub async fn approve_activation(
        &self,
        access_token: &str,
        activation_id: &str,
    ) -> Result<ActivationStatusResponse, StunClientError> {
        self.post_json(
            &format!("/api/v1/activations/{activation_id}/approve"),
            &serde_json::json!({}),
            Some(access_token),
        )
        .await
    }

    /// Keep the certificate constraint on both calls. An older service
    /// rejects the extra lookup field before we ever send an approval.
    pub async fn approve_peer_activation(
        &self,
        access_token: &str,
        code: &str,
        fingerprint: &str,
    ) -> Result<ActivationStatusResponse, StunClientError> {
        let preview = self
            .lookup_code(access_token, code, Some(fingerprint.to_owned()))
            .await?;
        let response = self.http
            .post(format!("{}/api/v1/activations/{}/approve", self.base_url, preview.activation_id))
            .bearer_auth(access_token)
            .header("x-swarm-peer-fingerprint", fingerprint)
            .json(&serde_json::json!({}))
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    pub async fn activation_status(
        &self,
        activation_id: &str,
        poll_token: &str,
    ) -> Result<ActivationStatusResponse, StunClientError> {
        self.get_json(
            &format!("/api/v1/activations/{activation_id}"),
            Some(poll_token),
        )
        .await
    }

    /// The swarm's device roster — fingerprints, online status, metadata —
    /// the source of truth for `swarm-p2p`'s `AllowedPeers` set.
    pub async fn swarm_devices(
        &self,
        access_token: &str,
        swarm_id: &str,
    ) -> Result<SwarmDevicesResponse, StunClientError> {
        self.get_json(
            &format!("/api/v1/swarms/{swarm_id}/devices"),
            Some(access_token),
        )
        .await
    }

    /// Take one device off one swarm, without touching its other memberships
    /// or its access token — the client-side half of the STUN server's
    /// `swarms::leave`. A device may remove itself; the media server that owns
    /// the swarm may remove any device it approved.
    pub async fn leave_swarm(
        &self,
        access_token: &str,
        swarm_id: &str,
        device_id: &str,
    ) -> Result<(), StunClientError> {
        let _: serde_json::Value = self
            .delete_json(
                &format!("/api/v1/swarms/{swarm_id}/devices/{device_id}"),
                Some(access_token),
            )
            .await?;
        Ok(())
    }

    /// Update the device's own arbitrary key/value metadata — a server uses
    /// this to self-report the address peers should dial (key
    /// `peer_addr`, value `host:port`), since the STUN roster otherwise
    /// only says a server exists, never where it is. Keys set to an empty
    /// string are removed server-side.
    pub async fn patch_metadata(
        &self,
        access_token: &str,
        device_id: &str,
        metadata: BTreeMap<String, String>,
    ) -> Result<(), StunClientError> {
        let request = MetadataPatchRequest { metadata };
        let _: serde_json::Value = self
            .patch_json(
                &format!("/api/v1/devices/{device_id}/metadata"),
                &request,
                Some(access_token),
            )
            .await?;
        Ok(())
    }

    /// Begin a browser sign-in for the desktop media server.
    pub async fn desktop_auth_start(
        &self,
        request: &swarm_core::rest::DesktopAuthStartRequest,
    ) -> Result<swarm_core::rest::DesktopAuthStartResponse, StunClientError> {
        self.post_json("/api/v1/desktop-auth/start", request, None).await
    }

    /// Poll a browser sign-in; returns the account token once approved.
    pub async fn desktop_auth_token(
        &self,
        flow_id: &str,
        code_verifier: &str,
    ) -> Result<swarm_core::rest::DesktopAuthTokenResponse, StunClientError> {
        let request = swarm_core::rest::DesktopAuthTokenRequest {
            flow_id: flow_id.to_string(),
            code_verifier: code_verifier.to_string(),
        };
        self.post_json("/api/v1/desktop-auth/token", &request, None).await
    }

    /// Check a desktop account token (401 signed out, 403 disabled).
    pub async fn desktop_whoami(
        &self,
        desktop_token: &str,
    ) -> Result<swarm_core::rest::DesktopAccount, StunClientError> {
        self.get_json("/api/v1/desktop-auth/whoami", Some(desktop_token)).await
    }

    pub async fn desktop_logout(&self, desktop_token: &str) -> Result<(), StunClientError> {
        let _: serde_json::Value = self
            .post_json("/api/v1/desktop-auth/logout", &serde_json::json!({}), Some(desktop_token))
            .await?;
        Ok(())
    }

    /// Ask whether the computer on the other end of `session` is signed in
    /// to the same account (moving a server to another computer).
    pub async fn desktop_move_proof(
        &self,
        desktop_token: &str,
        session: &str,
        role: swarm_core::rest::MoveRole,
    ) -> Result<swarm_core::rest::MoveProofStatus, StunClientError> {
        let request = swarm_core::rest::MoveProofRequest {
            session: session.to_string(),
            role,
        };
        let response: swarm_core::rest::MoveProofResponse = self
            .post_json("/api/v1/desktop-auth/move-proof", &request, Some(desktop_token))
            .await?;
        Ok(response.status)
    }

    /// Replace this server's list of directly paired (LAN) clients.
    pub async fn report_lan_clients(
        &self,
        access_token: &str,
        device_id: &str,
        clients: Vec<swarm_core::rest::LanClientReport>,
    ) -> Result<(), StunClientError> {
        let request = swarm_core::rest::LanClientsReport { clients };
        let _: serde_json::Value = self
            .send_json(
                reqwest::Method::PUT,
                &format!("/api/v1/devices/{device_id}/lan-clients"),
                &request,
                Some(access_token),
            )
            .await?;
        Ok(())
    }

    /// Attach the managed swarm this server owns to the signed-in account.
    pub async fn claim_managed_swarm_account(
        &self,
        access_token: &str,
        desktop_token: &str,
    ) -> Result<(), StunClientError> {
        let request = swarm_core::rest::ClaimManagedSwarmAccountRequest {
            desktop_token: desktop_token.to_string(),
        };
        let _: serde_json::Value = self
            .post_json("/api/v1/managed-swarms/account", &request, Some(access_token))
            .await?;
        Ok(())
    }

    async fn send_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Req,
        bearer: Option<&str>,
    ) -> Result<Resp, StunClientError> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base_url))
            .json(body);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    async fn post_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
        bearer: Option<&str>,
    ) -> Result<Resp, StunClientError> {
        let mut request = self
            .http
            .post(format!("{}{path}", self.base_url))
            .json(body);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    async fn patch_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &Req,
        bearer: Option<&str>,
    ) -> Result<Resp, StunClientError> {
        let mut request = self
            .http
            .patch(format!("{}{path}", self.base_url))
            .json(body);
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    async fn delete_json<Resp: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<Resp, StunClientError> {
        let mut request = self.http.delete(format!("{}{path}", self.base_url));
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    async fn get_json<Resp: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<Resp, StunClientError> {
        let mut request = self.http.get(format!("{}{path}", self.base_url));
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|e| StunClientError::Network(e.to_string()))?;
        Self::parse_response(response).await
    }

    async fn parse_response<Resp: serde::de::DeserializeOwned>(
        response: reqwest::Response,
    ) -> Result<Resp, StunClientError> {
        let status = response.status();
        if status.is_success() {
            response
                .json()
                .await
                .map_err(|e| StunClientError::Decode(e.to_string()))
        } else {
            let status_code = status.as_u16();
            match response.json::<ApiError>().await {
                Ok(body) => Err(StunClientError::Api {
                    status: status_code,
                    code: body.code,
                    message: body.message,
                }),
                Err(_) => Err(StunClientError::Api {
                    status: status_code,
                    code: "unknown".into(),
                    message: format!("request failed with status {status_code}"),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::BTreeMap;
    use swarm_core::rest::DeviceType;

    async fn spawn_mock(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{addr}")
    }

    fn sample_device() -> DeviceRegistration {
        DeviceRegistration {
            name: "Test Server".into(),
            device_type: DeviceType::Server,
            machine_id: "abc123".into(),
            cert_fingerprint: "ab".repeat(32),
            platform: "test".into(),
            app_version: "0.1.0".into(),
            metadata: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn register_device_success() {
        let router = Router::new().route(
            "/api/v1/devices/register",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    Json(json!({"access_token": "tok", "device_id": "dev-1", "swarm": {"id": "sw-1", "name": "Home"}})),
                )
            }),
        );
        let base = spawn_mock(router).await;
        let client = StunClient::new(base);
        let result = client
            .register_device("12345678", sample_device())
            .await
            .unwrap();
        assert_eq!(result.access_token, "tok");
        assert_eq!(result.swarm.name, "Home");
    }

    #[tokio::test]
    async fn register_device_maps_api_error() {
        let router = Router::new().route(
            "/api/v1/devices/register",
            post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(json!({"code": "unauthorized", "message": "join code is invalid, expired, or already used"})),
                )
            }),
        );
        let base = spawn_mock(router).await;
        let client = StunClient::new(base);
        let err = client
            .register_device("00000000", sample_device())
            .await
            .unwrap_err();
        assert!(err.is_unauthorized());
        assert!(matches!(err, StunClientError::Api { code, .. } if code == "unauthorized"));
    }

    #[tokio::test]
    async fn swarm_devices_sends_bearer_token() {
        let router = Router::new().route(
            "/api/v1/swarms/sw-1/devices",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers.get("authorization").unwrap(), "Bearer secret-token");
                Json(json!({"swarm": {"id": "sw-1", "name": "Home"}, "devices": []}))
            }),
        );
        let base = spawn_mock(router).await;
        let client = StunClient::new(base);
        let result = client.swarm_devices("secret-token", "sw-1").await.unwrap();
        assert_eq!(result.swarm.name, "Home");
        assert!(result.devices.is_empty());
    }

    #[tokio::test]
    async fn unreachable_server_is_a_network_error() {
        // Nothing listening on this port.
        let client = StunClient::new("http://127.0.0.1:1");
        let err = client
            .register_device("12345678", sample_device())
            .await
            .unwrap_err();
        assert!(matches!(err, StunClientError::Network(_)));
        assert!(!err.is_unauthorized());
    }
}

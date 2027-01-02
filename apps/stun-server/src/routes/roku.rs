//! Where a Roku reaches a media server away from home (issue #906).
//!
//! A server asks for its address to be checked. The service connects to it from
//! outside, and only when the server proves who it is there does the address
//! appear on the device list. Addresses are kept in memory for a few minutes
//! and never stored: a server repeats the request for as long as it works.
//!
//! This makes the service open a connection on request, so it must not be
//! useful for probing anybody: the only address it connects to is the one the
//! request comes from, the time and number of checks are limited, and the
//! answer is the same whatever went wrong.

use crate::authn::require_device;
use crate::error::{ApiResult, AppError};
use crate::security::AllocationLimiter;
use crate::state::SharedState;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::Json;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swarm_core::rest::{roku_certificate_name, RokuAddressRequest, RokuAddressResponse};
use tokio::sync::Semaphore;

/// Servers check again every two minutes.
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);
const MAX_ADDRESSES: usize = 20_000;
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const CHECKS_PER_MINUTE: usize = 10;
const CHECKS_AT_ONCE: usize = 64;
/// One elliptic-curve certificate is about 600 bytes.
const MAX_CA_BYTES: usize = 2048;

struct Address {
    url: String,
    ca_pem: String,
    until: Instant,
}

pub struct Addresses {
    entries: Mutex<HashMap<String, Address>>,
    checks: AllocationLimiter,
    under_way: Semaphore,
    loopback_allowed: AtomicBool,
}

impl Default for Addresses {
    fn default() -> Self {
        Self {
            entries: Default::default(),
            checks: AllocationLimiter::new(CHECKS_PER_MINUTE, Duration::from_secs(60)),
            under_way: Semaphore::new(CHECKS_AT_ONCE),
            loopback_allowed: AtomicBool::new(false),
        }
    }
}

impl Addresses {
    /// The URL and certificate authority to use for `device_id`.
    pub fn get(&self, device_id: &str) -> Option<(String, String)> {
        let entries = self.entries.lock().unwrap();
        let address = entries.get(device_id)?;
        (address.until > Instant::now()).then(|| (address.url.clone(), address.ca_pem.clone()))
    }

    fn withdraw(&self, device_id: &str) {
        self.entries.lock().unwrap().remove(device_id);
    }

    /// Whether this is what was confirmed last, and not long ago.
    fn holds(&self, device_id: &str, url: &str, ca_pem: &str) -> bool {
        self.get(device_id)
            .is_some_and(|(listed, ca)| listed == url && ca == ca_pem)
    }

    fn publish(&self, device_id: String, url: String, ca_pem: String) -> bool {
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap();
        if entries.len() >= MAX_ADDRESSES {
            entries.retain(|_, address| address.until > now);
        }
        if entries.len() >= MAX_ADDRESSES && !entries.contains_key(&device_id) {
            return false;
        }
        let until = now + KEPT_FOR;
        entries.insert(device_id, Address { url, ca_pem, until });
        true
    }

    /// For tests, where every server is on this computer.
    #[doc(hidden)]
    pub fn allow_loopback(&self) {
        self.loopback_allowed.store(true, Ordering::Relaxed);
    }

    /// Whether the service may connect to `address` for a caller at `caller`.
    fn may_check(&self, caller: IpAddr, address: SocketAddrV4) -> bool {
        let ip = *address.ip();
        let allowed =
            is_public(ip) || (ip.is_loopback() && self.loopback_allowed.load(Ordering::Relaxed));
        allowed && address.port() != 0 && caller.to_canonical() == IpAddr::V4(ip)
    }
}

fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

/// Exactly one certificate and nothing else, because devices are given this
/// text as it is.
fn one_certificate(pem: &str) -> Option<reqwest::Certificate> {
    let body = pem
        .trim()
        .strip_prefix("-----BEGIN CERTIFICATE-----")?
        .strip_suffix("-----END CERTIFICATE-----")?;
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"+/=\r\n".contains(&b);
    if pem.len() > MAX_CA_BYTES || !body.bytes().all(plain) {
        return None;
    }
    reqwest::Certificate::from_pem(pem.as_bytes()).ok()
}

/// Whether a server with a certificate from `ca` for this very address and
/// `device_id` answers. It is asked without a credential, so the right answer
/// is a refusal.
async fn answers(url: &str, ca: reqwest::Certificate, device_id: &str) -> bool {
    let client = reqwest::Client::builder()
        .tls_built_in_root_certs(false)
        .add_root_certificate(ca)
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CHECK_TIMEOUT)
        .tls_info(true)
        .build();
    let Ok(client) = client else { return false };
    let request = client.get(format!("{url}/catalog/thumbprint"));
    let Ok(answer) = request.send().await else {
        return false;
    };
    // The chain is verified, and a name is plain text in a certificate.
    let name = roku_certificate_name(device_id);
    let tls = answer.extensions().get::<reqwest::tls::TlsInfo>();
    let certificate = tls.and_then(|tls| tls.peer_certificate());
    let named =
        certificate.is_some_and(|der| der.windows(name.len()).any(|part| part == name.as_bytes()));
    named && answer.status() == reqwest::StatusCode::UNAUTHORIZED
}

#[utoipa::path(post, path = "/api/v1/devices/roku-address", request_body = RokuAddressRequest,
    responses((status = 200, body = RokuAddressResponse)), security(("bearerAuth" = [])), tag = "devices")]
pub async fn publish(
    State(state): State<SharedState>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<RokuAddressRequest>,
) -> ApiResult<Json<RokuAddressResponse>> {
    let device = require_device(&state, &headers).await?;
    if device.is_demo || device.device_type != "server" {
        return Err(AppError::forbidden("only a media server has an address"));
    }
    let addresses = &state.hub.roku;
    let Some(address) = request.address else {
        addresses.withdraw(&device.device_id);
        return Ok(Json(RokuAddressResponse { verified: false }));
    };
    if !addresses.may_check(caller.ip(), address) {
        addresses.withdraw(&device.device_id);
        return Err(AppError::bad_request(
            "invalid_address",
            "the address must be the public IPv4 address this request comes from",
        ));
    }
    let ca_pem = request.ca_pem.unwrap_or_default();
    let ca = one_certificate(&ca_pem)
        .ok_or_else(|| AppError::bad_request("invalid_ca", "expected one certificate"))?;
    if !addresses.checks.allow(caller.ip()) {
        return Err(AppError::too_many_requests());
    }
    let _place = addresses
        .under_way
        .try_acquire()
        .map_err(|_| AppError::too_many_requests())?;
    let url = format!("https://{address}");
    let device_id = device.device_id;
    let verified = if answers(&url, ca, &device_id).await {
        addresses.publish(device_id.clone(), url, ca_pem)
    } else {
        // Not renewed, so it lapses unless a later check gets through.
        request.crowded && addresses.holds(&device_id, &url, &ca_pem)
    };
    if !verified {
        addresses.withdraw(&device_id);
    }
    Ok(Json(RokuAddressResponse { verified }))
}

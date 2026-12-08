//! SWARM account sign-in for the desktop app.
//!
//! The app does not load (no media server core starts) until the person has
//! signed in with their SWARM account and that sign-in has been verified
//! with the service on this launch. Sign-in happens in the system browser:
//! the app starts a flow, opens `stun.swarm-media.tv`, and polls with a
//! secret verifier until the person approves it there; the browser never
//! hands a credential back through a URL. If the service cannot be reached
//! at launch, the app shows a retry screen instead of loading.
//!
//! The account token is kept in a permission-restricted file in the app
//! data directory (same reasoning as the STUN token: OS keychain access is
//! tied to the code signature and breaks across unsigned rebuilds).
//!
//! Only `main()` registers [`AccountState`]; the backend test harness does
//! not, so `AppState::core` treats a missing state as "no gate".

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use swarm_core::rest::{DesktopAuthStartRequest, DesktopAuthStatus};
use swarm_stun_client::{StunClient, StunClientError, TokenStore};
use tauri::{Emitter, Manager};
use tokio::sync::Mutex;

pub const DEFAULT_SERVICE_URL: &str = "https://stun.swarm-media.tv";
const VERIFY_TIMEOUT: Duration = Duration::from_secs(12);
pub const STATUS_EVENT: &str = "account-status";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AccountPhase {
    /// Not verified yet on this launch.
    Checking,
    SignedIn,
    SignedOut,
    /// A browser sign-in is waiting for approval.
    Waiting,
    /// The service could not be reached to verify the sign-in.
    Unreachable,
    /// The account was disabled by an administrator.
    Disabled,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountStatus {
    pub phase: AccountPhase,
    pub email: Option<String>,
    pub is_admin: bool,
    pub message: Option<String>,
    pub service_url: String,
    pub user_code: Option<String>,
    pub verification_url: Option<String>,
}

pub struct AccountState {
    service_url: String,
    token_path: PathBuf,
    data_dir: PathBuf,
    status: Mutex<AccountStatus>,
    token: Mutex<Option<String>>,
    /// Bumped to cancel a running sign-in poll.
    flow_generation: AtomicU64,
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

pub fn code_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// The computer's friendly name, shown on the approval page and in the
/// account's list of signed-in computers.
fn computer_name() -> String {
    if let Ok(name) = std::env::var("SWARM_DEVICE_NAME") {
        if !name.trim().is_empty() {
            return name.trim().to_string();
        }
    }
    let from_command = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let name = if cfg!(target_os = "macos") {
        from_command("scutil", &["--get", "ComputerName"])
    } else if cfg!(windows) {
        std::env::var("COMPUTERNAME").ok()
    } else {
        from_command("hostname", &[])
    };
    name.map(|n| n.chars().take(64).collect())
        .unwrap_or_else(|| "SWARM Media Server".into())
}

impl AccountState {
    pub fn new(data_dir: PathBuf, service_url: Option<String>) -> Self {
        let service_url = service_url
            .unwrap_or_else(|| DEFAULT_SERVICE_URL.into())
            .trim_end_matches('/')
            .to_string();
        Self {
            token_path: data_dir.join("account-token"),
            data_dir,
            status: Mutex::new(AccountStatus {
                phase: AccountPhase::Checking,
                email: None,
                is_admin: false,
                message: None,
                service_url: service_url.clone(),
                user_code: None,
                verification_url: None,
            }),
            service_url,
            token: Mutex::new(None),
            flow_generation: AtomicU64::new(0),
        }
    }

    fn store(&self) -> TokenStore {
        TokenStore::file_only(self.token_path.clone())
    }

    fn client(&self) -> StunClient {
        StunClient::new(self.service_url.clone())
    }

    pub async fn is_signed_in(&self) -> bool {
        self.status.lock().await.phase == AccountPhase::SignedIn
    }

    pub async fn token(&self) -> Option<String> {
        self.token.lock().await.clone()
    }

    pub async fn status(&self) -> AccountStatus {
        self.status.lock().await.clone()
    }

    async fn set_status(&self, update: impl FnOnce(&mut AccountStatus)) -> AccountStatus {
        let mut status = self.status.lock().await;
        update(&mut status);
        status.clone()
    }

    /// Verify the saved sign-in with the service. Runs on every launch (the
    /// first status request) and whenever the person presses Retry.
    pub async fn verify(&self) -> AccountStatus {
        let saved = self.store().load().ok().flatten();
        let Some(token) = saved else {
            *self.token.lock().await = None;
            return self
                .set_status(|s| {
                    s.phase = AccountPhase::SignedOut;
                    s.email = None;
                    s.message = None;
                })
                .await;
        };
        let result = tokio::time::timeout(VERIFY_TIMEOUT, self.client().desktop_whoami(&token)).await;
        match result {
            Ok(Ok(account)) => {
                *self.token.lock().await = Some(token);
                self.set_status(|s| {
                    s.phase = AccountPhase::SignedIn;
                    s.email = Some(account.email);
                    s.is_admin = account.is_admin;
                    s.message = None;
                    s.user_code = None;
                    s.verification_url = None;
                })
                .await
            }
            Ok(Err(StunClientError::Api { status: 401, .. })) => {
                let _ = self.store().delete();
                *self.token.lock().await = None;
                self.set_status(|s| {
                    s.phase = AccountPhase::SignedOut;
                    s.email = None;
                    s.message = Some("You were signed out. Sign in again to continue.".into());
                })
                .await
            }
            Ok(Err(StunClientError::Api { status: 403, message, .. })) => {
                let _ = self.store().delete();
                *self.token.lock().await = None;
                self.set_status(|s| {
                    s.phase = AccountPhase::Disabled;
                    s.message = Some(message);
                })
                .await
            }
            Ok(Err(err)) => {
                tracing::warn!(%err, "could not verify SWARM sign-in");
                self.set_status(|s| {
                    s.phase = AccountPhase::Unreachable;
                    s.message = Some(err.to_string());
                })
                .await
            }
            Err(_) => {
                self.set_status(|s| {
                    s.phase = AccountPhase::Unreachable;
                    s.message = Some("The SWARM service did not answer in time.".into());
                })
                .await
            }
        }
    }

    /// Start a browser sign-in and poll for approval in the background.
    pub async fn begin_sign_in<R: tauri::Runtime>(
        self: &Arc<Self>,
        app: tauri::AppHandle<R>,
    ) -> Result<AccountStatus, String> {
        let mut verifier_bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut verifier_bytes);
        let verifier = hex::encode(verifier_bytes);
        let machine_id = swarm_stun_client::machine_id::ensure_machine_id(&self.data_dir)
            .map_err(|e| e.to_string())?;
        let request = DesktopAuthStartRequest {
            device_name: computer_name(),
            machine_id,
            platform: std::env::consts::OS.to_string(),
            app_version: app.package_info().version.to_string(),
            code_challenge: code_challenge(&verifier),
        };
        let started = tokio::time::timeout(VERIFY_TIMEOUT, self.client().desktop_auth_start(&request))
            .await
            .map_err(|_| "The SWARM service did not answer in time.".to_string())?
            .map_err(|e| e.to_string())?;
        let generation = self.flow_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let status = self
            .set_status(|s| {
                s.phase = AccountPhase::Waiting;
                s.message = None;
                s.user_code = Some(started.user_code.clone());
                s.verification_url = Some(started.verification_url.clone());
            })
            .await;
        {
            use tauri_plugin_opener::OpenerExt;
            if let Err(err) = app.opener().open_url(&started.verification_url, None::<&str>) {
                tracing::warn!(%err, "could not open the browser for sign-in");
            }
        }
        let this = Arc::clone(self);
        let interval = Duration::from_secs(started.poll_interval_seconds.clamp(1, 10));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(started.expires_in_seconds);
        let flow_id = started.flow_id;
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                if this.flow_generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                if tokio::time::Instant::now() > deadline {
                    let status = this
                        .set_status(|s| {
                            s.phase = AccountPhase::SignedOut;
                            s.user_code = None;
                            s.verification_url = None;
                            s.message = Some("The sign-in request expired. Try again.".into());
                        })
                        .await;
                    let _ = app.emit(STATUS_EVENT, status);
                    return;
                }
                let response = match this.client().desktop_auth_token(&flow_id, &verifier).await {
                    Ok(response) => response,
                    Err(err) => {
                        tracing::debug!(%err, "sign-in poll failed; will retry");
                        continue;
                    }
                };
                match response.status {
                    DesktopAuthStatus::Pending => continue,
                    DesktopAuthStatus::Expired => {
                        let status = this
                            .set_status(|s| {
                                s.phase = AccountPhase::SignedOut;
                                s.user_code = None;
                                s.verification_url = None;
                                s.message = Some("The sign-in request expired. Try again.".into());
                            })
                            .await;
                        let _ = app.emit(STATUS_EVENT, status);
                        return;
                    }
                    DesktopAuthStatus::Approved => {
                        let (Some(token), Some(account)) = (response.token, response.account) else {
                            continue;
                        };
                        if let Err(err) = this.store().save(&token) {
                            tracing::error!(%err, "could not save the SWARM sign-in");
                        }
                        *this.token.lock().await = Some(token.clone());
                        let status = this
                            .set_status(|s| {
                                s.phase = AccountPhase::SignedIn;
                                s.email = Some(account.email);
                                s.is_admin = account.is_admin;
                                s.message = None;
                                s.user_code = None;
                                s.verification_url = None;
                            })
                            .await;
                        if let Some(state) = app.try_state::<crate::AppState>() {
                            if let Some(core) = state.core.get() {
                                core.set_account_token(Some(token));
                            }
                        }
                        let _ = app.emit(STATUS_EVENT, status);
                        if let Some(window) = app.get_webview_window(crate::MAIN_WINDOW_LABEL) {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                        return;
                    }
                }
            }
        });
        Ok(status)
    }

    pub async fn cancel_sign_in(&self) -> AccountStatus {
        self.flow_generation.fetch_add(1, Ordering::SeqCst);
        self.set_status(|s| {
            if s.phase == AccountPhase::Waiting {
                s.phase = AccountPhase::SignedOut;
            }
            s.user_code = None;
            s.verification_url = None;
        })
        .await
    }

    pub async fn sign_out(&self) -> AccountStatus {
        self.flow_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(token) = self.token.lock().await.take() {
            let _ = tokio::time::timeout(VERIFY_TIMEOUT, self.client().desktop_logout(&token)).await;
        }
        let _ = self.store().delete();
        self.set_status(|s| {
            s.phase = AccountPhase::SignedOut;
            s.email = None;
            s.is_admin = false;
            s.message = None;
            s.user_code = None;
            s.verification_url = None;
        })
        .await
    }

    pub fn service_url(&self) -> &str {
        &self.service_url
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_rfc7636_example() {
        // RFC 7636 appendix B.
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn base64url_has_no_padding() {
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
    }
}

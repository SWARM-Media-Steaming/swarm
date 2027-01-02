//! Answers the SWARM service when the owner approves a device on the account
//! website. The code came from this server, so the service cannot check it: it
//! asks over the signaling session this server already keeps open.
//!
//! A question is a top-level message, which only the service can send. Another
//! device can have a [`SignalMessage::Signal`] relayed, and its payload cannot
//! hold one. It must also name this server's own registration with the service
//! the session is open to. The owner's switch in My Devices is checked here as
//! well as by the service. No pairing secret or device token is ever sent.

use crate::state_db::client_key;
use crate::{platform, ServerCore};
use std::sync::Arc;
use swarm_core::signal::{SignalMessage, WebsiteOperation, WebsiteResult};
use swarm_stun_client::signaling::SignalingClient;
use tokio::sync::mpsc;

/// Takes the service's questions out of a signaling session and passes on
/// everything else. They cannot wait in the same queue: a hole punch holds it
/// for seconds and throws away what it does not expect. Ends, and lets go of
/// the session, when the returned receiver is dropped.
pub(crate) fn intercept(
    core: &Arc<ServerCore>,
    base_url: &str,
    signaling: SignalingClient,
    mut inbound: mpsc::UnboundedReceiver<SignalMessage>,
) -> mpsc::UnboundedReceiver<SignalMessage> {
    let (forward, rest) = mpsc::unbounded_channel();
    let core = Arc::downgrade(core);
    let origin = platform::origin(base_url).map(String::from);
    let mut registration = match core.upgrade() {
        Some(core) => core.platform.registration(),
        None => return rest,
    };
    // Say so at once if this server is already registered.
    registration.mark_changed();
    tokio::spawn(async move {
        loop {
            let message = tokio::select! {
                _ = forward.closed() => return,
                changed = registration.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let server_id = registration
                        .borrow_and_update()
                        .as_ref()
                        .filter(|r| Some(&r.origin) == origin.as_ref())
                        .map(|r| r.server_id.clone());
                    if let Some(server_id) = server_id {
                        let _ = signaling.send(SignalMessage::WebsiteReady { server_id });
                    }
                    continue;
                }
                message = inbound.recv() => message,
            };
            let Some(message) = message else { return };
            let SignalMessage::WebsiteRequest {
                request_id,
                server_id,
                operation,
            } = message
            else {
                if forward.send(message).is_err() {
                    return;
                }
                continue;
            };
            let ours = registration
                .borrow()
                .as_ref()
                .is_some_and(|r| r.server_id == server_id && Some(&r.origin) == origin.as_ref());
            let (core, signaling) = (core.clone(), signaling.clone());
            tokio::spawn(async move {
                let Some(core) = core.upgrade() else { return };
                let result = if ours && core.is_serving() && !core.demo_mode {
                    answer(&core, operation).await
                } else {
                    WebsiteResult::Failed
                };
                let _ = signaling.send(SignalMessage::WebsiteReply { request_id, result });
            });
        }
    });
    rest
}

async fn answer(core: &ServerCore, operation: WebsiteOperation) -> WebsiteResult {
    let approving = matches!(
        operation,
        WebsiteOperation::Lookup { .. } | WebsiteOperation::Approve { .. }
    );
    if approving && !core.platform.website_approval_allowed(core) {
        return WebsiteResult::Disabled;
    }
    match operation {
        WebsiteOperation::Lookup { code } => {
            let found = match core.lan_service.find_code(&code).await {
                Some((id, name)) => Some((id, name, false)),
                None => core
                    .http_media
                    .find_code(&code)
                    .map(|(id, name)| (id, name, true)),
            };
            match found {
                Some((activation_id, name, roku)) => WebsiteResult::Found {
                    activation_id,
                    name,
                    roku,
                },
                None => WebsiteResult::Missing,
            }
        }
        WebsiteOperation::Approve { activation_id } => approve(core, &activation_id).await,
        WebsiteOperation::Remove { device } => remove(core, &device).await,
        WebsiteOperation::Sync => match core.resync().await {
            Ok(_) => WebsiteResult::Done,
            Err(_) => WebsiteResult::Failed,
        },
    }
}

/// Approves with the code, exactly as the button in My Devices does.
async fn approve(core: &ServerCore, activation_id: &str) -> WebsiteResult {
    let (name, device) = if let Some(code) = core.lan_service.code_of(activation_id).await {
        match core.approve_lan_pairing(&code).await {
            Ok(approval) => (approval.name, client_key("quic", &approval.fingerprint)),
            Err(crate::lan::LanPairingError::Database(_)) => return WebsiteResult::Failed,
            Err(_) => return WebsiteResult::Missing,
        }
    } else if let Some(code) = core.http_media.code_of(activation_id) {
        match core.approve_http_media_pairing(&code).await {
            Ok((name, token)) => (
                name,
                client_key("http", &crate::http_media::token_hash(&token)),
            ),
            Err("storage_error") => return WebsiteResult::Failed,
            Err(_) => return WebsiteResult::Missing,
        }
    } else {
        return WebsiteResult::Missing;
    };
    let message = format!("{name} was approved. It will connect automatically.");
    if let Err(error) = core
        .library
        .record_server_notification("success", "Device approved on the website", &message)
        .await
    {
        tracing::warn!(%error, "could not save the website approval notification");
    }
    WebsiteResult::Approved { device }
}

async fn remove(core: &ServerCore, key: &str) -> WebsiteResult {
    let id = match core.my_device_by_key(key).await {
        Ok(Some(id)) => id,
        // Already removed here.
        Ok(None) => return WebsiteResult::Done,
        Err(_) => return WebsiteResult::Failed,
    };
    match core.remove_my_device(&id).await {
        Ok(()) => WebsiteResult::Done,
        Err(error) => {
            tracing::warn!(%error, "could not remove a device the website asked to remove");
            WebsiteResult::Failed
        }
    }
}

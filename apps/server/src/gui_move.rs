//! Tauri commands for moving the media server to another computer. The work
//! itself is in `swarm_server::server_move`; these connect it to the account
//! sign-in, the running server, the dashboard and the restart that finishes
//! it.

use crate::settings::{self, MediaRootHealth, MediaRootSetting};
use crate::{account_state, app_data_dir, AppState};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarm_server::backup::normalize_root_path;
use swarm_server::server_move::{
    self, discovery,
    journal::{self, Peer, Standing},
    Code, MoveError, MoveStatus, Phase, ReceiveOptions, Received, SendOptions, Sent, Status,
    Switch, Tuning,
};
use swarm_server::AccountToken;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::{mpsc, watch};

/// How long to look for computers waiting to receive, or for a server that
/// is still running.
const LOOK: Duration = Duration::from_secs(3);
/// How often a server that has changed hands makes sure that it still runs
/// on one computer only. Asking before it starts is not enough: both may
/// start at once, or one may wake from sleep with its server running.
const WATCH: Duration = Duration::from_secs(60);

/// The move under way in this process, if any.
#[derive(Default)]
pub(crate) struct MoveState {
    status: Status,
    running: Mutex<Option<Running>>,
    /// The other computer's name, when this one's server turned out to be
    /// running there.
    elsewhere: Mutex<Option<String>>,
    /// Restarts asked for, which a test cannot really do.
    #[cfg(test)]
    pub(crate) restarts: std::sync::atomic::AtomicUsize,
}

struct Running {
    cancel: watch::Sender<bool>,
    /// Only while receiving.
    switch: Option<mpsc::Sender<Switch>>,
}

pub(crate) fn move_state<R: Runtime>(app: &AppHandle<R>) -> Arc<MoveState> {
    // Does nothing when it is there already.
    app.manage(Arc::<MoveState>::default());
    Arc::clone(&app.state::<Arc<MoveState>>())
}

pub(crate) fn is_active<R: Runtime>(app: &AppHandle<R>) -> bool {
    move_state(app).running.lock().unwrap().is_some()
}

/// For actions that would pull the data directory or the process out from
/// under a move.
pub(crate) fn ensure_idle<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    if is_active(app) {
        return Err("This server is being moved. Finish or cancel the move first.".into());
    }
    Ok(())
}

/// This computer only listens while its receive screen can be seen: the window
/// was closed, or the sign-in screen took its place.
pub(crate) fn receive_screen_left<R: Runtime>(app: &AppHandle<R>) {
    let state = move_state(app);
    if state.status.get().phase == Phase::Waiting {
        state.cancel();
    }
}

/// Fails with `"server_moved"`, which the dashboard answers with the move
/// screen, when this computer's server must not start. Takes a few seconds
/// where the server has ever changed hands, to ask whether the other computer
/// is running it.
pub(crate) async fn refuse_to_start<R: Runtime>(
    app: &AppHandle<R>,
    data_dir: &std::path::Path,
) -> Result<(), String> {
    let state = move_state(app);
    // Once seen running elsewhere, only the user starts it here.
    if is_kept_off(app, data_dir) {
        return Err("server_moved".into());
    }
    if let Some(twin) = journal::twin(data_dir) {
        if is_running(&twin.peer).await {
            tracing::warn!("another computer is running this server; not starting it here");
            *state.elsewhere.lock().unwrap() = Some(twin.peer.name);
            return Err("server_moved".into());
        }
    }
    Ok(())
}

/// For a server that has just started: stops it if the other computer turns
/// out to be running it too, by the user's later choice.
pub(crate) fn watch_twin<R: Runtime>(app: &AppHandle<R>, data_dir: &std::path::Path) {
    if journal::twin(data_dir).is_none() {
        return;
    }
    let (app, data_dir) = (app.clone(), data_dir.to_path_buf());
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(WATCH).await;
            if give_way(&app, &data_dir).await {
                return;
            }
        }
    });
}

pub(crate) async fn give_way<R: Runtime>(app: &AppHandle<R>, data_dir: &std::path::Path) -> bool {
    let Some(twin) = journal::twin(data_dir) else {
        return false;
    };
    let Peer {
        address,
        info_port,
        fingerprint,
        name,
    } = twin.peer;
    let address = SocketAddr::new(address, info_port);
    let latest = discovery::latest_claim(address, &fingerprint, LOOK).await;
    // This computer may have answered too, so only a later claim counts.
    if latest.is_none_or(|claim| claim <= twin.claimed_at_ms) || is_active(app) {
        return false;
    }
    let Some(core) = app.state::<AppState>().core.get().cloned() else {
        return false;
    };
    tracing::warn!("another computer is running this server; stopping it here");
    *move_state(app).elsewhere.lock().unwrap() = Some(name);
    core.hold_serving();
    emit(app);
    true
}

/// Whether the server stays off here whatever becomes of a move.
fn is_kept_off<R: Runtime>(app: &AppHandle<R>, data_dir: &std::path::Path) -> bool {
    journal::blocks_start(data_dir) || move_state(app).elsewhere.lock().unwrap().is_some()
}

impl MoveState {
    fn begin(&self, running: Running) -> Result<(), String> {
        let mut slot = self.running.lock().unwrap();
        if slot.is_some() {
            return Err("A move is already under way.".into());
        }
        *slot = Some(running);
        Ok(())
    }

    fn cancel(&self) {
        if let Some(running) = &*self.running.lock().unwrap() {
            running.cancel.send_replace(true);
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct MoveView {
    status: MoveStatus,
    active: bool,
    /// What this computer has on record from a finished or interrupted move.
    standing: Standing,
}

fn view<R: Runtime>(app: &AppHandle<R>) -> Result<MoveView, String> {
    let state = move_state(app);
    Ok(MoveView {
        active: is_active(app),
        status: state.status.get(),
        standing: standing(app, &app_data_dir(app)?),
    })
}

fn standing<R: Runtime>(app: &AppHandle<R>, data_dir: &std::path::Path) -> Standing {
    let on_record = journal::standing(data_dir);
    match move_state(app).elsewhere.lock().unwrap().clone() {
        Some(name) if matches!(on_record, Standing::Clear { .. }) => {
            Standing::RunningElsewhere { name }
        }
        _ => on_record,
    }
}

#[tauri::command]
pub(crate) async fn move_status<R: Runtime>(app: AppHandle<R>) -> Result<MoveView, String> {
    view(&app)
}

/// Put a move that ended away, so the dashboard stops showing it.
#[tauri::command]
pub(crate) async fn move_dismiss<R: Runtime>(app: AppHandle<R>) -> Result<MoveView, String> {
    if !is_active(&app) {
        move_state(&app)
            .status
            .update(|s| *s = MoveStatus::default());
    }
    view(&app)
}

#[tauri::command]
pub(crate) async fn move_cancel<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    move_state(&app).cancel();
    Ok(())
}

async fn signed_in<R: Runtime>(app: &AppHandle<R>) -> Result<AccountToken, String> {
    let credential = match account_state(app) {
        Some(account) => account.credential().await,
        None => None,
    };
    credential.ok_or_else(|| "Sign in to your SWARM account on this computer first.".into())
}

// ---------------------------------------------------------------------------
// This computer receives
// ---------------------------------------------------------------------------

#[tauri::command]
pub(crate) async fn move_receive_start<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let data_dir = app_data_dir(&app)?;
    // Moving back to a computer the server left is fine.
    if !matches!(
        standing(&app, &data_dir),
        Standing::Clear { .. } | Standing::MovedOut { .. } | Standing::RunningElsewhere { .. }
    ) {
        return Err("Finish the earlier move first.".into());
    }
    let account = signed_in(&app).await?;
    let (cancel, cancelled) = watch::channel(false);
    let (switch, choices) = mpsc::channel(1);
    let state = move_state(&app);
    state.begin(Running {
        cancel,
        switch: Some(switch),
    })?;
    // One that is off already must not be started if the move stops.
    let (own, own_dir) = (app.clone(), data_dir.clone());
    let own_core = move || {
        (!is_kept_off(&own, &own_dir))
            .then(|| own.try_state::<AppState>()?.core.get().cloned())
            .flatten()
    };
    let options = ReceiveOptions {
        data_dir,
        name: crate::gui_account::computer_name(),
        account,
        bind: transfer_bind(&app),
        own_core: Arc::new(own_core),
        tuning: Tuning::default(),
    };
    run(app, async move {
        let received = server_move::receive(options, &state.status, choices, cancelled).await?;
        Ok(match received {
            Received::Committed => Ended::Done("Restarting SWARM to take over."),
            Received::InDoubt => Ended::InDoubt,
        })
    });
    Ok(())
}

fn transfer_bind<R: Runtime>(app: &AppHandle<R>) -> SocketAddr {
    if app.state::<AppState>().test_bind_override.is_some() {
        return "127.0.0.1:0".parse().unwrap();
    }
    // Same override convention as SWARM_PEER_BIND.
    std::env::var("SWARM_TRANSFER_BIND")
        .ok()
        .and_then(|bind| bind.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([0, 0, 0, 0], server_move::DEFAULT_PORT)))
}

/// Whether this computer can read each media folder, at the paths the user
/// has chosen so far (label to path; others keep the old computer's path).
#[tauri::command]
pub(crate) async fn move_check_folders<R: Runtime>(
    app: AppHandle<R>,
    root_map: HashMap<String, String>,
) -> Result<Vec<MediaRootHealth>, String> {
    let checks = move_state(&app).status.get().roots.into_iter().map(|root| {
        let path = match root_map.get(&root.label) {
            Some(path) => normalize_root_path(path),
            None => root.path,
        };
        let root = MediaRootSetting {
            label: root.label,
            path,
            reconnect_url: None,
            asset_type: Default::default(),
        };
        // Each waits up to a few seconds for a share that does not answer.
        tokio::task::spawn_blocking(move || settings::media_root_health(&[root]).remove(0))
    });
    let mut folders = Vec::new();
    for check in futures_util::future::join_all(checks).await {
        folders.push(check.map_err(|error| error.to_string())?);
    }
    Ok(folders)
}

/// Ask this computer to connect one of the old computer's shares. The
/// operating system asks for the password; SWARM never sees it. Returns the
/// folder to use.
#[tauri::command]
pub(crate) async fn move_connect_share<R: Runtime>(
    app: AppHandle<R>,
    label: String,
) -> Result<String, String> {
    let root = move_state(&app)
        .status
        .get()
        .roots
        .into_iter()
        .find(|root| root.label == label)
        .ok_or("That media folder is not part of the move.")?;
    let share = root
        .share
        .as_deref()
        .and_then(settings::parse_share_url)
        .ok_or("That media folder is not on a network share.")?;
    let mounted = tokio::task::spawn_blocking(move || {
        settings::connect_smb_share(
            "share",
            &share.server,
            &share.share,
            share.username.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(settings::folder_on_share(&mounted.path, &root.path))
}

/// The point of no return, from the list of media folders.
#[tauri::command]
pub(crate) async fn move_receive_switch<R: Runtime>(
    app: AppHandle<R>,
    root_map: HashMap<String, String>,
    skip_unreachable: bool,
) -> Result<(), String> {
    let state = move_state(&app);
    if state.status.get().phase != Phase::Shares {
        return Err("The copy has not finished yet.".into());
    }
    if !skip_unreachable {
        let missing: Vec<_> = move_check_folders(app, root_map.clone())
            .await?
            .into_iter()
            .filter(|folder| !folder.available)
            .map(|folder| folder.label)
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "This computer cannot read: {}. Connect it or choose another folder, or continue without it.",
                missing.join(", ")
            ));
        }
    }
    let switch = state
        .running
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|running| running.switch.clone())
        .ok_or("The other computer is no longer connected.")?;
    switch
        .try_send(Switch { root_map })
        .map_err(|_| "The switch has already started.".to_string())
}

// ---------------------------------------------------------------------------
// This computer sends
// ---------------------------------------------------------------------------

#[tauri::command]
pub(crate) async fn move_find_receivers() -> Vec<discovery::Receiver> {
    discovery::find_receivers(LOOK).await
}

#[tauri::command]
pub(crate) async fn move_send_start<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppState>,
    address: String,
    code: String,
) -> Result<(), String> {
    let target = server_move::parse_address(&address)?;
    let code = Code::parse(&code).ok_or("Enter the 8-digit code shown on the other computer.")?;
    let account = signed_in(&app).await?;
    let data_dir = app_data_dir(&app)?;
    if is_kept_off(&app, &data_dir) {
        return Err("server_moved".into());
    }
    let core = state
        .core(&app)
        .await
        .map_err(|error| match error.as_str() {
            "not_configured" => "There is no media server on this computer to move yet.".into(),
            _ => error,
        })?;
    let (cancel, cancelled) = watch::channel(false);
    let moves = move_state(&app);
    moves.begin(Running {
        cancel,
        switch: None,
    })?;
    let options = SendOptions {
        core,
        data_dir,
        name: crate::gui_account::computer_name(),
        account,
        target,
        code,
        tuning: Tuning::default(),
    };
    run(app, async move {
        let sent = server_move::send(options, &moves.status, cancelled).await?;
        Ok(match sent {
            Sent::Moved => Ended::Done("The other computer is the server now."),
            Sent::InDoubt => Ended::InDoubt,
        })
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Running and ending
// ---------------------------------------------------------------------------

enum Ended {
    Done(&'static str),
    InDoubt,
}

fn run<R: Runtime>(
    app: AppHandle<R>,
    work: impl std::future::Future<Output = Result<Ended, MoveError>> + Send + 'static,
) {
    let state = move_state(&app);
    let progress_app = app.clone();
    let mut changes = state.status.subscribe();
    let progress = tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            changes.borrow_and_update();
            emit(&progress_app);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    tokio::spawn(async move {
        let result = work.await;
        progress.abort();
        // Every message is written for the user and free of secrets.
        match &result {
            Ok(Ended::Done(_)) => tracing::info!("server move finished"),
            Ok(Ended::InDoubt) => tracing::warn!("server move interrupted during the switch"),
            Err(error) => tracing::warn!(%error, "server move stopped"),
        }
        state.status.update(|s| {
            s.can_cancel = false;
            s.code = None;
            (s.phase, s.message) = match &result {
                Ok(Ended::Done(message)) => (Phase::Done, message.to_string()),
                Ok(Ended::InDoubt) => (
                    Phase::InDoubt,
                    "The connection was lost during the switch.".into(),
                ),
                Err(MoveError::Cancelled) => (Phase::Cancelled, MoveError::Cancelled.to_string()),
                Err(error) => (Phase::Failed, error.to_string()),
            };
        });
        *state.running.lock().unwrap() = None;
        emit(&app);
        if result.is_ok() {
            // This process may no longer run its server, and the new
            // computer's data goes in place before anything opens it.
            tokio::time::sleep(Duration::from_secs(if cfg!(test) { 0 } else { 2 })).await;
            restart(&app);
        }
    });
}

fn emit<R: Runtime>(app: &AppHandle<R>) {
    if let Ok(view) = view(app) {
        let _ = app.emit("move-status", view);
    }
}

fn restart<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(test)]
    move_state(app)
        .restarts
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    app.restart();
}

/// The user's choice of which computer runs the server: after a switch that
/// neither computer could confirm, or to bring it back to this one.
#[tauri::command]
pub(crate) async fn move_resolve<R: Runtime>(
    app: AppHandle<R>,
    use_this_computer: bool,
) -> Result<MoveView, String> {
    ensure_idle(&app)?;
    let data_dir = app_data_dir(&app)?;
    let text = |error: std::io::Error| error.to_string();
    match (standing(&app, &data_dir), use_this_computer) {
        (Standing::Clear { .. }, _) => return Err("There is no move to finish.".into()),
        (Standing::SendInDoubt { .. } | Standing::MovedOut { .. }, true) => {
            ensure_not_running_elsewhere(journal::peer(&data_dir)).await?;
            journal::take_back(&data_dir).map_err(text)?;
            restart(&app);
        }
        (Standing::SendInDoubt { .. } | Standing::MovedOut { .. }, false) => {
            journal::confirm_out(&data_dir).map_err(text)?;
        }
        (Standing::ReceiveInDoubt { .. }, true) => {
            ensure_not_running_elsewhere(journal::peer(&data_dir)).await?;
            journal::commit_in(&data_dir).map_err(text)?;
            restart(&app);
        }
        (Standing::InstallPending { .. }, true) => restart(&app),
        (Standing::ReceiveInDoubt { .. } | Standing::InstallPending { .. }, false) => {
            journal::discard_in(&data_dir).map_err(text)?;
            restart(&app);
        }
        (Standing::RunningElsewhere { .. }, use_this) => {
            if use_this {
                let twin = journal::twin(&data_dir).map(|twin| twin.peer);
                ensure_not_running_elsewhere(twin).await?;
                journal::claim(&data_dir).map_err(text)?;
            } else {
                journal::leave_to_twin(&data_dir).map_err(text)?;
            }
            *move_state(&app).elsewhere.lock().unwrap() = None;
            // Unless it never started, in which case it simply can now.
            if use_this && app.state::<AppState>().core.get().is_some() {
                restart(&app);
            }
        }
    }
    view(&app)
}

/// Two computers must never run the same server.
async fn ensure_not_running_elsewhere(peer: Option<Peer>) -> Result<(), String> {
    match peer {
        Some(peer) if is_running(&peer).await => Err(format!(
            "{} is running this server right now. Quit SWARM on that computer first.",
            peer.name
        )),
        _ => Ok(()),
    }
}

async fn is_running(peer: &Peer) -> bool {
    let address = SocketAddr::new(peer.address, peer.info_port);
    discovery::server_is_running(address, &peer.fingerprint, LOOK).await
}

/// Put back the setup this computer had before it took over.
#[tauri::command]
pub(crate) async fn move_undo<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    ensure_idle(&app)?;
    journal::schedule_undo(&app_data_dir(&app)?)?;
    restart(&app);
    Ok(())
}

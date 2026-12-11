//! Issue #596: moving the server to another computer.
//!
//! Two isolated apps in one process — each with its own data directory,
//! account sign-in and (where it has media folders) real `ServerCore` — go
//! through a move with the real commands, over a real connection, against a
//! local stand-in for the SWARM service. What a command would normally do by
//! restarting the app is done here by [`Machine::restart`]. The transfer
//! itself, its failure cases and its encryption are covered in
//! `swarm_server::server_move`'s own tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use swarm_server::server_move::journal;
use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
use tauri::{AppHandle, Manager};

use crate::gui_account::AccountState;
use crate::gui_move::*;
use crate::{
    account_sign_out, backup_restore, backup_retire, get_account_status, rescan, AppState,
    SoftwareUpdates,
};

/// Answers the desktop-auth endpoints a move needs. A token such as
/// `ann-1` belongs to the account `ann`.
async fn account_service() -> String {
    fn account(headers: &HeaderMap) -> Option<String> {
        let token = headers
            .get("authorization")?
            .to_str()
            .ok()?
            .strip_prefix("Bearer ")?;
        Some(token.split('-').next()?.to_string())
    }
    fn signed_out() -> (StatusCode, Json<Value>) {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"code": "unauthorized", "message": "signed out"})),
        )
    }
    let sides = Arc::new(Mutex::new(HashMap::<(String, String), String>::new()));
    let router = Router::new()
        .route(
            "/api/v1/desktop-auth/whoami",
            get(|headers: HeaderMap| async move {
                match account(&headers) {
                    Some(account) => (
                        StatusCode::OK,
                        Json(json!({"email": format!("{account}@example.com"), "is_admin": false})),
                    ),
                    None => signed_out(),
                }
            }),
        )
        .route(
            "/api/v1/desktop-auth/move-proof",
            post(
                move |headers: HeaderMap, Json(body): Json<Value>| async move {
                    let Some(account) = account(&headers) else {
                        return signed_out();
                    };
                    let session = body["session"].as_str().unwrap().to_string();
                    let role = body["role"].as_str().unwrap().to_string();
                    let other = if role == "source" {
                        "destination"
                    } else {
                        "source"
                    };
                    let mut sides = sides.lock().unwrap();
                    sides.insert((session.clone(), role), account.clone());
                    let status = match sides.get(&(session, other.into())) {
                        None => "waiting",
                        Some(found) if *found == account => "matched",
                        Some(_) => "mismatched",
                    };
                    (StatusCode::OK, Json(json!({ "status": status })))
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

/// One computer with SWARM on it.
struct Machine {
    app: tauri::App<MockRuntime>,
    /// Holds the data directory and what a move keeps next to it.
    home: tempfile::TempDir,
    service: String,
}

impl Machine {
    /// Signed in with `token`, or not at all when it is empty.
    async fn start(service: &str, token: &str) -> Self {
        // Keep the operating system's keychain out of it.
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("app.swarm.server");
        std::fs::create_dir(&data).unwrap();
        if !token.is_empty() {
            swarm_stun_client::TokenStore::file_only(data.join("account-token"))
                .save(token)
                .unwrap();
        }
        Self::launch(home, service.into()).await
    }

    /// With one media folder and a running server.
    async fn server(service: &str, token: &str, media: &Path) -> Self {
        let machine = Self::start(service, token).await;
        let settings = json!({
            "media_roots": [{"label": "Movies", "path": media, "asset_type": "movies"}],
            "tmdb_api_key": "tmdb-key-fixture",
        });
        std::fs::write(machine.data().join("settings.json"), settings.to_string()).unwrap();
        machine.core().await.unwrap();
        machine
    }

    async fn launch(home: tempfile::TempDir, service: String) -> Self {
        let data = home.path().join("app.swarm.server");
        let any: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let app = mock_builder()
            .manage(SoftwareUpdates::default())
            .manage(AppState {
                core: tokio::sync::OnceCell::new(),
                library_maintenance_cancel: tokio::sync::Mutex::new(None),
                _sleep_inhibitor: None,
                test_data_dir: Some(data.clone()),
                test_bind_override: Some((any, any, any)),
                last_scrape_issues: tokio::sync::Mutex::new(Vec::new()),
                scrape_assist_suggestions: tokio::sync::Mutex::new(HashMap::new()),
                reorg_plans: tokio::sync::Mutex::new(HashMap::new()),
                next_reorg_plan_id: std::sync::atomic::AtomicU64::new(1),
            })
            .manage(Arc::new(AccountState::new(data, service.clone())))
            .build(mock_context(noop_assets()))
            .unwrap();
        let machine = Self { app, home, service };
        get_account_status(machine.handle(), Some(true))
            .await
            .unwrap();
        machine
    }

    /// What the app does after a move: quit, and start on the same data.
    async fn restart(self) -> (Self, Option<journal::StartupNotice>) {
        let Self { app, home, service } = self;
        drop(app);
        let notice = journal::finish_at_startup(&home.path().join("app.swarm.server"));
        (Self::launch(home, service).await, notice)
    }

    fn handle(&self) -> AppHandle<MockRuntime> {
        self.app.handle().clone()
    }

    fn data(&self) -> PathBuf {
        self.home.path().join("app.swarm.server")
    }

    async fn core(&self) -> Result<Arc<swarm_server::ServerCore>, String> {
        let app = self.handle();
        let core = app.state::<AppState>().core(&app).await?;
        core.wait_for_scan()
            .await
            .map_err(|error| error.to_string())?;
        Ok(core)
    }

    async fn view(&self) -> Value {
        serde_json::to_value(move_status(self.handle()).await.unwrap()).unwrap()
    }

    async fn until_phase(&self, phase: &str) -> Value {
        for _ in 0..600 {
            let view = self.view().await;
            if view["status"]["phase"] == phase
                && (phase != "waiting" || view["status"]["code"].is_string())
            {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "never reached {phase}: {}",
            self.view().await["status"]["message"]
        );
    }

    async fn until_idle(&self) {
        for _ in 0..100 {
            if !is_active(&self.handle()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the move never ended");
    }

    fn restarts(&self) -> usize {
        move_state(&self.handle()).restarts.load(Ordering::SeqCst)
    }

    async fn until_restart(&self) {
        for _ in 0..600 {
            if self.restarts() > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never restarted");
    }

    /// Show a code. Returns the address and the code to type.
    async fn receive(&self) -> (String, String) {
        move_receive_start(self.handle()).await.unwrap();
        let status = &self.until_phase("waiting").await["status"];
        let text = |value: &Value| value.as_str().unwrap().to_string();
        (text(&status["addresses"][0]), text(&status["code"]))
    }

    async fn send(&self, (address, code): (String, String)) -> Result<(), String> {
        let app = self.handle();
        move_send_start(app.clone(), app.state(), address, code).await
    }

    fn write(&self, path: &str, content: Value) {
        let path = self.home.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content.to_string()).unwrap();
    }
}

fn media_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("Film.mp4"), "a film").unwrap();
    folder
}

fn folders(path: &Path) -> HashMap<String, String> {
    HashMap::from([("Movies".into(), path.to_string_lossy().into_owned())])
}

fn assert_error(result: Result<impl Sized, String>, part: &str) {
    match result {
        Ok(_) => panic!("expected an error about {part:?}"),
        Err(error) => assert!(error.contains(part), "{error:?} should mention {part:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_moves_to_a_fresh_computer_and_back() {
    let service = account_service().await;
    let (old_media, new_media) = (media_folder(), media_folder());
    let old = Machine::server(&service, "ann-1", old_media.path()).await;
    let new = Machine::start(&service, "ann-2").await;
    assert_error(new.core().await, "not_configured");
    let old_core = old.core().await.unwrap();
    let fingerprint = old_core.identity.fingerprint.clone();
    let film = old_core.library.list().await.unwrap()[0].entry_key.clone();

    old.send(new.receive().await).await.unwrap();
    let shares = new.until_phase("shares").await;
    assert_eq!(shares["status"]["roots"][0]["label"], "Movies");
    assert!(shares["status"]["code"].is_null(), "a used code is gone");
    assert!(shares["active"].as_bool().unwrap());
    assert_eq!(
        old.until_phase("shares").await["status"]["code"],
        Value::Null
    );

    // Neither computer lets anything else get in the way.
    for machine in [&old, &new] {
        let app = machine.handle();
        assert_error(
            backup_restore(
                app.clone(),
                app.state(),
                "x".into(),
                "x".into(),
                HashMap::new(),
                HashMap::new(),
            )
            .await,
            "being moved",
        );
        assert_error(backup_retire(app.clone(), app.state()).await, "being moved");
        assert_error(move_resolve(app.clone(), true).await, "being moved");
        assert_error(move_undo(app).await, "being moved");
        let another = machine.send(("127.0.0.1".into(), "12345678".into())).await;
        assert!(another.is_err(), "a second move must not start");
    }
    assert!(
        old_core.is_serving(),
        "the old computer serves until the switch"
    );

    // A folder that cannot be read blocks the switch…
    let nowhere = folders(&new.home.path().join("nowhere"));
    let checked = move_check_folders(new.handle(), nowhere.clone())
        .await
        .unwrap();
    assert!(!checked[0].available);
    assert_error(
        move_receive_switch(new.handle(), nowhere.clone(), false).await,
        "cannot read: Movies",
    );
    assert_eq!(new.view().await["status"]["phase"], "shares");
    // …and a good one does not.
    let found = folders(new_media.path());
    assert!(
        move_check_folders(new.handle(), found.clone())
            .await
            .unwrap()[0]
            .available
    );
    move_receive_switch(new.handle(), found, false)
        .await
        .unwrap();
    old.until_restart().await;
    new.until_restart().await;
    assert_eq!(old.view().await["status"]["phase"], "done");
    assert_eq!(new.view().await["status"]["phase"], "done");
    assert!(!old_core.is_serving());

    // Both restart; only the new computer is the server.
    let (old, notice) = old.restart().await;
    assert_eq!(notice, None);
    assert_error(old.core().await, "moved");
    assert_eq!(old.view().await["standing"]["state"], "moved_out");
    assert!(
        old.data().join("library.sqlite").exists(),
        "the old computer keeps its data"
    );

    let (new, notice) = new.restart().await;
    assert!(notice.unwrap().success);
    let new_core = new.core().await.unwrap();
    assert!(new_core.is_serving());
    assert_eq!(new_core.identity.fingerprint, fingerprint);
    rescan(new.handle(), new.app.state()).await.unwrap();
    let library = new_core.library.list().await.unwrap();
    assert_eq!(library.len(), 1);
    assert_eq!(library[0].entry_key, film, "the same film, not a new one");
    let read =
        |machine: &Machine, name: &str| std::fs::read_to_string(machine.data().join(name)).unwrap();
    assert!(read(&new, "settings.json").contains("tmdb-key-fixture"));
    assert_eq!(
        read(&new, "account-token").trim(),
        "ann-2",
        "its own sign-in"
    );
    let standing = new.view().await["standing"].clone();
    assert_eq!(standing["state"], "clear");
    assert!(
        standing["moved_in"]["previous"].is_null(),
        "there was no server to keep"
    );

    // Every real server answers on the same port; these two could not.
    let port = new_core.listen_addr.port();
    let mut record: Value = serde_json::from_str(&read(&old, "move-out.json")).unwrap();
    record["peer"]["info_port"] = port.into();
    old.write("app.swarm.server/move-out.json", record);
    // The old computer cannot take it back while the new one runs it…
    assert_error(
        move_resolve(old.handle(), true).await,
        "is running this server",
    );
    assert_error(old.core().await, "moved");
    // …unless the new one is off.
    new_core.hold_serving();
    move_resolve(old.handle(), true).await.unwrap();
    assert_eq!(old.restarts(), 1);
    let (old, _) = old.restart().await;
    let old_core = old.core().await.unwrap();
    assert_eq!(old_core.identity.fingerprint, fingerprint);

    // The new computer was off and could not be told, so it looks before it
    // starts the server it still has a copy of.
    let aim = |machine: &Machine, core: &swarm_server::ServerCore| {
        let mut record: Value = serde_json::from_str(&read(machine, "move-peer.json")).unwrap();
        record["info_port"] = core.listen_addr.port().into();
        machine.write("app.swarm.server/move-peer.json", record);
    };
    aim(&new, &old_core);
    let (new, _) = new.restart().await;
    assert_error(new.core().await, "server_moved");
    assert_eq!(new.view().await["standing"]["state"], "running_elsewhere");
    assert_error(
        move_resolve(new.handle(), true).await,
        "is running this server",
    );
    // Only the user starts it here, even once the other one is off.
    old_core.hold_serving();
    assert_error(new.core().await, "server_moved");
    move_resolve(new.handle(), true).await.unwrap();
    let new_core = new.core().await.unwrap();
    assert!(new_core.is_serving());
    assert_eq!(new.view().await["standing"]["state"], "clear");

    // The old computer was asleep all the while and wakes up still running
    // it. Only that one stops, whoever notices first.
    aim(&old, &new_core);
    old_core.release_serving();
    assert!(old_core.is_serving() && new_core.is_serving());
    assert!(!give_way(&new.handle(), &new.data()).await);
    assert!(give_way(&old.handle(), &old.data()).await);
    assert!(new_core.is_serving() && !old_core.is_serving());
    assert_eq!(old.view().await["standing"]["state"], "running_elsewhere");
    assert_error(
        old.send(("127.0.0.1".into(), "12345678".into())).await,
        "server_moved",
    );
    // A move to it that fails does not start it by accident.
    old.receive().await;
    move_cancel(old.handle()).await.unwrap();
    old.until_idle().await;
    old_core.resume_serving();
    assert!(!old_core.is_serving());

    // Looking before it starts finds the same, and it is left where it is.
    let (old, _) = old.restart().await;
    assert_error(old.core().await, "server_moved");
    move_resolve(old.handle(), false).await.unwrap();
    assert_eq!(old.view().await["standing"]["state"], "moved_out");
    new_core.hold_serving();
    assert_error(old.core().await, "server_moved");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_needs_a_sign_in_a_server_and_a_good_code() {
    let service = account_service().await;
    let media = media_folder();
    let good = || ("127.0.0.1:9".to_string(), "1234 5678".to_string());

    let stranger = Machine::start(&service, "").await;
    assert_error(move_receive_start(stranger.handle()).await, "Sign in");
    assert_error(stranger.send(good()).await, "Sign in");

    let empty = Machine::start(&service, "ann-2").await;
    assert_error(empty.send(good()).await, "no media server");
    let app = empty.handle();
    assert_error(
        move_receive_switch(app.clone(), HashMap::new(), true).await,
        "not finished",
    );
    assert_error(
        move_connect_share(app.clone(), "Movies".into()).await,
        "not part of the move",
    );
    assert_error(move_resolve(app.clone(), true).await, "no move to finish");
    assert_error(move_undo(app).await, "no longer there");

    let old = Machine::server(&service, "ann-1", media.path()).await;
    assert_error(
        old.send(("203.0.113.5".into(), "12345678".into())).await,
        "same home network",
    );
    assert_error(
        old.send(("my-computer".into(), "12345678".into())).await,
        "Enter the address",
    );
    assert_error(
        old.send(("127.0.0.1".into(), "1234".into())).await,
        "8-digit code",
    );
    assert!(!is_active(&old.handle()));

    // A wrong code fails the sender and leaves the receiver waiting.
    let (address, code) = empty.receive().await;
    let wrong = format!(
        "{:08}",
        (code.replace(' ', "").parse::<u32>().unwrap() + 1) % 100_000_000
    );
    old.send((address.clone(), wrong)).await.unwrap();
    let failed = old.until_phase("failed").await;
    assert!(failed["status"]["message"]
        .as_str()
        .unwrap()
        .contains("not right"));
    assert_eq!(empty.view().await["status"]["phase"], "waiting");
    assert!(old.core().await.unwrap().is_serving());
    old.until_idle().await;
    let view = serde_json::to_value(move_dismiss(old.handle()).await.unwrap()).unwrap();
    assert_eq!(view["status"]["phase"], "idle");

    // So does somebody else's account, for good.
    let other = Machine::server(&service, "bob-1", media.path()).await;
    other.send((address, code)).await.unwrap();
    for machine in [&other, &empty] {
        let failed = machine.until_phase("failed").await;
        assert!(failed["status"]["message"]
            .as_str()
            .unwrap()
            .contains("different SWARM accounts"));
    }
    assert!(other.core().await.unwrap().is_serving());
    assert_error(empty.core().await, "not_configured");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_listens_only_while_its_receive_screen_is_open() {
    let service = account_service().await;
    let new = Machine::start(&service, "ann-2").await;
    for hide in [false, true] {
        let (address, _) = new.receive().await;
        assert!(tokio::net::TcpStream::connect(&address).await.is_ok());
        assert_error(move_receive_start(new.handle()).await, "already under way");
        // Nothing to put away while it runs.
        let view = serde_json::to_value(move_dismiss(new.handle()).await.unwrap()).unwrap();
        assert_eq!(view["status"]["phase"], "waiting");
        if hide {
            receive_screen_left(&new.handle());
        } else {
            move_cancel(new.handle()).await.unwrap();
        }
        let view = new.until_phase("cancelled").await;
        assert!(view["status"]["code"].is_null());
        new.until_idle().await;
        assert!(
            tokio::net::TcpStream::connect(&address).await.is_err(),
            "still listening"
        );
        assert_eq!(new.view().await["standing"]["state"], "clear");
    }
    assert_eq!(new.restarts(), 0);

    // Signing out replaces the screen too.
    let (address, _) = new.receive().await;
    account_sign_out(new.handle()).await.unwrap();
    new.until_phase("cancelled").await;
    new.until_idle().await;
    assert!(tokio::net::TcpStream::connect(&address).await.is_err());
    let new = Machine::start(&service, "ann-2").await;

    // A running copy is not cancelled by closing the window.
    let media = media_folder();
    let old = Machine::server(&service, "ann-1", media.path()).await;
    old.send(new.receive().await).await.unwrap();
    new.until_phase("shares").await;
    receive_screen_left(&new.handle());
    receive_screen_left(&old.handle());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(new.view().await["status"]["phase"], "shares");

    // Cancelling on either computer stops both, and nothing has changed.
    move_cancel(old.handle()).await.unwrap();
    old.until_phase("cancelled").await;
    let failed = new.until_phase("failed").await;
    assert!(failed["status"]["message"]
        .as_str()
        .unwrap()
        .contains("cancelled on the other computer"));
    assert!(old.core().await.unwrap().is_serving());
    assert_eq!(
        std::fs::read_dir(new.home.path()).unwrap().count(),
        1,
        "nothing left behind"
    );
    assert_eq!(new.restarts() + old.restarts(), 0);
}

/// A move that stops hands the server back, but not to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn signing_out_during_a_move_outlasts_it() {
    let service = account_service().await;
    let media = media_folder();
    let old = Machine::server(&service, "ann-1", media.path()).await;
    let new = Machine::start(&service, "ann-2").await;
    let core = old.core().await.unwrap();
    // Otherwise it would be downloaded.
    old.write(
        "app.swarm.server/models/whisper/ggml-base.en.bin",
        json!("model"),
    );
    core.set_local_transcription_enabled(true);

    // While it is copied…
    old.send(new.receive().await).await.unwrap();
    new.until_phase("shares").await;
    account_sign_out(old.handle()).await.unwrap();
    move_cancel(old.handle()).await.unwrap();
    old.until_phase("cancelled").await;
    old.until_idle().await;
    assert!(!core.is_serving());
    assert!(!core.transcription_status().await.unwrap().enabled);

    // …and while it is switched over.
    let old = Machine::server(&service, "ann-1", media.path()).await;
    let core = old.core().await.unwrap();
    core.hold_serving();
    account_sign_out(old.handle()).await.unwrap();
    core.release_serving();
    assert!(!core.is_serving());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undecided_switch_keeps_the_server_off_until_the_user_chooses() {
    let service = account_service().await;
    let media = media_folder();
    let twin = Machine::server(&service, "ann-9", media.path()).await;
    let twin_core = twin.core().await.unwrap();
    let peer = json!({
        "name": "Other computer", "address": "127.0.0.1",
        "info_port": twin_core.listen_addr.port(),
        "fingerprint": twin_core.identity.fingerprint,
    });
    const OUT: &str = "app.swarm.server/move-out.json";
    const IN: &str = "app.swarm.server.move-in/state.json";

    for (file, state) in [(OUT, "send_in_doubt"), (IN, "receive_in_doubt")] {
        // Before its server has ever started: what a restart finds.
        let machine = Machine::start(&service, "ann-1").await;
        let settings = json!({"media_roots": [{"label": "Movies", "path": media.path()}]});
        machine.write("app.swarm.server/settings.json", settings.clone());
        let install = machine.home.path().join("app.swarm.server.move-in/ready");
        let record = |phase: &str| {
            let aside = machine.home.path().join("app.swarm.server.pre-restore-1");
            json!({"phase": phase, "peer": &peer, "at_ms": 1, "install": install, "aside": aside})
        };
        machine.write(
            file,
            record(if file == OUT {
                "handing_over"
            } else {
                "prepared"
            }),
        );
        assert_eq!(machine.view().await["standing"]["state"], state);
        assert_error(machine.core().await, "moved");
        assert_error(
            move_receive_start(machine.handle()).await,
            "Finish the earlier move",
        );

        // Not here while the other computer is running it…
        twin_core.release_serving();
        assert_error(
            move_resolve(machine.handle(), true).await,
            "Other computer is running this server",
        );
        assert_error(machine.core().await, "moved");
        assert_eq!(machine.restarts(), 0);

        // …but it can be left to the other computer,
        move_resolve(machine.handle(), false).await.unwrap();
        if file == OUT {
            assert_eq!(machine.view().await["standing"]["state"], "moved_out");
            assert_error(machine.core().await, "moved");
        } else {
            assert_eq!(machine.restarts(), 1);
            assert_eq!(machine.view().await["standing"]["state"], "clear");
            assert!(
                !install.parent().unwrap().exists(),
                "what was copied is gone"
            );
            machine.write(file, record("prepared"));
        }

        // or run here once the other one is off.
        twin_core.hold_serving();
        let before = machine.restarts();
        move_resolve(machine.handle(), true).await.unwrap();
        assert_eq!(machine.restarts(), before + 1);
        if file == OUT {
            assert!(machine.core().await.unwrap().is_serving());
        } else {
            assert_eq!(machine.view().await["standing"]["state"], "install_pending");
            assert_error(machine.core().await, "moved");
            // The copied files are there to be installed at the restart.
            machine.write("app.swarm.server.move-in/ready/settings.json", settings);
            let (machine, notice) = machine.restart().await;
            assert!(notice.unwrap().success);
            assert!(machine.core().await.unwrap().is_serving());
            assert!(machine
                .home
                .path()
                .join("app.swarm.server.pre-restore-1")
                .is_dir());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setup_before_a_move_can_be_put_back() {
    let service = account_service().await;
    let machine = Machine::start(&service, "ann-1").await;
    let previous = machine.home.path().join("app.swarm.server.pre-restore-1");
    machine.write(
        "app.swarm.server/settings.json",
        json!({"tmdb_api_key": "moved in"}),
    );
    machine.write(
        "app.swarm.server.pre-restore-1/settings.json",
        json!({"tmdb_api_key": "before"}),
    );
    machine.write(
        "app.swarm.server/moved-in.json",
        json!({"from": "Old computer", "at_ms": 1, "previous": previous}),
    );
    assert_eq!(
        machine.view().await["standing"]["moved_in"]["from"],
        "Old computer"
    );

    move_undo(machine.handle()).await.unwrap();
    assert_eq!(machine.restarts(), 1);
    let (machine, notice) = machine.restart().await;
    assert!(notice.unwrap().message.contains("previous setup is back"));
    let settings = std::fs::read_to_string(machine.data().join("settings.json")).unwrap();
    assert!(settings.contains("before"));
    let token = std::fs::read_to_string(machine.data().join("account-token")).unwrap();
    assert_eq!(token.trim(), "ann-1", "still signed in");
    assert!(machine.view().await["standing"]["moved_in"].is_null());
}

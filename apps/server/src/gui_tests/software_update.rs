//! Exercise the update commands with a mock runtime and a local media root.
//! A failing installer lets us check admission and recovery without launching
//! a real package or replacing the running application.

use super::harness::{test_app, test_app_with_media_root};
use crate::{
    get_update_notice, install_and_restart, list_entries, rescan, set_auto_update, AppState,
    SoftwareUpdates, UpdateNotice, UpdateSummary,
};
use swarm_core::peer::PeerRequest;
use tauri::Manager;
use tauri_plugin_updater::Error;

#[tokio::test]
async fn switching_to_automatic_clears_the_install_prompt() {
    let test_app = test_app();
    let app = test_app.handle();
    let updates = app.state::<SoftwareUpdates>();
    let summary = UpdateSummary {
        current_version: "1.0.0".into(),
        version: "1.0.1".into(),
        notes: String::new(),
        pub_date: String::new(),
        prerelease: false,
        install_on_quit: false,
    };
    updates.set_notice(&app, Some(UpdateNotice::Available(summary)));
    assert!(matches!(get_update_notice(app.state()), Some(UpdateNotice::Available(_))));
    set_auto_update(app.clone(), "auto".into()).await.unwrap();
    assert!(get_update_notice(app.state()).is_none());
}

#[tokio::test]
async fn automatic_install_rechecks_the_setting_even_without_a_running_core() {
    let test_app = test_app();
    let app = test_app.handle();
    set_auto_update(app.clone(), "auto".into()).await.unwrap();
    set_auto_update(app.clone(), "notify".into()).await.unwrap();
    install_and_restart(&app, true, || panic!("automatic updates were disabled"))
        .await
        .unwrap();
    assert!(install_and_restart(&app, false, || Err(Error::UnsupportedOs)).await.is_err());
}

#[tokio::test]
async fn an_active_transfer_allows_installation_and_survives_installer_failure() {
    let (test_app, root_dir) = test_app_with_media_root().await;
    let app = test_app.handle();
    std::fs::write(root_dir.path().join("Movie.mp4"), b"fake video bytes").unwrap();
    rescan(app.clone(), app.state()).await.unwrap();
    let entries = list_entries(app.clone(), app.state()).await.unwrap();
    let core = app.state::<AppState>().core(&app).await.unwrap();
    let request = PeerRequest {
        path: format!("/media/{}", entries[0].entry_key),
        range: None,
        if_none_match: None,
        playback: None,
        error_report: None,
        like: None,
    };
    let transfer = core.media_service().resolve(&request).await;
    assert_eq!(transfer.header.status, 200);
    set_auto_update(app.clone(), "auto".into()).await.unwrap();
    for automatic in [true, false] {
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            install_and_restart(&app, automatic, || Err(Error::UnsupportedOs)),
        ).await.expect("the installer must run during playback");
        assert_eq!(result.unwrap_err(), Error::UnsupportedOs.to_string());
        assert_eq!(core.media_service().resolve(&request).await.header.status, 200);
    }
    drop(transfer);
}

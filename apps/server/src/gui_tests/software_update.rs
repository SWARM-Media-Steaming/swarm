//! Scenario category: issue #309's "Automatically" update mode waits for
//! `active_playback_sessions` to hit zero before installing. This covers the
//! helper that reads that count — reusing the exact figure the Metrics tab
//! already shows rather than a separate "busy" concept — for both the
//! not-yet-configured and real-but-idle `ServerCore` cases. The GitHub
//! Releases API calls behind `check_for_update`/`install_update` are
//! deliberately not exercised here: they need a live network call against
//! real, signed releases this suite has no way to produce, so that coverage
//! lives in `gui.rs`'s pure `update_candidates`/`release_is_newer` unit
//! tests instead.

use super::harness::{test_app, test_app_with_media_root};
use crate::{
    active_playback_sessions, get_update_notice, set_auto_update, SoftwareUpdates, UpdateNotice,
    UpdateSummary,
};
use tauri::Manager;

#[tokio::test]
async fn switching_to_automatic_clears_only_the_install_prompt() {
    let test_app = test_app();
    let app = test_app.handle();
    let updates = app.state::<SoftwareUpdates>();
    let summary = UpdateSummary {
        current_version: "1.0.0".into(),
        version: "1.0.1".into(),
        notes: String::new(),
        pub_date: String::new(),
        prerelease: false,
        install_on_quit: cfg!(windows),
    };
    updates.set_notice(&app, Some(UpdateNotice::Available(summary.clone())));
    assert!(matches!(get_update_notice(app.state()), Some(UpdateNotice::Available(_))));
    set_auto_update(app.clone(), "auto".into()).await.unwrap();
    assert!(get_update_notice(app.state()).is_none());

    updates.set_notice(&app, Some(UpdateNotice::Staged(summary)));
    set_auto_update(app.clone(), "notify".into()).await.unwrap();
    set_auto_update(app.clone(), "auto".into()).await.unwrap();
    assert!(matches!(get_update_notice(app.state()), Some(UpdateNotice::Staged(_))));
}

#[tokio::test]
async fn zero_when_no_core_has_started() {
    let test_app = test_app();
    let app = test_app.handle();
    assert_eq!(active_playback_sessions(&app), 0);
}

#[tokio::test]
async fn zero_for_a_real_idle_core() {
    let (test_app, _root_dir) = test_app_with_media_root().await;
    let app = test_app.handle();
    assert_eq!(active_playback_sessions(&app), 0);
}

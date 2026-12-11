//! My Devices: the commands behind the list of TVs approved for this server.
//! Real approvals and removals are covered against a real SWARM service in
//! `tests/stun_roster_sync.rs`; this covers the command wiring itself.

use super::harness::test_app_with_media_root;
use crate::{list_my_devices, remove_my_device};
use tauri::Manager;

#[tokio::test]
async fn my_devices_starts_empty_on_a_fresh_core() {
    let (test_app, _root_dir) = test_app_with_media_root().await;
    let app = test_app.handle();

    let listed = list_my_devices(app.clone(), app.state())
        .await
        .expect("list_my_devices should succeed without any SWARM link");
    assert!(listed.devices.is_empty());
    assert!(listed.service_reachable, "nothing needs the service yet");
}

#[tokio::test]
async fn removing_a_device_that_is_already_gone_is_harmless() {
    let (test_app, _root_dir) = test_app_with_media_root().await;
    let app = test_app.handle();

    for id in ["ab".repeat(32), "http:already-gone".to_string()] {
        remove_my_device(app.clone(), app.state(), id)
            .await
            .expect("removing an unknown device must succeed");
    }
}

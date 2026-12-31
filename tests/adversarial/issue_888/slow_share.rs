//! Issue #888: "A share that stops responding completely still produces one
//! notification for the whole share." Compiled into a copy of the server's
//! binary crate by run.sh, because the behaviour is private to it.

use super::settings::{self, MediaRootHealth, MediaRootSetting, RootAssetType};
use super::{share_group_key, SlowShares};
use std::time::{Duration, Instant};

#[test]
fn adv888_a_dead_share_warns_while_an_earlier_confirmation_read_is_still_stuck() {
    let roots = ["movies", "shows"].map(|label| MediaRootSetting {
        label: label.to_string(),
        path: format!("/Volumes/adv888/{label}"),
        reconnect_url: Some("smb://nas/adv888".to_string()),
        asset_type: RootAssetType::default(),
    });
    // A confirmation read left over from an earlier stall that never returned.
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let _earlier = settings::start_confirmation(
        &share_group_key(&roots[0]),
        roots[0].path.clone().into(),
        move |_| {
            let _ = blocked.recv();
            Ok(())
        },
    )
    .unwrap()
    .expect("no other read holds this share");

    // Now every folder stops responding, for fifteen minutes.
    let mut shares = SlowShares::default();
    let start = Instant::now();
    let mut warnings = Default::default();
    for seconds in (0..=900).step_by(10) {
        let mut health = [0, 1].map(|i| MediaRootHealth {
            label: roots[i].label.clone(),
            path: roots[i].path.clone(),
            available: false,
            slow: true,
            error: Some("read pending".into()),
            permission_denied: false,
            network_protocol: Some("SMB".into()),
        });
        warnings = shares.observe(
            &roots,
            &mut health,
            start + Duration::from_secs(seconds),
            |share, root| {
                settings::start_confirmation(share, root.path.clone().into(), |_| loop {
                    std::thread::park();
                })
            },
        );
    }
    assert_eq!(
        warnings.len(),
        1,
        "a share that stopped responding produced no notification"
    );
    drop(release);
}

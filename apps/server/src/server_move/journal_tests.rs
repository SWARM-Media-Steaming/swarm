use super::*;

fn peer() -> Peer {
    Peer {
        name: "Old Mac".into(),
        address: "192.168.1.5".parse().unwrap(),
        info_port: 8543,
        fingerprint: "ab".repeat(32),
    }
}

/// A computer with `current` installed and `moved` ready to replace it.
fn prepared() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("app.swarm.server");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("which"), "current").unwrap();
    std::fs::write(data.join("library.sqlite"), "").unwrap();
    std::fs::write(data.join(ACCOUNT_TOKEN), "mine").unwrap();
    create_private_dir(&in_dir(&data)).unwrap();
    std::fs::create_dir(ready_dir(&data)).unwrap();
    std::fs::write(ready_dir(&data).join("which"), "moved").unwrap();
    record_prepared(&data, peer()).unwrap();
    (tmp, data)
}

fn which(data: &Path) -> String {
    std::fs::read_to_string(data.join("which")).unwrap_or_default()
}

/// Dying between any two steps of the installation and starting again ends
/// in the same place.
#[test]
fn an_interrupted_installation_finishes_at_the_next_start() {
    for interrupted in [
        "never",
        "before anything",
        "set aside",
        "installed",
        "recreated",
    ] {
        let (_tmp, data) = prepared();
        commit_in(&data).unwrap();
        let state: MovingIn = read(&in_path(&data)).unwrap().unwrap();
        match interrupted {
            // Died after the current data was set aside.
            "set aside" => std::fs::rename(&data, &state.aside).unwrap(),
            // Died after both renames, before cleaning up.
            "installed" => install(&data, &state).unwrap(),
            // …and something made a new, empty data directory meanwhile.
            "recreated" => {
                std::fs::rename(&data, &state.aside).unwrap();
                std::fs::create_dir(&data).unwrap();
            }
            _ => {}
        }
        assert!(
            blocks_start(&data),
            "{interrupted}: nothing runs before it is finished"
        );
        let notice = finish_at_startup(&data).unwrap();
        assert!(notice.success, "{interrupted}: {}", notice.message);
        assert_eq!(which(&data), "moved", "{interrupted}");
        assert_eq!(
            which(&state.aside),
            "current",
            "{interrupted}: the previous setup is kept"
        );
        assert!(!blocks_start(&data) && !in_dir(&data).exists());
        assert_eq!(
            std::fs::read_to_string(data.join(ACCOUNT_TOKEN)).unwrap(),
            "mine",
            "{interrupted}"
        );
        assert_eq!(
            moved_in(&data).unwrap().previous.as_deref(),
            Some(&*state.aside),
            "{interrupted}"
        );
        // It can tell later whether the old computer is running it again.
        assert_eq!(
            twin(&data).map(|twin| twin.peer),
            Some(peer()),
            "{interrupted}"
        );
    }
}

#[test]
fn a_failed_installation_keeps_everything_and_stays_off() {
    let (_tmp, data) = prepared();
    commit_in(&data).unwrap();
    std::fs::remove_dir_all(ready_dir(&data)).unwrap();
    std::fs::remove_dir_all(&data).unwrap();
    let notice = finish_at_startup(&data).unwrap();
    assert!(!notice.success);
    assert!(blocks_start(&data));
    assert!(matches!(standing(&data), Standing::InstallPending { .. }));
}

#[test]
fn only_the_user_can_settle_an_undecided_move() {
    let (_tmp, data) = prepared();
    for _ in 0..2 {
        assert!(finish_at_startup(&data).is_none());
        assert!(blocks_start(&data));
        assert_eq!(
            standing(&data),
            Standing::ReceiveInDoubt {
                name: "Old Mac".into()
            }
        );
        assert_eq!(which(&data), "current");
    }
    discard_in(&data).unwrap();
    assert_eq!(standing(&data), Standing::Clear { moved_in: None });
    assert_eq!(which(&data), "current");
}

/// A record that cannot be read must not let a server start that may be
/// running elsewhere.
#[test]
fn an_unreadable_record_errs_on_the_side_of_staying_off() {
    let (_tmp, data) = prepared();
    std::fs::write(in_path(&data), "{ torn").unwrap();
    assert!(finish_at_startup(&data).is_none());
    assert!(blocks_start(&data));
    assert!(matches!(standing(&data), Standing::ReceiveInDoubt { .. }));
    discard_in(&data).unwrap();

    std::fs::write(out_path(&data), "").unwrap();
    assert!(blocks_start(&data));
    assert!(matches!(standing(&data), Standing::SendInDoubt { .. }));
    clear_out(&data).unwrap();
    clear_out(&data).unwrap();
    assert!(!blocks_start(&data));
}

#[test]
fn going_back_to_the_old_computer_needs_only_its_own_data() {
    let (_tmp, data) = prepared();
    discard_in(&data).unwrap();
    record_out(&data, OutPhase::HandingOver, peer()).unwrap();
    assert!(matches!(standing(&data), Standing::SendInDoubt { .. }));
    confirm_out(&data).unwrap();
    assert!(matches!(standing(&data), Standing::MovedOut { .. }));
    assert_eq!(super::peer(&data), Some(peer()));
    assert!(finish_at_startup(&data).is_none());
    assert!(blocks_start(&data), "still moved after a restart");
    take_back(&data).unwrap();
    assert!(!blocks_start(&data));
    assert_eq!(which(&data), "current");

    // The other computer still has a copy, and may be found running it.
    let found = twin(&data).unwrap();
    assert_eq!(found.peer, peer());
    assert!(found.claimed_at_ms > 0);
    leave_to_twin(&data).unwrap();
    assert!(matches!(standing(&data), Standing::MovedOut { .. }));
    assert_eq!(super::peer(&data), Some(peer()));
}

/// Where both computers run the server after all, the later choice stands.
#[test]
fn the_users_last_choice_of_computer_is_on_record() {
    let (_old_tmp, old) = prepared();
    let (_new_tmp, new) = prepared();
    assert_eq!((twin(&old), claimed_at_ms(&old)), (None, 0));
    claim(&old).unwrap();
    assert_eq!(twin(&old), None, "there is no other computer to outrank");

    // The old computer only ever knows that the other one may take over.
    expect_twin(&old, &peer()).unwrap();
    assert_eq!(claimed_at_ms(&old), 0);
    commit_in(&new).unwrap();
    finish_at_startup(&new).unwrap();
    assert!(claimed_at_ms(&new) > claimed_at_ms(&old));

    let later = || std::thread::sleep(std::time::Duration::from_millis(5));
    later();
    record_out(&old, OutPhase::Moved, peer()).unwrap();
    take_back(&old).unwrap();
    assert!(claimed_at_ms(&old) > claimed_at_ms(&new));
    later();
    claim(&new).unwrap();
    assert!(claimed_at_ms(&new) > claimed_at_ms(&old));

    // Another move does not forget an earlier choice before it succeeds.
    let before = claimed_at_ms(&new);
    expect_twin(&new, &peer()).unwrap();
    assert_eq!(claimed_at_ms(&new), before);
}

#[cfg(unix)]
#[test]
fn everything_on_the_way_in_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, data) = prepared();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&in_dir(&data)), 0o700);
    assert_eq!(mode(&in_path(&data)), 0o600);
    commit_in(&data).unwrap();
    finish_at_startup(&data).unwrap();
    assert_eq!(mode(&data.join(ACCOUNT_TOKEN)), 0o600);
}

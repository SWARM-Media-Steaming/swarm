use adversarial_security_issue_562_settings::settings;
use futures_util::poll;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{watch, Mutex};

struct AppState {
    startup: watch::Sender<bool>,
    credits_setting_update: Mutex<()>,
    worker: Worker,
}

impl AppState {
    async fn core(&self, _app: &Path) -> Result<&Worker, String> {
        self.startup
            .subscribe()
            .wait_for(|ready| *ready)
            .await
            .unwrap();
        Ok(&self.worker)
    }
}

struct Worker {
    credits_enabled: AtomicBool,
}

impl Worker {
    fn set_local_credits_detection_enabled(&self, enabled: bool) {
        self.credits_enabled.store(enabled, Ordering::SeqCst);
    }

    fn set_local_transcription_enabled(&self, _enabled: bool) {}

    async fn generate_subtitles_for_entry(&self, _entry_key: &str) -> Result<(), String> {
        Ok(())
    }
}

fn app_data_dir(app: &Path) -> Result<PathBuf, String> {
    Ok(app.to_owned())
}

async fn set_local_credits_detection_enabled(
    app: &Path,
    state: &AppState,
    enabled: bool,
) -> Result<(), String> {
    include!(concat!(
        env!("OUT_DIR"),
        "/set_local_credits_detection_enabled.rs"
    ))
}

async fn generate_subtitles_for_entry(
    app: &Path,
    state: &AppState,
    entry_key: String,
) -> Result<(), String> {
    include!(concat!(env!("OUT_DIR"), "/generate_subtitles_for_entry.rs"))
}

// Issue #562: "Preference persists across restart; default on fresh installs is enabled."
#[tokio::test]
async fn starting_subtitles_cannot_restore_a_saved_credits_opt_out() {
    let dir = tempfile::Builder::new()
        .prefix("ZzTempCreditsSettings")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let state = AppState {
        startup: watch::channel(false).0,
        credits_setting_update: Mutex::new(()),
        worker: Worker {
            credits_enabled: AtomicBool::new(true),
        },
    };
    let initial = settings::load(dir.path());
    assert!(initial.local_credits_detection_enabled);
    assert!(!initial.local_transcription_enabled);
    settings::save(dir.path(), &initial).unwrap();

    // An ordinary subtitle request is waiting for the same core that the
    // dashboard is starting. Let the credits command run first at startup.
    let subtitles = generate_subtitles_for_entry(dir.path(), &state, "fixture".to_owned());
    tokio::pin!(subtitles);
    assert!(poll!(&mut subtitles).is_pending());
    state.startup.send_replace(true);
    let pause = async {
        set_local_credits_detection_enabled(dir.path(), &state, false)
            .await
            .unwrap();
        assert!(!settings::load(dir.path()).local_credits_detection_enabled);
    };
    let ((), generated) = tokio::join!(biased; pause, subtitles);
    generated.unwrap();
    assert!(!state.worker.credits_enabled.load(Ordering::SeqCst));

    let restarted = settings::load(dir.path());
    assert!(restarted.local_transcription_enabled);
    assert!(
        !restarted.local_credits_detection_enabled,
        "both commands succeeded and the live worker is paused, but a fresh load enables credits"
    );
}

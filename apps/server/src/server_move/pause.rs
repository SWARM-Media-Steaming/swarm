//! Holds everything on the source that changes server state while it is
//! being copied. Playback carries on until the switch.

use super::Status;
use crate::ServerCore;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// Dropping this puts everything back the way it was.
pub(super) struct Pause {
    core: Arc<ServerCore>,
    scan: Option<OwnedMutexGuard<()>>,
    scraping: bool,
    transcription: bool,
    credits: bool,
    resume: bool,
}

impl Pause {
    pub async fn start(core: &Arc<ServerCore>, status: &Status) -> Self {
        let mut pause = Self {
            core: Arc::clone(core),
            scan: None,
            scraping: false,
            transcription: core.transcription.is_enabled(),
            credits: core.credits_detection.is_enabled(),
            resume: true,
        };
        core.transcription.set_enabled(false);
        core.credits_detection.set_enabled(false);
        let scan = Arc::clone(&core.scan_lock);
        pause.scan = Some(match scan.try_lock_owned() {
            Ok(guard) => guard,
            Err(_) => {
                status.update(|s| s.message = "Waiting for the library scan to finish.".into());
                Arc::clone(&core.scan_lock).lock_owned().await
            }
        });
        while core.scraping.swap(true, Ordering::AcqRel) {
            status.update(|s| {
                s.message = "Waiting for the artwork and details update to finish.".into()
            });
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        pause.scraping = true;
        pause
    }

    /// The switch: nothing is served from here until the pause is dropped.
    pub fn stop_serving(&self) {
        self.core.hold_serving();
    }

    /// Whether dropping this starts the server again. Turned off once the
    /// other computer may have taken over.
    pub fn set_resume(&mut self, resume: bool) {
        self.resume = resume;
    }
}

impl Drop for Pause {
    fn drop(&mut self) {
        if !self.resume {
            return;
        }
        if self.scraping {
            self.core.scraping.store(false, Ordering::Release);
        }
        self.core.release_serving();
        // Signed out meanwhile: these wait for the next sign-in too.
        if self.core.is_serving() {
            self.core.transcription.set_enabled(self.transcription);
            self.core.credits_detection.set_enabled(self.credits);
        }
    }
}

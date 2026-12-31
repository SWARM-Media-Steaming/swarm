//! Small pictures of a video at a given moment, shown above the timeline while
//! someone rewinds or fast-forwards (`GET /frame/{entry_key}/{secs}`).
//!
//! The server makes them so a TV does not have to: opening a second hardware
//! decoder next to the one that is playing overloads low-end TVs, and a
//! converted (HLS) stream cannot be opened for a picture at all.
//!
//! Each picture is the nearest earlier keyframe, which FFmpeg reaches by
//! seeking, so a request reads a little of the file and decodes one frame.

use crate::probe::media_command;
use bytes::Bytes;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OnceCell, Semaphore};

/// Pictures are this many seconds apart; anything between is rounded down.
pub const SCENE_FRAME_STEP_SECS: u64 = 5;
const WIDTH_PX: u32 = 320;
/// About 15 KB each, so the cache stays around 10 MB.
const CACHED_FRAMES: usize = 700;
/// Holding the button asks for several pictures at once. More than this many
/// FFmpeg processes would slow the conversion of the video being watched.
const CONCURRENT_FRAMES: usize = 3;
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

/// File fingerprint and position, so a replaced file never shows old pictures.
type FrameKey = (String, u64);
type FrameCell = Arc<OnceCell<Bytes>>;

#[derive(Default)]
struct Cache {
    frames: HashMap<FrameKey, FrameCell>,
    oldest_first: VecDeque<FrameKey>,
}

pub struct SceneFrames {
    cache: Mutex<Cache>,
    running: Semaphore,
}

impl Default for SceneFrames {
    fn default() -> Self {
        Self { cache: Mutex::default(), running: Semaphore::new(CONCURRENT_FRAMES) }
    }
}

impl SceneFrames {
    /// A JPEG of `media_path` at or just before `secs`, or `None` if FFmpeg
    /// could not make one. Requests for the same picture share one FFmpeg run,
    /// and a failure is not remembered.
    pub async fn get(&self, ffmpeg: &Path, media_path: &Path, fingerprint: &str, secs: u64) -> Option<Bytes> {
        let secs = secs - secs % SCENE_FRAME_STEP_SECS;
        let cell = self.cell((fingerprint.to_string(), secs));
        cell.get_or_try_init(|| async {
            let _running = self.running.acquire().await.map_err(|_| ())?;
            extract(ffmpeg, media_path, secs).await.ok_or(())
        })
        .await
        .ok()
        .cloned()
    }

    fn cell(&self, key: FrameKey) -> FrameCell {
        let mut cache = self.cache.lock().unwrap();
        if let Some(cell) = cache.frames.get(&key) {
            return Arc::clone(cell);
        }
        while cache.frames.len() >= CACHED_FRAMES {
            let Some(oldest) = cache.oldest_first.pop_front() else { break };
            cache.frames.remove(&oldest);
        }
        let cell = FrameCell::default();
        cache.frames.insert(key.clone(), Arc::clone(&cell));
        cache.oldest_first.push_back(key);
        cell
    }
}

async fn extract(ffmpeg: &Path, media_path: &Path, secs: u64) -> Option<Bytes> {
    let mut command = media_command(ffmpeg);
    command
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-threads", "1"])
        // Stop at the keyframe instead of decoding on to the exact moment.
        .args(["-noaccurate_seek", "-ss"])
        .arg(secs.to_string())
        .arg("-i")
        .arg(media_path)
        // `V` leaves out cover art stored as a video stream.
        .args(["-map", "0:V:0", "-frames:v", "1", "-vf"])
        .arg(format!("scale={WIDTH_PX}:-2,format=yuvj420p"))
        .args(["-c:v", "mjpeg", "-q:v", "5", "-f", "image2pipe", "pipe:1"])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(FRAME_TIMEOUT, command.output()).await.ok()?.ok()?;
    if output.status.success() && !output.stdout.is_empty() {
        return Some(Bytes::from(output.stdout));
    }
    tracing::debug!(
        secs,
        error = %String::from_utf8_lossy(&output.stderr).trim(),
        "could not make a scene picture"
    );
    None
}

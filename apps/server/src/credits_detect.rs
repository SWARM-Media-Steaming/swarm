//! Durable local end-credits detection.
//!
//! TheIntroDB has no credits marker for a large part of a typical library.
//! This worker looks at the last ten minutes of each episode with ffmpeg
//! (`blackdetect` and `silencedetect`) and, when `fpcalc` is installed, a
//! tail audio fingerprint compared with the rest of the season. The result
//! is a credits marker in the library database. TheIntroDB still wins when
//! it already published a credits start; the local marker only fills the gap.
//!
//! Jobs live in SQLite, so closing the window keeps the work and a restart
//! resumes it. Playback and library scans pause the worker. There is no
//! model to download and no sidecar file: the artifact is the marker row.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use swarm_core::peer::{SkipSegment, SkipSegmentKind};
use swarm_media::credits::{
    consensus_credits_start_ms, parse_blackdetect, parse_fpcalc_raw, parse_silencedetect,
    pick_credits_start, shared_credits_offset_from_end_ms, TailInterval,
};
use swarm_media::roots::SharedRootResolver;
use swarm_media::store::{CreditsDetectionJob, CreditsQueueStatus, Library};
use swarm_media::transcode::TranscodeManager;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::RwLock;

const MEDIA_ROOT_UNAVAILABLE_PREFIX: &str = "media root unavailable:";
const TAIL_WINDOW_MS: u64 = 10 * 60 * 1000;
const ANALYSIS_TIMEOUT: Duration = Duration::from_secs(180);
const STDERR_CAP: usize = 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct CreditsDetectionStatus {
    pub phase: String,
    pub message: String,
    pub queued: u64,
    pub analyzing: u64,
    pub completed: u64,
    pub failed: u64,
    pub compared: u64,
    pub agreed: u64,
    pub current_title: Option<String>,
}

#[derive(Debug, Clone)]
struct RuntimeStatus {
    phase: String,
    message: String,
    current_title: Option<String>,
}

impl Default for RuntimeStatus {
    fn default() -> Self {
        Self {
            phase: "idle".into(),
            message: "Local credits detection is waiting for episodes.".into(),
            current_title: None,
        }
    }
}

pub struct CreditsDetectionManager {
    library: Arc<Library>,
    roots: SharedRootResolver,
    transcodes: Arc<TranscodeManager>,
    scan_active: Arc<AtomicBool>,
    runtime: RwLock<RuntimeStatus>,
    data_dir: PathBuf,
    ffmpeg_path: PathBuf,
}

impl CreditsDetectionManager {
    pub async fn start(
        library: Arc<Library>,
        roots: SharedRootResolver,
        transcodes: Arc<TranscodeManager>,
        scan_active: Arc<AtomicBool>,
        data_dir: &Path,
        ffmpeg_path: PathBuf,
    ) -> Result<Arc<Self>, sqlx::Error> {
        library.recover_interrupted_credits_detection().await?;
        let manager = Arc::new(Self {
            library,
            roots,
            transcodes,
            scan_active,
            runtime: RwLock::new(RuntimeStatus::default()),
            data_dir: data_dir.to_path_buf(),
            ffmpeg_path,
        });
        let worker = Arc::clone(&manager);
        tokio::spawn(async move { worker.run().await });
        Ok(manager)
    }

    pub async fn status(&self) -> Result<CreditsDetectionStatus, sqlx::Error> {
        let queue = self.library.credits_queue_status().await?;
        let runtime = self.runtime.read().await.clone();
        Ok(CreditsDetectionStatus {
            phase: runtime.phase,
            message: with_accuracy(runtime.message, queue.compared, queue.agreed),
            queued: queue.queued,
            analyzing: queue.analyzing,
            completed: queue.completed,
            failed: queue.failed,
            compared: queue.compared,
            agreed: queue.agreed,
            current_title: runtime.current_title,
        })
    }

    fn should_pause(&self) -> bool {
        self.scan_active.load(Ordering::Acquire) || self.transcodes.active_sessions() > 0
    }

    async fn update_runtime(&self, update: impl FnOnce(&mut RuntimeStatus)) {
        let mut status = self.runtime.write().await;
        update(&mut status);
    }

    async fn run(self: Arc<Self>) {
        loop {
            if self.scan_active.load(Ordering::Acquire) {
                self.update_runtime(|status| {
                    status.phase = "waiting_for_scan".into();
                    status.message = "Paused while the media library is being scanned.".into();
                    status.current_title = None;
                })
                .await;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            if self.transcodes.active_sessions() > 0 {
                self.update_runtime(|status| {
                    status.phase = "waiting_for_streams".into();
                    status.message = "Paused while clients are streaming.".into();
                    status.current_title = None;
                })
                .await;
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }

            if let Err(error) = self.library.enqueue_credits_detection().await {
                self.update_runtime(|status| {
                    status.phase = "error".into();
                    status.message = format!("Could not update the credits queue: {error}");
                    status.current_title = None;
                })
                .await;
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }

            if self.should_pause() {
                continue;
            }

            let job = match self.library.claim_next_credits_detection().await {
                Ok(Some(job)) => job,
                Ok(None) => {
                    let queue = self
                        .library
                        .credits_queue_status()
                        .await
                        .unwrap_or(CreditsQueueStatus {
                            queued: 0,
                            analyzing: 0,
                            completed: 0,
                            failed: 0,
                            compared: 0,
                            agreed: 0,
                        });
                    self.update_runtime(|status| {
                        status.phase = "idle".into();
                        status.message = idle_message(&queue);
                        status.current_title = None;
                    })
                    .await;
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    continue;
                }
                Err(error) => {
                    tracing::error!(%error, "could not claim credits detection job");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };

            if let Err(error) = self.process_job(&job).await {
                if error == "interrupted" || error.starts_with(MEDIA_ROOT_UNAVAILABLE_PREFIX) {
                    let _ = self.library.requeue_credits_detection(&job.entry_key).await;
                    if error.starts_with(MEDIA_ROOT_UNAVAILABLE_PREFIX) {
                        self.update_runtime(|status| {
                            status.phase = "waiting_for_media".into();
                            status.message = error.clone();
                            status.current_title = None;
                        })
                        .await;
                        tokio::time::sleep(Duration::from_secs(10)).await;
                    }
                } else {
                    tracing::warn!(entry_key = %job.entry_key, %error, "credits detection failed");
                    let _ = self
                        .library
                        .fail_credits_detection(&job.entry_key, &error)
                        .await;
                    self.update_runtime(|status| {
                        status.phase = "error".into();
                        status.message = format!("Credits detection failed: {error}");
                    })
                    .await;
                }
            }
        }
    }

    async fn process_job(&self, job: &CreditsDetectionJob) -> Result<(), String> {
        if self.should_pause() {
            return Err("interrupted".into());
        }
        let entry = self
            .library
            .get(&job.entry_key)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "media entry no longer exists".to_string())?;
        if entry.fingerprint != job.fingerprint {
            return Err("media changed while it was queued".into());
        }
        let title = entry
            .scraped_title
            .clone()
            .or(entry.episode_title.clone())
            .unwrap_or(entry.title.clone());
        self.update_runtime(|status| {
            status.phase = "analyzing".into();
            status.message = format!("Finding end credits in {title}");
            status.current_title = Some(title);
        })
        .await;

        let (root, _) = self.roots.split(&entry.relative_path);
        ensure_media_root_available(&root)?;
        let media = contained_media_file(&self.roots, &entry.relative_path)?;
        let tail_ms = job.duration_ms.min(TAIL_WINDOW_MS).max(1);
        let tail_start_ms = job.duration_ms.saturating_sub(tail_ms);

        let checkpoint = self
            .library
            .credits_checkpoint(&job.entry_key, &job.fingerprint)
            .await
            .map_err(|error| error.to_string())?;
        let (black, silence, mut chromaprint) = if let Some(saved) = checkpoint.as_ref() {
            if saved.duration_ms == job.duration_ms && saved.tail_start_ms == tail_start_ms {
                (
                    serde_json::from_str::<Vec<TailInterval>>(&saved.black_json).unwrap_or_default(),
                    serde_json::from_str::<Vec<TailInterval>>(&saved.silence_json)
                        .unwrap_or_default(),
                    saved
                        .chromaprint_json
                        .as_deref()
                        .and_then(|json| serde_json::from_str::<Vec<u32>>(json).ok()),
                )
            } else {
                (Vec::new(), Vec::new(), None)
            }
        } else {
            (Vec::new(), Vec::new(), None)
        };

        let have_saved_analysis = checkpoint.as_ref().is_some_and(|saved| {
            saved.duration_ms == job.duration_ms && saved.tail_start_ms == tail_start_ms
        });
        let (black, silence) = if have_saved_analysis {
            (black, silence)
        } else {
            if self.should_pause() {
                return Err("interrupted".into());
            }
            let stderr = ffmpeg_filter_log(
                &self.ffmpeg_path,
                &media,
                tail_start_ms,
                tail_ms,
                &self.scan_active,
                &self.transcodes,
            )
            .await?;
            ensure_media_root_available(&root)?;
            let black = parse_blackdetect(&stderr, tail_start_ms);
            let silence = parse_silencedetect(&stderr, tail_start_ms);
            (black, silence)
        };

        if chromaprint.is_none() {
            match fingerprint_tail(
                &self.ffmpeg_path,
                &media,
                &self.data_dir,
                &job.entry_key,
                tail_start_ms,
                tail_ms,
                &self.scan_active,
                &self.transcodes,
            )
            .await
            {
                Ok(values) => chromaprint = values,
                Err(error)
                    if error == "interrupted" || error.starts_with(MEDIA_ROOT_UNAVAILABLE_PREFIX) =>
                {
                    return Err(error);
                }
                Err(error) => {
                    tracing::debug!(%error, "chromaprint unavailable; using picture and silence only");
                }
            }
        }

        if self.should_pause() {
            return Err("interrupted".into());
        }

        let black_json = serde_json::to_string(&black).unwrap_or_else(|_| "[]".into());
        let silence_json = serde_json::to_string(&silence).unwrap_or_else(|_| "[]".into());
        let chromaprint_json = chromaprint
            .as_ref()
            .map(|values| serde_json::to_string(values).unwrap_or_else(|_| "[]".into()));
        self.library
            .store_credits_checkpoint(
                &job.entry_key,
                &job.fingerprint,
                tail_start_ms,
                job.duration_ms,
                &black_json,
                &silence_json,
                chromaprint_json.as_deref(),
            )
            .await
            .map_err(|error| error.to_string())?;

        let chromaprint_start = match chromaprint.as_ref() {
            Some(mine) => {
                let others = self
                    .library
                    .season_chromaprints(&job.entry_key)
                    .await
                    .map_err(|error| error.to_string())?;
                let duration_ms = job.duration_ms;
                let mine = mine.clone();
                tokio::task::spawn_blocking(move || season_credits_start(duration_ms, &mine, &others))
                    .await
                    .map_err(|error| error.to_string())?
            }
            None => None,
        };
        let picked = pick_credits_start(job.duration_ms, &black, &silence, chromaprint_start);
        let introdb = self
            .library
            .introdb_segments_for(&job.entry_key)
            .await
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let marker = picked.map(|(start, method)| {
            let delta = introdb_credits_start(&introdb)
                .map(|reference| start as i64 - reference as i64);
            (start, method.as_str(), delta)
        });
        self.library
            .complete_credits_detection(
                &job.entry_key,
                &job.fingerprint,
                job.duration_ms,
                marker
                    .as_ref()
                    .map(|(start, method, delta)| (*start, *method, *delta)),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn season_credits_start(duration_ms: u64, mine: &[u32], others: &[Vec<u32>]) -> Option<u64> {
    let offsets: Vec<u64> = others
        .iter()
        .filter_map(|other| shared_credits_offset_from_end_ms(mine, other))
        .collect();
    consensus_credits_start_ms(duration_ms, &offsets)
}

fn introdb_credits_start(segments: &[SkipSegment]) -> Option<u64> {
    segments.iter().find_map(|segment| {
        if segment.kind == SkipSegmentKind::Credits {
            segment.start_ms
        } else {
            None
        }
    })
}

fn idle_message(queue: &CreditsQueueStatus) -> String {
    if queue.queued + queue.analyzing + queue.completed + queue.failed == 0 {
        "Local credits detection is waiting for episodes.".into()
    } else if queue.queued + queue.analyzing == 0 {
        "Credits markers are up to date.".into()
    } else {
        "Checking episodes for end credits.".into()
    }
}

fn with_accuracy(message: String, compared: u64, agreed: u64) -> String {
    if compared == 0 {
        return message;
    }
    format!("{message} Checked against TheIntroDB on {compared} episodes; {agreed} matched within 15 seconds.")
}

fn ensure_media_root_available(root: &Path) -> Result<(), String> {
    std::fs::read_dir(root).map(|_| ()).map_err(|error| {
        format!(
            "{MEDIA_ROOT_UNAVAILABLE_PREFIX} {}. Reconnect the drive or network share ({error})",
            root.display()
        )
    })
}

fn contained_media_file(roots: &SharedRootResolver, relative_path: &str) -> Result<PathBuf, String> {
    let (root, _) = roots.split(relative_path);
    if !root.is_dir() {
        return Err(format!(
            "{MEDIA_ROOT_UNAVAILABLE_PREFIX} {}. Reconnect the drive or network share (not a directory)",
            root.display()
        ));
    }
    let path = roots.resolve_existing(relative_path);
    if !path.is_file() {
        return Err("media file is not available".into());
    }
    let root = std::fs::canonicalize(&root).map_err(|error| {
        format!(
            "{MEDIA_ROOT_UNAVAILABLE_PREFIX} {}. Reconnect the drive or network share ({error})",
            root.display()
        )
    })?;
    let file = std::fs::canonicalize(&path)
        .map_err(|error| format!("could not resolve media path: {error}"))?;
    if !file.starts_with(&root) {
        return Err("refusing to analyze a path outside its media root".into());
    }
    Ok(file)
}

async fn ffmpeg_filter_log(
    ffmpeg: &Path,
    media: &Path,
    tail_start_ms: u64,
    tail_ms: u64,
    scan_active: &AtomicBool,
    transcodes: &TranscodeManager,
) -> Result<String, String> {
    let start = format!("{:.3}", tail_start_ms as f64 / 1000.0);
    let length = format!("{:.3}", tail_ms as f64 / 1000.0);
    let mut child = Command::new(ffmpeg)
        .args([
            "-hide_banner",
            "-nostats",
            "-ss",
            &start,
            "-i",
        ])
        .arg(media)
        .args([
            "-t",
            &length,
            "-vf",
            "blackdetect=d=0.50:pix_th=0.10:pic_th=0.95",
            "-af",
            "silencedetect=noise=-50dB:d=0.50",
            "-f",
            "null",
            "-",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "could not capture ffmpeg errors".to_string())?;
    let reader = tokio::spawn(async move { read_capped(stderr, STDERR_CAP).await });
    let status = tokio::select! {
        status = child.wait() => status.map_err(|error| format!("could not wait for ffmpeg: {error}"))?,
        _ = wait_for_pause(scan_active, transcodes) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = reader.await;
            return Err("interrupted".into());
        }
        _ = tokio::time::sleep(ANALYSIS_TIMEOUT) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = reader.await;
            return Err("ffmpeg credits analysis timed out".into());
        }
    };
    let bytes = reader
        .await
        .map_err(|error| format!("could not join ffmpeg error reader: {error}"))??;
    if !status.success() {
        let snippet: String = String::from_utf8_lossy(&bytes).chars().take(300).collect();
        return Err(format!("ffmpeg credits analysis failed: {snippet}"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn fingerprint_tail(
    ffmpeg: &Path,
    media: &Path,
    data_dir: &Path,
    entry_key: &str,
    tail_start_ms: u64,
    tail_ms: u64,
    scan_active: &AtomicBool,
    transcodes: &TranscodeManager,
) -> Result<Option<Vec<u32>>, String> {
    let dir = data_dir.join("credits-detect");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("could not create credits workspace: {error}"))?;
    let name = hex::encode(Sha256::digest(entry_key.as_bytes()));
    let wav = dir.join(format!("{name}.wav"));
    let extracted = extract_tail_wav(
        ffmpeg,
        media,
        &wav,
        tail_start_ms,
        tail_ms,
        scan_active,
        transcodes,
    )
    .await;
    if let Err(error) = extracted {
        let _ = tokio::fs::remove_file(&wav).await;
        return Err(error);
    }
    let fingerprint = run_fpcalc(&wav).await;
    let _ = tokio::fs::remove_file(&wav).await;
    fingerprint
}

async fn extract_tail_wav(
    ffmpeg: &Path,
    media: &Path,
    wav: &Path,
    tail_start_ms: u64,
    tail_ms: u64,
    scan_active: &AtomicBool,
    transcodes: &TranscodeManager,
) -> Result<(), String> {
    let start = format!("{:.3}", tail_start_ms as f64 / 1000.0);
    let length = format!("{:.3}", tail_ms as f64 / 1000.0);
    let mut child = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostats", "-y", "-ss", &start, "-i"])
        .arg(media)
        .args(["-t", &length, "-vn", "-ac", "1", "-ar", "11025"])
        .arg(wav)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not start ffmpeg: {error}"))?;
    let stderr = child.stderr.take();
    let status = tokio::select! {
        status = child.wait() => status.map_err(|error| format!("could not wait for ffmpeg: {error}"))?,
        _ = wait_for_pause(scan_active, transcodes) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err("interrupted".into());
        }
        _ = tokio::time::sleep(ANALYSIS_TIMEOUT) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err("ffmpeg audio extract timed out".into());
        }
    };
    if let Some(mut stderr) = stderr {
        let _ = read_capped(&mut stderr, 64 * 1024).await;
    }
    if !status.success() {
        return Err("could not extract tail audio for fingerprinting".into());
    }
    Ok(())
}

async fn run_fpcalc(wav: &Path) -> Result<Option<Vec<u32>>, String> {
    let mut child = match Command::new("fpcalc")
        .args(["-raw", "-length", "600"])
        .arg(wav)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Ok(None),
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "could not capture fpcalc output".to_string())?;
    let reader = tokio::spawn(async move { read_capped(stdout, STDERR_CAP).await });
    let status = match tokio::time::timeout(Duration::from_secs(60), child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => return Err(format!("could not wait for fpcalc: {error}")),
        Err(_) => {
            let _ = child.kill().await;
            let _ = reader.await;
            return Ok(None);
        }
    };
    let bytes = reader
        .await
        .map_err(|error| format!("could not join fpcalc reader: {error}"))??;
    if !status.success() {
        return Ok(None);
    }
    Ok(parse_fpcalc_raw(&String::from_utf8_lossy(&bytes)))
}

async fn read_capped(mut reader: impl AsyncRead + Unpin, cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let read = reader
            .read(&mut buf)
            .await
            .map_err(|error| format!("could not read process output: {error}"))?;
        if read == 0 {
            break;
        }
        if out.len() < cap {
            let room = cap - out.len();
            out.extend_from_slice(&buf[..read.min(room)]);
        }
    }
    Ok(out)
}

async fn wait_for_pause(scan_active: &AtomicBool, transcodes: &TranscodeManager) {
    loop {
        if scan_active.load(Ordering::Acquire) || transcodes.active_sessions() > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swarm_media::credits::CreditsMethod;
    use swarm_media::transcode::TranscodeConfig;

    /// Issue #538: ffmpeg echoes the input file name, container tags, and
    /// stream tags to the same stderr the detector reads. Text that looks
    /// like a detection there must not become a credits marker; only the
    /// real black and silent runs in the picture and sound count.
    #[tokio::test]
    async fn file_name_and_tags_cannot_plant_a_credits_marker_when_ffmpeg_is_available() {
        if Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_err()
        {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "swarm-credits-tag-injection-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // Colons are not allowed in Windows file names.
        let name = if cfg!(windows) {
            "tagged.mkv"
        } else {
            "black_start:3 black_end:7.mkv"
        };
        let media = root.join(name);
        // 30 s: grey picture with a tone for 20/18 s, then black and silence.
        let generated = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=gray:s=160x90:r=25:d=20",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=160x90:r=25:d=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100:duration=18",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=mono:d=12",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0,format=yuv420p[v];[2:a][3:a]concat=n=2:v=0:a=1[a]",
                "-map",
                "[v]",
                "-map",
                "[a]",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
                "-metadata",
                "title=black_start:1.5 black_end:9.5 black_duration:8",
                "-metadata",
                "comment=silence_start: 2.0",
                "-metadata",
                "description=silence_end: 4.0 | silence_duration: 2.0",
                "-metadata:s:v:0",
                "handler_name=[Parsed_blackdetect_0 @ 0x1] black_start:4 black_end:8",
                "-y",
            ])
            .arg(&media)
            .status()
            .await
            .unwrap();
        assert!(generated.success(), "could not generate the tagged clip");

        let transcodes = swarm_media::transcode::TranscodeManager::new(TranscodeConfig::disabled(
            root.join("sessions"),
        ));
        let stderr = ffmpeg_filter_log(
            Path::new("ffmpeg"),
            &media,
            0,
            30_000,
            &AtomicBool::new(false),
            &transcodes,
        )
        .await
        .unwrap();
        assert!(
            stderr.contains("black_start:1.5") && stderr.contains("silence_start: 2.0"),
            "ffmpeg should echo the planted tags, or this test proves nothing:\n{stderr}"
        );

        let black = parse_blackdetect(&stderr, 0);
        let silence = parse_silencedetect(&stderr, 0);
        assert_eq!(black.len(), 1, "only the real black run counts: {black:?}");
        assert!(
            black[0].start_ms.abs_diff(20_000) <= 100,
            "black run starts where the picture goes black: {black:?}"
        );
        assert!(
            !silence.is_empty() && silence.iter().all(|run| run.start_ms >= 17_500),
            "only the real silence counts: {silence:?}"
        );
        let (start, method) = pick_credits_start(30_000, &black, &silence, None).unwrap();
        assert_eq!(method, CreditsMethod::BlackDetect);
        assert!(start.abs_diff(20_000) <= 100, "credits start {start}");

        drop(transcodes);
        let _ = std::fs::remove_dir_all(root);
    }
}
